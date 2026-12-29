//! 要求 payload から driver と TurnRequest を組み立てる (純粋な移設)。
#[cfg(windows)]
use super::windows;
use super::{allowed, declaration, instructions, official, state, string};
use crate::{
    mcp_entry,
    state::{Policy, Settings},
};
use anyhow::{Context, Result, bail, ensure};
use kotoyose_domain::{
    ApprovalMode, AuthConfig, Surface,
    approval::{ApprovalPolicy, TurnApproval},
};
use kotoyose_runtime::{
    AcpDriver, AgentDriver, ClaudeDriver, CodexDriver, OpenAiDriver, TurnRequest,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub(super) fn validate_cwd(path: &Path, roots: &[PathBuf]) -> Result<PathBuf> {
    #[cfg(windows)]
    return windows::validate_cwd(path, roots);
    #[cfg(not(windows))]
    Ok(kotoyose_runtime::isolation::validate_cwd(path, roots)?)
}

fn cwd(policy: &Policy, payload: &Value) -> Result<String> {
    // 未指定でも許可 root を使い、プロセス自身の cwd への暗黙フォールバックを防ぐ。
    let requested = payload["cwd"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| policy.workspace_roots.first().cloned())
        .context("cwd requires an allowed workspace root")?;
    let resolved = validate_cwd(&requested, &policy.workspace_roots)?;
    if let Some(roots) = payload["preset"]["cwd_allowed_roots"]
        .as_array()
        .filter(|r| !r.is_empty())
    {
        let roots = roots
            .iter()
            .map(|v| v.as_str().map(PathBuf::from).context("invalid cwd root"))
            .collect::<Result<Vec<_>>>()?;
        validate_cwd(&resolved, &roots)?;
    }
    Ok(resolved.to_string_lossy().into_owned())
}

/// turn の承認方式。Host が規則を送った場合はそれを使い、旧 Host の要求は従来の種別単位の判定にする。
/// 規則の上限は Child が実際に使う surface を超えない。壊れた規則は既定へ戻さず拒否する。
fn turn_approval(preset: &Value, surface: Surface, approval: ApprovalMode) -> Result<TurnApproval> {
    let Some(rules) = preset.get("approval_policy").filter(|v| !v.is_null()) else {
        return Ok(TurnApproval::Legacy { surface, approval });
    };
    let mut policy: ApprovalPolicy =
        serde_json::from_value(rules.clone()).context("invalid approval_policy")?;
    policy.ceiling = policy.ceiling.min(surface);
    Ok(TurnApproval::Policy(policy))
}

/// turn の `host_mcps` に対する、この Child での判断。
pub(super) struct HostMcps {
    /// Host が発行した `kyh_` トークン。
    pub token: String,
    /// この Child で許可され、ループバックの口へ向けて CLI に渡す名前。
    pub allowed: Vec<String>,
    /// 渡さない名前についての警告 (turn は止めない)。
    pub warnings: Vec<String>,
}

fn quoted(names: &[String]) -> String {
    names
        .iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// 使わなかった Host MCP の警告 1 件 (原因ごとに文を変える)。`why` は主語を持たない理由。
fn skipped(names: &[String], why: &str) -> String {
    match names {
        [_] => format!("Host MCP {} wasn't used: {why}", quoted(names)),
        _ => format!("Host MCPs {} weren't used: {why}", quoted(names)),
    }
}

/// payload の `host_mcps` を、この Child の許可 (設定と承認) で絞る。無ければ `None`。
/// 許可されていない名前・口が使えないときの全部は `allowed` に入れず、原因別の警告にする。
pub(super) fn plan_host_mcps(
    home: &Path,
    fingerprint: &str,
    payload: &Value,
    relay_available: bool,
) -> Result<Option<HostMcps>> {
    use crate::host_mcp::Refusal;
    use kotoyose_protocol::delegation_relay::{HOST_MCPS_KEY, TurnHostMcps};
    let Some(value) = payload.get(HOST_MCPS_KEY) else {
        return Ok(None);
    };
    let turn: TurnHostMcps = serde_json::from_value(value.clone()).context("invalid host_mcps")?;
    ensure!(
        crate::delegation_relay::host_token(&turn.token)
            && !turn.names.is_empty()
            && turn.names.len() <= kotoyose_protocol::MAX_HOST_MCP_OFFERS,
        "invalid host_mcps"
    );
    let (valid, unusable): (Vec<_>, Vec<_>) = turn
        .names
        .into_iter()
        .partition(|name| crate::delegation_relay::route_name(name));
    let mut warnings = Vec::new();
    if !unusable.is_empty() {
        warnings.push("Host MCPs with unusable names were skipped.".to_owned());
    }
    let allowed = if relay_available {
        let settings = Settings::load(home).unwrap_or_default();
        let decision = crate::host_mcp::partition(home, fingerprint, &settings, &valid);
        for (cause, why) in [
            (
                Refusal::NotOffered,
                "the host hasn't offered it yet. Check the name, or wait until the host sends its MCP list to this child.",
            ),
            (
                Refusal::NotApproved,
                "it isn't approved on this child. Approve it in the child app or turn on auto-approve.",
            ),
            (
                Refusal::Changed,
                "it changed on the host after you approved it. Review it in the child app and approve it again.",
            ),
        ] {
            let names: Vec<String> = decision
                .refused
                .iter()
                .filter(|(_, refusal)| *refusal == cause)
                .map(|(name, _)| name.clone())
                .collect();
            if !names.is_empty() {
                warnings.push(skipped(&names, why));
            }
        }
        decision.allowed
    } else {
        warnings.push(
            "Host MCPs can't be used because this child's local relay isn't running.".to_owned(),
        );
        Vec::new()
    };
    Ok(Some(HostMcps {
        token: turn.token,
        allowed,
        warnings,
    }))
}

impl HostMcps {
    /// 中継しないことにした名前を外し、警告を足す。
    fn drop_allowed(&mut self, names: &[String], why: &str) {
        if names.is_empty() {
            return;
        }
        self.allowed.retain(|name| !names.contains(name));
        self.warnings.push(skipped(names, why));
    }
}

/// `host_mcps` を中継できる前提 (口は使える) での `resolve_turn_with`。
#[cfg(test)]
pub(super) fn resolve_turn(
    home: &Path,
    fingerprint: &str,
    policy: &Policy,
    payload: &Value,
) -> Result<(Box<dyn AgentDriver>, TurnRequest)> {
    let mut host = plan_host_mcps(home, fingerprint, payload, true)?;
    resolve_turn_with(home, fingerprint, policy, payload, &mut host)
}

/// ACP の turn の capability。Host が送った値 (`payload.capability`) と、Child が実際に渡す MCP から
/// 計算した値が合うことを確かめる。`surface == Read` の ACP の turn は MCP を渡せないので、`mcps_present`
/// (Child 自身の MCP と、残っている中継分) があれば拒否する。ただし中継分は、呼び出し側が Read の ACP の
/// turn では先に外して警告にする (`resolve_turn_with`)。拒否になるのは Child 自身の MCP があるときだけ。
/// claude / codex の driver にはこの制限はなく、Read の turn でも中継する。
///
/// Host は alias に MCP があれば `mcp` を送る。中継する Host MCP が許可されず Child 側の MCP が
/// 空になったときだけ、`write` として受け付ける (`host_mcps` が付いた turn に限る)。
pub(super) fn acp_capability(
    payload: &Value,
    preset: &Value,
    surface: Surface,
    mcps_present: bool,
    has_host_mcps: bool,
) -> Result<&'static str> {
    ensure!(
        surface != Surface::Read || !mcps_present,
        "data provider MCP requires write surface"
    );
    let capability = if payload["capability"] == "unrestricted" || surface == Surface::Full {
        ensure!(
            preset["allow"]["full"] == true && matches!(surface, Surface::Write | Surface::Full),
            "unrestricted requires explicit full approval and write surface"
        );
        ensure!(
            preset.get("tools").is_none() && preset["deny"].as_array().is_none_or(Vec::is_empty),
            "unrestricted cannot enforce tools or deny"
        );
        "unrestricted"
    } else if mcps_present {
        "mcp"
    } else if surface == Surface::Write {
        "write"
    } else {
        "read"
    };
    ensure!(
        payload["capability"].as_str().is_none_or(
            |c| c == capability || (c == "mcp" && capability == "write" && has_host_mcps)
        ),
        "capability does not match surface"
    );
    Ok(capability)
}

pub(super) fn resolve_turn_with(
    home: &Path,
    fingerprint: &str,
    policy: &Policy,
    payload: &Value,
    host: &mut Option<HostMcps>,
) -> Result<(Box<dyn AgentDriver>, TurnRequest)> {
    let route = &payload["route"];
    let preset = &payload["preset"];
    let driver = string(route, "driver")?;
    let model = route["model"]
        .as_str()
        .or(preset["model"].as_str())
        .or(payload["model"].as_str())
        .context("missing model")?
        .to_owned();
    let cwd = if matches!(driver, "openai" | "openai.chat")
        && payload["cwd"].as_str().is_none_or(str::is_empty)
        && policy.workspace_roots.is_empty()
    {
        None
    } else {
        Some(cwd(policy, payload)?)
    };
    let surface: Surface = serde_json::from_value(
        preset["agent"]["surface"]
            .as_str()
            .map(|s| json!(s))
            .unwrap_or(json!("read")),
    )?;
    let approval: ApprovalMode = serde_json::from_value(
        preset["approval"]
            .as_str()
            .map(|s| json!(s))
            .unwrap_or(json!("client")),
    )?;
    let approval = turn_approval(preset, surface, approval)?;
    let mut mcps = BTreeMap::new();
    if let Some(refs) = preset["mcp_refs"].as_array() {
        for name in refs {
            let name = name.as_str().context("invalid MCP reference")?;
            let key = name.strip_prefix("child:").unwrap_or(name);
            if key == kotoyose_domain::delegation::RESERVED_MCP
                && payload.get("delegation").is_some()
            {
                continue;
            }
            let spec = policy.mcp.get(key).with_context(|| {
                format!(
                    "This Child has no MCP named '{key}'. Add it under MCP servers in the Child app."
                )
            })?;
            mcps.insert(key.to_owned(), mcp_entry::server(key, spec)?);
        }
    }
    // 中継する Host MCP は、ループバックの口のトークンを登録してから足す (呼び出し側)。
    // ここでは Child 自身の MCP との重なりを外し、渡す数を判断に使う。
    if let Some(host) = host.as_mut() {
        let own: Vec<String> = host
            .allowed
            .iter()
            .filter(|name| mcps.contains_key(*name))
            .cloned()
            .collect();
        host.drop_allowed(
            &own,
            "this child has its own MCP with the same name, so the child's own is used.",
        );
    }
    let auth = AuthConfig::Subscription {
        config_dir: None,
        home: None,
    };
    let resolved: Box<dyn AgentDriver> = match driver {
        "claude" | "claude.agent" | "claude.agent-sdk" => {
            allowed(policy, &["claude", "claude.agent", "claude.agent-sdk"])?;
            ensure!(
                payload.get("declaration_sha256").is_none(),
                "unexpected declaration"
            );
            let mut driver = ClaudeDriver::new(auth);
            driver.binary = official::resolve_native_cli(home, "claude", "claude")
                .to_string_lossy()
                .into_owned();
            Box::new(driver)
        }
        "codex" | "codex.app_server" | "codex.app-server" => {
            allowed(policy, &["codex", "codex.app_server", "codex.app-server"])?;
            ensure!(
                payload.get("declaration_sha256").is_none(),
                "unexpected declaration"
            );
            ensure!(
                surface != Surface::Full
                    || matches!(
                        policy.codex_sandbox_max,
                        state::CodexSandbox::DangerFullAccess
                    ),
                "surface exceeds child sandbox policy"
            );
            ensure!(
                surface == Surface::Read
                    || !matches!(policy.codex_sandbox_max, state::CodexSandbox::ReadOnly),
                "surface exceeds child sandbox policy"
            );
            let mut driver = CodexDriver::new(auth);
            driver.binary = official::resolve_native_cli(home, "codex", "codex")
                .to_string_lossy()
                .into_owned();
            Box::new(driver)
        }
        "acp" | "cli.acp" => {
            let id = route["provider"]
                .as_str()
                .or(route["profile"].as_str())
                .or(payload["connection"]["provider"].as_str())
                .context("missing provider")?;
            let sha = string(payload, "declaration_sha256")?;
            // 読み取り専用の turn は MCP を持てない。Child 自身の MCP は下で拒否するが、中継する
            // Host MCP は turn を止めずに外す。
            if surface == Surface::Read
                && let Some(host) = host.as_mut()
            {
                let relayed = host.allowed.clone();
                host.drop_allowed(&relayed, "read-only turns can't use MCPs.");
            }
            let relayed = host.as_ref().is_some_and(|host| !host.allowed.is_empty());
            let capability = acp_capability(
                payload,
                preset,
                surface,
                !mcps.is_empty() || relayed,
                host.is_some(),
            )?;
            let row = declaration(home, fingerprint, id, Some(sha), capability)?;
            let mut names = vec![row.id.as_str(), row.profile_id.as_str()];
            names.extend(row.aliases.iter().map(String::as_str));
            allowed(policy, &names)?;
            // runtime ACP は宣言の private-home / Landlock を強制できないため、安全側で拒否する。
            ensure!(
                row.isolation.is_none() || (cfg!(windows) && capability == "unrestricted"),
                "provider isolation is not supported by the native ACP driver"
            );
            let acp = row.acp.as_ref().context("provider is not ACP")?;
            let args = match if capability == "unrestricted" {
                Surface::Full
            } else {
                surface
            } {
                Surface::Read => &acp.read_argv,
                Surface::Write => &acp.write_argv,
                Surface::Full => &acp.unrestricted_argv,
            }
            .as_ref()
            .context("surface has no declared ACP arguments")?;
            let settings = Settings::load(home).unwrap_or_default();
            let mut command = official::resolve_declaration_command(home, &row, &settings)?.argv;
            command.extend(args.iter().map(|a| a.replace("{model}", &model)));
            #[cfg(windows)]
            let command = windows::wrap(command)?;
            let mut driver = AcpDriver::new(command);
            driver.home_auth_methods = acp.home_auth_methods.clone();
            Box::new(driver)
        }
        "openai" | "openai.chat" => {
            let name = payload["connection"]["local_llm"]
                .as_str()
                .or(payload["connection"]["id"].as_str())
                .or(payload["connection"]["name"].as_str())
                .or(preset["connection"].as_str())
                .context("missing local_llm connection ID")?;
            let entry = policy
                .local_llm
                .get(name)
                .context("local_llm connection is not allowed")?;
            ensure!(
                entry.models.contains(&model),
                "local_llm model is not allowed"
            );
            ensure!(
                mcps.is_empty() && surface == Surface::Read,
                "local_llm requires read surface without MCP"
            );
            Box::new(OpenAiDriver::new(AuthConfig::LocalLlm {
                base_url: entry.url.clone(),
            }))
        }
        _ => bail!("unsupported native driver"),
    };
    let messages = if let Some(messages) = payload
        .get("messages")
        .or(payload["prompt"].get("messages"))
    {
        serde_json::from_value(messages.clone())?
    } else if let Some(parts) = payload["prompt"]["parts"].as_array() {
        let content = parts.iter().map(|part| match part["type"].as_str() {
            Some("image") => json!({"type":"image_url","image_url":{"url":part["url"],"detail":part["detail"]}}),
            _ => json!({"type":"text","text":part["text"]}),
        }).collect::<Vec<_>>();
        serde_json::from_value(json!([{"role":"user","content":content}]))?
    } else {
        let text = payload["prompt"]["text"]
            .as_str()
            .or(payload["prompt"].as_str())
            .or(payload["text"].as_str())
            .context("missing prompt")?;
        serde_json::from_value(json!([{"role":"user","content":text}]))?
    };
    Ok((
        resolved,
        TurnRequest {
            conversation_key: format!(
                "{fingerprint}:{driver}:{}:{}:{}:{}",
                payload["alias"].as_str().unwrap_or(""),
                cwd.as_deref().unwrap_or(""),
                route["profile"].as_str().unwrap_or(""),
                payload["conversation_key"].as_str().unwrap_or("")
            ),
            alias_name: payload["alias"].as_str().unwrap_or("").into(),
            model,
            messages,
            cwd,
            reasoning_effort: preset["effort"]
                .as_str()
                .or(preset["reasoning_effort"].as_str())
                .map(str::to_owned),
            approval,
            timeout_seconds: preset["timeout_seconds"]
                .as_u64()
                .unwrap_or(kotoyose_domain::config::DEFAULT_TURN_TIMEOUT_SECONDS)
                .clamp(1, kotoyose_domain::config::MAX_TURN_TIMEOUT_SECONDS),
            fork_from: payload
                .get("fork_from")
                .cloned()
                .map(serde_json::from_value)
                .transpose()?,
            turn_reference: Default::default(),
            resume_session_id: payload["resume_session_id"].as_str().map(str::to_owned),
            system_prompt: instructions::system_prompt(
                home,
                payload,
                !matches!(driver, "openai" | "openai.chat"),
            )?,
            mcps,
            resolved_secret: None,
            approvals: None,
            isolated: false,
            read_only_mounts: Vec::new(),
            // 受け取りファイルは、呼び出し側が借りてから入れる。
            file_dirs: Default::default(),
            rate_limits: None,
            claude_tools: None,
            claude_disallowed_tools: payload["claude_disallowed_tools"]
                .as_array()
                .map(|list| {
                    list.iter()
                        .filter_map(|tool| tool.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
            // `delegation` が無い turn (中継を使えないときは呼び出し側が外す) には `start_command` が
            // 無いので、CLI 自身の裏実行を残す。
            disable_background_tasks: payload
                [kotoyose_protocol::delegation_relay::DISABLE_BACKGROUND_TASKS_KEY]
                == true
                && payload.get("delegation").is_some(),
            claude_config_dir: None,
            session_restarted: Default::default(),
            oneshot: None,
            only_tools: None,
            steer: None,
        },
    ))
}
