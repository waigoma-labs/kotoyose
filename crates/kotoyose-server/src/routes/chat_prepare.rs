use super::{
    chat_context::ExecutionContext,
    chat_headers::{Delivery, flag},
};
use crate::{
    delegation::GrantSpec,
    error::AppError,
    state::AppState,
    turns::{ContextBreakdown, context_breakdown},
};
use axum::http::StatusCode;
use kotoyose_domain::{
    ClientPolicy, ConfigV2, Connection, DataPolicy, Driver, Placement, SkillsMode, Surface,
    approval::{
        TurnApproval, alias_approval, alias_ceiling, consented_approval, restricted_approval,
    },
    files_allowed,
    policy::{path_within, validate_cwd},
};
use kotoyose_protocol::{ChatCompletionRequest, ChatMessage, MessageContent, rewind::ForkFrom};
use kotoyose_runtime::{TurnApprovals, TurnRequest, skills::SkillTree};
use kotoyose_storage::InteractionRecord;
use serde::Deserialize;
use std::sync::Arc;

pub(super) struct PreparedCandidate {
    /// この実行の CLI セッションを、後の turn が開き直せる。
    pub keeps_session: bool,
    /// 前の turn があるのに、その内容を知らないセッションで始める。
    pub forgets_history: bool,
    pub request: TurnRequest,
    pub rewind_history: RewindHistory,
    pub approval_timeout_seconds: u64,
    pub context: ContextBreakdown,
    pub system: Vec<String>,
    pub handoff: Option<String>,
    pub skill_trees: Vec<SkillTree>,
    pub capability: Option<String>,
    pub declaration_sha256: Option<String>,
    pub output_secrets: Vec<String>,
    /// この候補のために発行した委譲の grant。候補が起動に失敗したら失効させる。
    pub grant: Option<std::sync::Arc<crate::delegation::Grant>>,
    /// bridge の接続で発行した turn ごとのトークン。候補の出力ストリームと寿命を揃える。
    pub bridge_lease: Option<crate::claude_bridge::BridgeLease>,
    /// Child の place の turn で、Child へ `preset.mcp_refs` として送る名前 (Child のものだけ)。
    pub child_mcp_refs: Option<Vec<String>>,
    /// Host が中継する MCP と、その turn の `kyh_` トークン。トークンの結び付けは配送のときに行う。
    pub host_mcps: Option<kotoyose_protocol::delegation_relay::TurnHostMcps>,
    /// Child の place の turn で、agent に見せる受け取りファイル。
    pub turn_files: kotoyose_protocol::file_transfer::TurnFiles,
    /// `turn_files` を照合した Child の身元。載せる id が無ければ `None`。
    pub turn_identity: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RewindHistory {
    None,
    Included,
}

/// 準備する候補。alias 名と、`keys` を持つ接続で使うキーの名前。
#[derive(Clone, Copy)]
pub(super) struct CandidateRef<'a> {
    pub name: &'a str,
    pub key: Option<&'a str>,
}

pub(super) async fn prepare_candidate(
    execution: &ExecutionContext,
    candidate: CandidateRef<'_>,
    conversation: &str,
    cache_key: &str,
    existing: &[InteractionRecord],
    policy: Option<&ClientPolicy>,
    strategy: super::rewind::Strategy,
) -> Result<PreparedCandidate, AppError> {
    let CandidateRef { name, key } = candidate;
    let ExecutionContext {
        state,
        config,
        body,
        headers,
        delivery,
        owner,
        session_grants,
        ..
    } = execution;
    let alias = &config.aliases[name];
    let on_child = matches!(alias.place, Placement::Child(_));
    let connection = &config.connections[&alias.connection];
    // Host の実行では、学習利用の恐れがある接続へ workspace・MCP・skill・書込権限を渡さない。
    let restricted = !on_child && !connection.data_policy.allows_capabilities();
    // Host の場所の turn では `child:*` も未知の名前も黙って捨てず、明示エラーにする (data_policy の制限より先)。
    // 重い準備 (skill の展開・bridge の札・秘密の解決) に入る前に断る。
    // Child の場所では名前をそのまま Child へ送り、Child が自分のポリシーから引く。
    if !on_child {
        kotoyose_domain::reject_child_mcps_on_host(
            &alias.place,
            &format!("alias '{name}'"),
            &alias.mcps,
        )?;
        if let Some(unknown) = alias.mcps.iter().find(|n| !config.mcps.contains_key(*n)) {
            return Err(AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("alias '{name}' uses unknown MCP '{unknown}'"),
            ));
        }
    }
    // Child の場所では `alias.mcps` を Child のものと Host の中継に振り分ける。
    // 不正な参照は skill の展開やトークンの発行より前に 422 で断る。
    let child_mcps = match &alias.place {
        Placement::Child(child) => Some(super::chat_host_mcp::plan(
            state,
            config,
            name,
            child,
            &alias.mcps,
            connection,
        )?),
        _ => None,
    };
    let Limits { consented, gated } = training_limits(connection, restricted, body)?;
    // 制限時は個別承認が surface を超える操作を許可できないよう、承認なしの読み取り専用に固定する。
    // 同意した turn は、ファイルの読み取りと編集だけ (コマンド実行は個別承認でも不可)。
    // サイドチャットの道具は決まった一覧だけ。alias の承認・skill・作業環境の案内は使わない。
    let side = execution.origin.side();
    let approval = if side.is_some() {
        super::chat_side::deny_all()
    } else if gated {
        restricted_approval(alias)
    } else if consented {
        consented_approval(alias)
    } else {
        alias_approval(alias)
    };
    let surface = approval.ceiling();
    let (declaration_sha256, capability) = if let Placement::Child(child) = &alias.place {
        child_capability(state, child, alias, &config.connections[&alias.connection]).await?
    } else {
        (None, None)
    };
    // data_policy で中継分を外した結果、MCP が 1 つも残らない turn は write として送る (Child が実際の mcps から計算する)。
    let capability = match (&child_mcps, capability.as_deref()) {
        (Some(plan), Some("mcp")) if plan.is_empty() => Some("write".to_owned()),
        _ => capability,
    };
    let cwd = working_folder(execution, name, gated, capability.as_deref(), policy)?;
    let approval_timeout = config
        .approval_timeout_seconds()
        .map_err(|error| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
        .unwrap_or(crate::state::DEFAULT_APPROVAL_TIMEOUT_SECONDS);
    let turn_timeout_setting = config
        .turn_timeout_seconds()
        .map_err(|error| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    if matches!(delivery, Delivery::Attached) && !body.stream && approval.has_ask() {
        return Err(AppError::new(
            StatusCode::BAD_REQUEST,
            "interactive approvals require streaming",
        ));
    }
    // 管理型は Library ストア、リンク型はファイルから読む。子機にも同じ解決結果を送る。
    let mut system = crate::library::resolve_prompts(&state.library, config, alias).await?;
    system.extend(super::reply_files::guidance(
        &execution.origin,
        *delivery,
        connection.driver,
        cwd.as_deref(),
    ));
    // CLI は組み込みの道具を持つため、制限時は server の作業場所が見えない隔離実行にする。
    let isolated = alias.place == Placement::Isolated
        || connection.on == Placement::Isolated
        || (restricted && connection.driver != Driver::Openai);
    let mut skill_trees = if restricted {
        Vec::new()
    } else {
        crate::library::resolve_skill_trees(&state.library, config, alias).await?
    };
    // 子機へは prompts と skills を分けて送るため、ここで展開・結合するのは Host だけ。
    let host_skills = if on_child || skill_trees.is_empty() {
        kotoyose_runtime::skills::PreparedSkills::default()
    } else {
        prepare_host_skills(
            state.skill_cache_dir.clone(),
            std::mem::take(&mut skill_trees),
            effective_skills_mode(connection.driver, alias.skills_mode),
            connection.driver != Driver::Openai,
            isolated,
            config.skill_limits(),
        )
        .await?
    };
    let (mut resolved_secret, mut output_secrets) = super::admin_provider_auth::execution_secrets(
        state,
        config,
        connection,
        &alias.connection,
        key,
    )
    .await?;
    // 助言者の伏せに、子の接続の秘密 (鍵など) を使うので、`execution_secrets` の後で作る。
    let approvals =
        (!gated && side.is_none() && flag(headers, "x-kotoyose-approvals")).then(|| {
            let turn = TurnApprovals::with_timeout(
                state.approvals.clone(),
                owner.to_owned(),
                std::time::Duration::from_secs(approval_timeout),
            );
            // 保存済みのセッション許可は分類方式の turn だけが受け取る。
            // 旧 alias は従来の種別単位の判定で、許可が上書きなしに承認を省く経路を作らない。
            let turn = match approval {
                TurnApproval::Legacy { .. } => turn.without_session_grants(),
                TurnApproval::Policy(_) => turn.with_grants(session_grants.clone()),
            };
            // 委譲の子の turn にだけ、承認の助言者を付ける (利用者が直接動かす会話には付けない)。
            let turn = match execution.origin.delegated_from() {
                Some(from) => crate::delegation::advisory::attach(
                    state,
                    config,
                    from,
                    &approval,
                    on_child,
                    crate::delegation::advisory::ChildTurn {
                        owner,
                        source_policy: connection.data_policy,
                        conversation_key: conversation,
                        secrets: &output_secrets,
                    },
                    turn,
                ),
                None => turn,
            };
            // 非ストリーミングの turn は回答を受け取れないため、質問は即座に断る。
            Arc::new(if body.stream {
                turn
            } else {
                turn.without_questions()
            })
        });
    // bridge の接続は鍵を持たず、turn ごとのトークンで Host の変換口へ入る。
    let bridge_lease = if on_child {
        None
    } else {
        bridge_lease(state, config, connection, &alias.model, &mut output_secrets)?
    };
    if let Some(lease) = &bridge_lease {
        resolved_secret = Some(lease.token().to_owned());
    }
    // Host で実行する MCP だけ `secret:NAME` を解決する。子機は自身の policy の MCP を使い、
    // Host からは名前 (mcp_refs) しか送らない。
    let mut mcps: std::collections::BTreeMap<_, _> = alias
        .mcps
        .iter()
        .filter(|_| !restricted)
        .filter_map(|n| Some((n.clone(), config.mcps.get(n)?.clone())))
        .collect();
    if !on_child {
        output_secrets.extend(crate::mcp::resolve_all(state, &mut mcps).await?);
    }
    let host_mcps = match child_mcps.as_ref().filter(|plan| !plan.relayed.is_empty()) {
        Some(plan) => Some(relayed_mcps(state, config, &plan.relayed, &mut output_secrets).await?),
        None => None,
    };
    let mut issued = None;
    let mut disable_background_tasks = false;
    // orchestrator には、この turn 1 件に限る grant を持つ `kotoyose` MCP を渡す。
    // token は CLI が設定を表示しても出力に残らないよう、伏せ字の対象にも加える。
    use super::chat_delegation::{OrchestratorSite, orchestrator_site};
    let site = orchestrator_site(
        state,
        alias,
        &execution.origin,
        *delivery,
        !connection.data_policy.allows_capabilities(),
    );
    if let Some(channel) = site.channel()
        && let Some(grant) = execution.grants.issue(
            GrantSpec {
                owner: owner.clone(),
                policy: execution.policy.clone(),
                parent_alias: name.to_owned(),
                parent_conversation_key: conversation.to_owned(),
                approvals: approvals.is_some(),
                parent_compose: super::chat_delegation::parent_compose(execution, name),
                origin: execution.origin.clone(),
            },
            channel,
        )
    {
        if let OrchestratorSite::Host = site
            && let Some(url) = state.self_url()
        {
            let (key, server) = super::chat_delegation::mcp_entry(url, &grant);
            mcps.insert(key, server);
        }
        // 出力と命令から伏せる秘密には、grant のトークンも含める (コマンドが環境を表示しても残さない)。
        output_secrets.push(grant.token.clone());
        let place = match &alias.place {
            Placement::Child(child) => crate::commands::Place::Child(child.clone()),
            _ if isolated => crate::commands::Place::Isolated,
            _ => crate::commands::Place::Local,
        };
        // 作業フォルダを変えられるのは、Host で直接動き、上限が `Full` の turn だけ
        // (それ未満で許すと、隔離の範囲を agent が広げられる)。
        let folder = if place == crate::commands::Place::Local && surface == Surface::Full {
            // 保存はこの準備の後のこともあるので、送ってきた cwd があればそれが保存値になる。
            let expected = match &body.cwd {
                Some(cwd) => Some(cwd.clone()),
                None => state.sessions.get_session_settings(conversation).await?.cwd,
            };
            Some(crate::commands::FolderAccess {
                alias: Arc::new(alias.clone()),
                requested: body.cwd.clone(),
                expected: Arc::new(std::sync::Mutex::new(expected)),
            })
        } else {
            None
        };
        // この turn が動かすコマンドの権限。作業フォルダ・場所・承認の方針は turn と同じ。
        // 承認 (`execute` の規則) を呼ぶ前に取れるのは、MCP の道具の承認を扱う driver だけ。
        grant.allow_commands(crate::commands::CommandAccess {
            cwd: cwd.clone(),
            place,
            approval,
            gated: matches!(connection.driver, Driver::Claude | Driver::Acp),
            secrets: output_secrets.clone(),
            approvals: approvals.clone(),
            folder,
        });
        // `start_command` を使える Claude の会話だけ、CLI 自身の裏実行を止めて `start_command` に寄せる。
        if connection.driver == Driver::Claude
            && crate::commands::tool::can_replace_background(state, &grant).await
        {
            disable_background_tasks = true;
            system.push(crate::delegation::COMMAND_SYSTEM_PROMPT.to_owned());
        }
        issued = Some(grant);
    }
    // Child の skill は向こうで展開されるため、Host では展開せずに prompt の大きさだけ見積もる。
    let child_skill_blocks = if on_child && !skill_trees.is_empty() {
        kotoyose_runtime::skills::estimated_blocks(
            &skill_trees,
            effective_skills_mode(connection.driver, alias.skills_mode),
            connection.driver != Driver::Openai,
        )
    } else {
        Vec::new()
    };
    use super::rewind::Input;
    // 再起動後の再開は、止まった turn のセッションだけを開く。履歴の引き継ぎはしない。
    let resumption = match &execution.origin {
        super::chat_turn::TurnOrigin::Resume(resumption) => Some(resumption),
        _ => None,
    };
    let side_input = match side {
        Some(side) => {
            super::chat_side::input(
                execution,
                side,
                name,
                conversation,
                cwd.as_deref(),
                existing,
                strategy,
            )
            .await?
        }
        None => None,
    };
    let super::rewind::Prepared {
        block: handoff,
        input,
    } = match side_input {
        Some(prepared) => prepared,
        None => match resumption {
            Some(resumption) => super::rewind::Prepared {
                block: None,
                input: Input::Resume(resumption.session.clone()),
            },
            None => {
                super::rewind::prepare(
                    execution,
                    name,
                    conversation,
                    cwd.as_deref(),
                    // 分岐するサイドチャットの質問は、返答が 1 件も無い間は最初の質問と同じに扱う (失敗した行は数えない)。
                    if side.is_some() && body.rewind.is_some() {
                        &[]
                    } else {
                        existing
                    },
                    strategy,
                )
                .await?
            }
        },
    };
    let (fork_from, resume, inherited, rewind_history) = match input {
        Input::None => (None, None, Vec::new(), RewindHistory::None),
        Input::Fork(fork) => (Some(fork), None, Vec::new(), RewindHistory::None),
        Input::Resume(session) => (None, Some(session), Vec::new(), RewindHistory::None),
        Input::History(rows) => (None, None, rows, RewindHistory::Included),
    };
    // 添付は、読んでよい接続にだけ見せる (pool・combo の候補ごと)。Fork・Carry の結び付きは直前の
    // `rewind::prepare` が写している。Host にはフォルダ、Child には id を渡す。
    let consent = super::chat_files::consent(&execution.origin, body, on_child);
    let allowed = policy.is_none() && files_allowed(connection, consent).is_ok();
    let mut file_dirs = Default::default();
    let mut turn_files = Default::default();
    let mut turn_identity = None;
    if let Placement::Child(child) = &alias.place {
        if policy.is_none() {
            super::chat_files::check_history(
                state,
                owner,
                child,
                [connection],
                consent,
                &[conversation],
            )
            .await?;
        }
        if allowed {
            (turn_files, turn_identity) = super::chat_files::shown_on_child(
                state,
                owner,
                conversation,
                &execution.origin,
                &execution.files,
                child,
            )
            .await?;
        }
    } else if allowed && side.is_none() {
        file_dirs = super::chat_files::shown(
            state,
            owner,
            conversation,
            &execution.origin,
            &execution.files,
        )
        .await?;
    }
    let sandbox = (cfg!(target_os = "linux")
        && isolated
        && !on_child
        && side.is_none()
        && connection.driver != Driver::Openai)
        .then(|| {
            kotoyose_runtime::sandbox_prompt::execution_environment(
                cwd.as_deref(),
                surface,
                &host_skills.mounts,
                &file_dirs.dirs,
            )
        });
    let context = context_breakdown(
        system.iter().chain(&handoff),
        if on_child {
            &child_skill_blocks
        } else {
            &host_skills.blocks
        },
        sandbox.as_deref(),
        mcps.keys(),
    );
    // 認証ディレクトリのない隔離実行は、会話ごとの置き場へセッションを残して次の turn で再開する。
    let store = if crate::claude_sessions::needed(connection, isolated, on_child) {
        claude_store(state, owner, conversation, fork_from.as_ref()).await
    } else {
        None
    };
    // 上限を超えた会話は、置き場なしの新しいセッションで始める (再開先は無い)。
    let store_full = matches!(store, Some(crate::claude_sessions::Store::Full));
    let claude_config_dir = match store {
        Some(crate::claude_sessions::Store::Ready(dir)) => Some(dir),
        _ => None,
    };
    // データポリシーで制限された turn (同意あり・なし) では、Claude Code へ Bash を出さない (方針そのものは変えない)。
    // 通常の読み取り専用 alias は読み取りのコマンドを使うので対象にしない。
    let (claude_tools, claude_disallowed_tools) = kotoyose_domain::approval::claude_tool_selection(
        connection.auth.bridge_tools(),
        gated || consented,
        issued.is_some(),
    );
    let only_tools = side.map(|side| side.tools(connection, cwd.as_deref()));
    let side_note = side
        .zip(only_tools.as_deref())
        .map(|(side, tools)| side.system_block(tools));
    let system_prompt = if on_child {
        None
    } else {
        let blocks: Vec<_> = system
            .iter()
            .chain(&host_skills.blocks)
            .chain(&sandbox)
            .chain(&handoff)
            .chain(&side_note)
            .map(String::as_str)
            .collect();
        (!blocks.is_empty()).then(|| blocks.join("\n\n"))
    };
    let messages = if connection.driver == Driver::Openai && body.messages.len() == 1 {
        openai_messages(&inherited, existing, &body.messages[0])
    } else {
        body.messages.clone()
    };
    let mut req = TurnRequest {
        conversation_key: cache_key.to_owned(),
        alias_name: name.to_owned(),
        model: alias.model.clone(),
        messages,
        cwd,
        reasoning_effort: body
            .reasoning_effort
            .clone()
            .or_else(|| alias.reasoning_effort.clone()),
        approval,
        timeout_seconds: resolve_turn_timeout(
            alias.timeout_seconds,
            execution.default_timeout_seconds,
            turn_timeout_setting,
        ),
        turn_reference: Default::default(),
        resume_session_id: if store_full || fork_from.is_some() {
            None
        } else if resume.is_some() || side.is_some() {
            // サイドチャットの再開先は、接続を確かめて決めたものだけ。
            resume
        } else if let Some(session) = super::rewind::renamed_session(execution, name, existing) {
            Some(session.to_owned())
        } else {
            state
                .sessions
                .lookup_session(cache_key, None, Some(name), None)
                .await?
                .or_else(|| {
                    existing
                        .last()
                        .filter(|r| r.model == name)
                        .and_then(|r| r.runtime_session_id.clone())
                })
        },
        fork_from,
        system_prompt,
        mcps,
        resolved_secret,
        approvals,
        isolated,
        read_only_mounts: host_skills.mounts,
        file_dirs,
        // 子機は対象外 (sink は送れない)。Host の API キー接続だけ、実行するキーに結び付ける。
        rate_limits: (!on_child)
            .then(|| crate::key_usage::key_sink(state, connection, &alias.connection, key))
            .flatten(),
        claude_tools,
        claude_disallowed_tools,
        disable_background_tasks,
        claude_config_dir,
        session_restarted: Default::default(),
        oneshot: None,
        only_tools,
        steer: None,
    };
    // runtime は再開先の指定が無いと、同じ会話と alias の直前のセッションを続ける。サイドチャットは接続を
    // 替えても alias 名が同じになり得るので、始め直すと決めた turn ではその記憶を消す。
    if side.is_some() && req.resume_session_id.is_none() {
        state.runtime.sessions.remove(&req.conversation_key);
    }
    // 再開する CLI のセッションには、前の質問に添えた分が残っている。openai は毎回組み直すので毎回添える。
    if let Some(side) = side
        && let Some(question) = req.messages.last_mut()
    {
        let fresh = connection.driver == Driver::Openai || req.resume_session_id.is_none();
        side.attach_reference(question, fresh);
    }
    // 次の turn でも開けるセッションが残る接続だけ、途中で止まったら再開できる。
    let keeps_session = connection.driver != Driver::Openai
        && !store_full
        && (!isolated
            || on_child
            || req.claude_config_dir.is_some()
            || kotoyose_runtime::isolation::auth_directory(&connection.auth).is_some());
    let forgets_history = execution.owner == crate::ADMIN_OWNER
        && execution.policy.is_none()
        && side.is_none()
        && connection.driver != Driver::Openai
        && req.resume_session_id.is_none()
        && req.fork_from.is_none()
        && handoff.is_none()
        && existing.iter().any(|row| row.status == "completed");
    if resumption.is_some() {
        if !keeps_session || req.resume_session_id.is_none() {
            return Err(AppError::new(
                StatusCode::CONFLICT,
                "the interrupted CLI session cannot be resumed",
            ));
        }
        req.session_restarted.require_resume();
    }
    let (system, handoff) = if on_child {
        (system, handoff)
    } else {
        (Vec::new(), None)
    };
    Ok(PreparedCandidate {
        request: req,
        turn_files,
        turn_identity,
        rewind_history,
        approval_timeout_seconds: approval_timeout,
        context,
        system,
        handoff,
        skill_trees,
        capability,
        declaration_sha256,
        output_secrets,
        grant: issued,
        bridge_lease,
        child_mcp_refs: child_mcps.map(|plan| plan.refs),
        host_mcps,
        keeps_session,
        forgets_history,
    })
}

/// 学習に使われうる接続への制限。
struct Limits {
    /// 利用者の同意があり、選んだフォルダだけを使える。
    consented: bool,
    /// 作業フォルダも道具も渡さない。
    gated: bool,
}

/// 接続の data_policy と利用者の同意から、この turn の制限を決める。
fn training_limits(
    connection: &Connection,
    restricted: bool,
    body: &ChatCompletionRequest,
) -> Result<Limits, AppError> {
    // 利用者が会話ごとに明示した同意 (`selection.allow_training_workspace`) があるときだけ、
    // training_allowed の接続で workspace を使う driver に作業フォルダと、Write 上限・実行不可の承認を渡す。
    // 毎ターン送られた値だけを見る。/v1 では selection が使えないため外部 client は同意できない。
    // MCP・skill・隔離実行・委譲は同意があっても制限のまま。
    let consent_asked = restricted
        && connection.data_policy == DataPolicy::TrainingAllowed
        && connection.driver != Driver::Openai
        && body
            .selection
            .as_ref()
            .is_some_and(|selection| selection.allow_training_workspace);
    // 購読の接続は認証ディレクトリを隔離実行へ書込可能で束ねる。そこへ書かれた設定や読まれた
    // トークンから実行や持ち出しにつながるため、同意は API キーの接続にだけ使える。
    // 候補ごとに判定する (pool の候補が購読なら、その候補の準備が 422 で失敗する)。
    if consent_asked && !connection.auth.allows_training_workspace() {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "sharing a folder needs an API-key connection; this connection signs in with a subscription",
        ));
    }
    let consented = consent_asked;
    let gated = restricted && !consented;
    if gated && body.cwd.is_some() {
        // openai driver は作業フォルダを使わない。黙って捨てずに、送らないよう案内して拒否する。
        let message = if connection.driver == Driver::Openai {
            "this model does not use a working folder; send the request without cwd"
        } else {
            "cwd is not allowed by the connection data policy"
        };
        return Err(AppError::new(StatusCode::FORBIDDEN, message));
    }
    // 同意があっても、共有するフォルダを明示させる (alias や place の既定のフォルダへは落とさない)。
    if consented && body.cwd.is_none() {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "choose a folder to share with this model",
        ));
    }
    Ok(Limits { consented, gated })
}

/// この turn の作業フォルダ。頼まれたフォルダが、alias・Child・client の許す範囲にあることも確かめる。
fn working_folder(
    execution: &ExecutionContext,
    name: &str,
    gated: bool,
    capability: Option<&str>,
    policy: Option<&ClientPolicy>,
) -> Result<Option<String>, AppError> {
    let body = &execution.body;
    let alias = &execution.config.aliases[name];
    let on_child = matches!(alias.place, Placement::Child(_));
    let verified_child_worktree = matches!(
        (&execution.origin, &alias.place),
        (super::chat_turn::TurnOrigin::DelegatedWorktree { child: Some(child), .. }, Placement::Child(target)) if child == target
    );
    let cwd = if verified_child_worktree {
        body.cwd.clone()
    } else if on_child {
        child_cwd(alias, body.cwd.as_deref(), capability)?
    } else if gated {
        None
    } else {
        let mut requested = body.cwd.clone();
        requested.iter_mut().for_each(expand_home);
        // alias 設定の cwd が無いのは管理側の設定不備なので、権限エラーと区別して返す。
        // リクエスト指定の cwd は許可ルート判定の前に存在を明かさないよう、従来どおり 403 にする。
        if requested.is_none()
            && let Some(cwd) = alias.cwd.as_deref()
            && std::fs::metadata(cwd)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        {
            tracing::warn!(alias = %name, cwd, "alias working directory does not exist");
            return Err(AppError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "alias working directory does not exist",
            ));
        }
        host_cwd(alias, requested.as_deref())?
    };
    // client の workspace_roots はリクエストで指定された cwd だけを制限する (v1 と同じ)。
    // alias 設定の cwd は管理者が決めた値で、client が使える alias は aliases で絞られている。
    if !verified_child_worktree
        && let (Some(policy), Some(cwd), Some(_)) = (policy, &cwd, &body.cwd)
    {
        let mut allowed = false;
        for root in &policy.workspace_roots {
            allowed |= if on_child {
                path_within(cwd, root)?
            } else {
                kotoyose_runtime::isolation::validate_cwd(std::path::Path::new(cwd), &[root.into()])
                    .is_ok()
            };
        }
        if !allowed {
            return Err(AppError::new(
                StatusCode::FORBIDDEN,
                "cwd outside client roots",
            ));
        }
    }
    Ok(cwd)
}

/// bridge の接続なら、この turn だけのトークンを発行する。変換先の鍵とトークンは出力から伏せる。
fn bridge_lease(
    state: &AppState,
    config: &ConfigV2,
    connection: &Connection,
    model: &str,
    output_secrets: &mut Vec<String>,
) -> Result<Option<crate::claude_bridge::BridgeLease>, AppError> {
    let Some((upstream, target)) = kotoyose_domain::resolve::bridge_target(config, connection)
    else {
        return Ok(None);
    };
    // 変換口が返す出力にも、変換先の 1 本の env の値を出さない。
    if let kotoyose_domain::AuthConfig::ApiKey {
        env: Some(env),
        keys: None,
        ..
    } = &target.auth
        && let Ok(value) = std::env::var(env)
    {
        output_secrets.push(value);
    }
    if state.bound.get().is_none() {
        return Err(AppError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "bridge endpoint is not ready",
        ));
    }
    let lease = state.bridge_grants.issue(upstream, model);
    output_secrets.push(lease.token().to_owned());
    Ok(Some(lease))
}

/// Host が中継する MCP の名前と、この turn のトークン。
/// MCP の秘密 (`secret:` の解決値・ヘッダーの直接値) とトークンは、Child の turn でも出力の伏せ字の対象にする。
async fn relayed_mcps(
    state: &AppState,
    config: &ConfigV2,
    names: &[String],
    output_secrets: &mut Vec<String>,
) -> Result<kotoyose_protocol::delegation_relay::TurnHostMcps, AppError> {
    let mut relayed: std::collections::BTreeMap<_, _> = names
        .iter()
        .filter_map(|n| Some((n.clone(), config.mcps.get(n)?.clone())))
        .collect();
    output_secrets.extend(crate::mcp::resolve_all(state, &mut relayed).await?);
    // ヘッダーの直接値も伏せる。公開の定型文のヘッダー (accept など) は除く。
    // 既知の制限: これは turn の準備のときの値で、turn の途中で秘密を入れ替えた新しい値は伏せられない。
    output_secrets.extend(
        relayed
            .values()
            .flat_map(crate::host_mcp_gateway::header_secrets),
    );
    let token = crate::host_mcp_gateway::new_token();
    output_secrets.push(token.clone());
    Ok(kotoyose_protocol::delegation_relay::TurnHostMcps {
        token,
        names: names.to_vec(),
    })
}

/// 会話ごとの Claude のセッションの置き場。用意できなければ、置き場なしで動かす。
async fn claude_store(
    state: &AppState,
    owner: &str,
    conversation: &str,
    fork_from: Option<&ForkFrom>,
) -> Option<crate::claude_sessions::Store> {
    let base = state.claude_sessions_dir.clone();
    // 分岐元は、この分岐で許可して記録した会話・owner だけ。session id だけでは探さない。
    // 記録に owner が無い (不明な) ときは複製しない。
    let source = match fork_from {
        Some(fork) => state
            .sessions
            .handoff(conversation, owner)
            .await
            .ok()
            .flatten()
            .and_then(|record| crate::claude_sessions::fork_source(&record, fork)),
        None => None,
    };
    let (owner, conversation, fork) = (
        owner.to_owned(),
        conversation.to_owned(),
        fork_from.cloned(),
    );
    tokio::task::spawn_blocking(move || {
        let fork_source =
            fork.as_ref()
                .zip(source.as_ref())
                .map(
                    |(fork, (conversation, owner))| crate::claude_sessions::ForkSource {
                        fork,
                        conversation,
                        owner,
                    },
                );
        crate::claude_sessions::prepare(&base, &owner, &conversation, fork_source)
    })
    .await
    .ok()
    .and_then(|result| {
        result
            .inspect_err(|error| {
                tracing::warn!(%error, "could not prepare the Claude session directory");
            })
            .ok()
    })
}

/// OpenAI に最新の 1 通だけ届いたとき、完了済みの turn から引き継ぎ分と現在の会話を復元する。
fn openai_messages(
    inherited: &[InteractionRecord],
    existing: &[InteractionRecord],
    current: &ChatMessage,
) -> Vec<ChatMessage> {
    let mut messages = Vec::with_capacity((inherited.len() + existing.len()) * 2 + 1);
    for row in inherited
        .iter()
        .chain(existing)
        .filter(|row| row.status == "completed")
    {
        let previous = row
            .metadata
            .get("messages")
            .and_then(|value| Vec::<ChatMessage>::deserialize(value).ok())
            .or_else(|| {
                // 旧形式は prompt 自体がメッセージの JSON 配列。
                if row.prompt.trim_start().starts_with('[') {
                    serde_json::from_str(&row.prompt).ok()
                } else {
                    None
                }
            });
        if let Some(previous) = previous {
            messages.extend(previous);
        } else if !row.prompt.is_empty() {
            messages.push(ChatMessage {
                role: "user".into(),
                content: MessageContent::Text(row.prompt.clone()),
            });
        }
        if let Some(response) = &row.response {
            messages.push(ChatMessage {
                role: "assistant".into(),
                content: MessageContent::Text(response.clone()),
            });
        }
    }
    messages.push(current.clone());
    messages
}

/// ファイルを読めない driver (openai) は index の指定に関わらず inline にする。
pub(super) fn effective_skills_mode(driver: Driver, mode: SkillsMode) -> SkillsMode {
    if driver == Driver::Openai {
        SkillsMode::Inline
    } else {
        mode
    }
}

/// Host turn の skill をデータ領域へ展開し、プロンプトの段落と隔離実行の bind を作る。
/// 古い展開の GC はここで (1 時間に 1 回まで) 裏で行う。
async fn prepare_host_skills(
    root: std::path::PathBuf,
    trees: Vec<SkillTree>,
    mode: SkillsMode,
    file_access: bool,
    isolated: bool,
    limits: kotoyose_domain::SkillLimits,
) -> Result<kotoyose_runtime::skills::PreparedSkills, AppError> {
    let prepared = tokio::task::spawn_blocking(move || {
        let prepared =
            kotoyose_runtime::skills::prepare(&root, &trees, mode, file_access, isolated, &limits);
        if file_access {
            kotoyose_runtime::skills::gc_if_due(&root);
        }
        prepared
    })
    .await
    .map_err(|_| {
        AppError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "skill preparation failed",
        )
    })?;
    prepared.map_err(|error| {
        tracing::warn!(%error, "skill materialization failed");
        AppError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("skill materialization failed: {error}"),
        )
    })
}

fn child_provider_declaration<'a>(
    declarations: &'a [kotoyose_protocol::ProviderDeclaration],
    provider: &str,
) -> Option<&'a kotoyose_protocol::ProviderDeclaration> {
    use kotoyose_runtime::quota::normalize_provider;
    let normalized = normalize_provider(provider);
    declarations.iter().find(|d| d.id == provider).or_else(|| {
        declarations
            .iter()
            .find(|d| normalize_provider(&d.id) == normalized)
    })
}

async fn child_capability(
    state: &AppState,
    child: &str,
    alias: &kotoyose_domain::Alias,
    connection: &kotoyose_domain::Connection,
) -> Result<(Option<String>, Option<String>), AppError> {
    use kotoyose_protocol::Capability;
    if connection.driver != Driver::Acp {
        return Ok((None, None));
    }
    let ceiling = alias_ceiling(alias);
    let declarations = state.declarations.read().await;
    let Some(decl) = connection
        .provider
        .as_deref()
        .and_then(|provider| child_provider_declaration(&declarations, provider))
    else {
        return if ceiling == Surface::Full {
            Err(AppError::new(
                StatusCode::FORBIDDEN,
                "child has not approved unrestricted capability",
            ))
        } else {
            Ok((None, None))
        };
    };
    let info = state.child_hub.child_info(child);
    let unrestricted_only = info
        .as_ref()
        .and_then(|info| info.platform.as_deref())
        .is_some_and(|platform| {
            decl.platforms.iter().any(|pin| {
                format!("{}-{}", pin.os, pin.arch) == platform
                    && pin.max_capability == Capability::Unrestricted
            })
        });
    if ceiling != Surface::Full && unrestricted_only {
        return Err(AppError::new(
            StatusCode::FORBIDDEN,
            format!(
                "{} on child {child} runs only with full access; set the chat permission to Full",
                decl.id
            ),
        ));
    }
    let unrestricted = info.is_some_and(|info| {
        info.providers.iter().any(|row| {
            row["sha256"] == decl.sha256
                && row["capability"] == "unrestricted"
                && row["provider"] == decl.id
        }) || (unrestricted_only
            && info
                .features
                .iter()
                .any(|f| f == "provider-data-unrestricted/1"))
    });
    let capability = if ceiling == Surface::Full {
        if !unrestricted {
            return Err(AppError::new(
                StatusCode::FORBIDDEN,
                "child has not approved unrestricted capability",
            ));
        }
        "unrestricted"
    } else if ceiling == Surface::Write {
        if alias.mcps.is_empty() {
            "write"
        } else {
            "mcp"
        }
    } else {
        "read"
    };
    Ok((Some(decl.sha256.clone()), Some(capability.into())))
}

/// Host の turn の作業フォルダの検査 (`~` は展開済みの値を渡す)。指定が無ければ alias の既定のフォルダ。
/// `set_working_folder` も、次の turn が通る値だけを保存するためにこれを使う。
pub(crate) fn host_cwd(
    alias: &kotoyose_domain::Alias,
    requested: Option<&str>,
) -> Result<Option<String>, AppError> {
    let cwd = validate_cwd(alias, requested)?;
    cwd.map(|cwd| {
        let roots: Vec<_> = if alias.cwd_allowed_roots.is_empty() {
            alias.cwd.iter().map(std::path::PathBuf::from).collect()
        } else {
            alias
                .cwd_allowed_roots
                .iter()
                .map(std::path::PathBuf::from)
                .collect()
        };
        kotoyose_runtime::isolation::validate_cwd(std::path::Path::new(&cwd), &roots)
            .map(|p| p.to_string_lossy().into_owned())
            .map_err(|_| AppError::new(StatusCode::FORBIDDEN, "cwd outside allowed roots"))
    })
    .transpose()
}

/// Host の alias の `~` は server の HOME を指す。子機の `~` は子機側の意味を保つため展開しない。
pub(crate) fn expand_host_alias_paths(config: &mut kotoyose_domain::ConfigV2) {
    for alias in config.aliases.values_mut() {
        if !matches!(alias.place, Placement::Child(_)) {
            alias
                .cwd
                .iter_mut()
                .chain(&mut alias.cwd_allowed_roots)
                .for_each(expand_home);
        }
    }
}

/// 実行場所に合わせた client policy。Host では workspace root の `~` も展開する。
pub(crate) fn policy_for_place(policy: &ClientPolicy, place: &Placement) -> ClientPolicy {
    let mut policy = policy.clone();
    if !matches!(place, Placement::Child(_)) {
        policy.workspace_roots.iter_mut().for_each(expand_home);
    }
    policy
}

/// 先頭の `~` を HOME に置き換える。HOME が無い場合は元の値を残す。
pub(crate) fn expand_home(path: &mut String) {
    if let Some(rest) = path.strip_prefix('~')
        && (rest.is_empty() || rest.starts_with('/'))
        && let Some(home) = kotoyose_runtime::home::user_home()
        && let Some(home) = home.to_str()
    {
        *path = format!("{}{rest}", home.trim_end_matches(std::path::is_separator));
    }
}

fn child_cwd(
    alias: &kotoyose_domain::Alias,
    requested: Option<&str>,
    capability: Option<&str>,
) -> Result<Option<String>, AppError> {
    let within = |path: &str| -> Result<bool, AppError> {
        for root in &alias.cwd_allowed_roots {
            if path_within(path, root)? {
                return Ok(true);
            }
        }
        Ok(false)
    };
    if let Some(path) = requested {
        if !alias.allow_cwd_override && alias.cwd.as_deref() != Some(path) {
            return Err(AppError::new(
                StatusCode::FORBIDDEN,
                "cwd override disabled",
            ));
        }
        if !within(path)? {
            return Err(AppError::new(
                StatusCode::FORBIDDEN,
                "cwd outside allowed roots",
            ));
        }
        return Ok(Some(path.into()));
    }
    if let Some(path) = &alias.cwd
        && within(path)?
    {
        return Ok(Some(path.clone()));
    }
    if matches!(capability, Some("unrestricted" | "write" | "mcp")) {
        return Ok(alias.cwd_allowed_roots.first().cloned());
    }
    Ok(None)
}

#[cfg(test)]
#[path = "chat_tests.rs"]
mod tests;

/// 委譲の一時設定に親の flat place を反映する。
pub(super) fn apply_delegated_place(
    config: &mut kotoyose_domain::ConfigV2,
    origin: &super::chat_turn::TurnOrigin,
    body: &kotoyose_protocol::ChatCompletionRequest,
) {
    if let Some(from) = origin.delegated_from() {
        crate::delegation::add_parent_place(
            config,
            &from.parent_alias,
            body.selection
                .as_ref()
                .and_then(|selection| selection.place.as_deref()),
        );
    }
}

#[cfg(test)]
#[tokio::test]
async fn child_capability_accepts_canonical_and_declaration_provider_ids() {
    use serde_json::json;
    let state = AppState::new(
        Default::default(),
        None,
        kotoyose_storage::StoragePool::memory(),
        crate::AdminAuthConfig::new("admin", None),
        None,
    );
    let decl = kotoyose_protocol::bundled_declarations()
        .into_iter()
        .find(|d| d.id == "agy-cli")
        .unwrap();
    let (tx, _rx) = tokio::sync::mpsc::channel(4);
    state.child_hub.register_child_with_info(
        "desktop",
        tx,
        Some(crate::child_hub::ChildHelloInfo {
            providers: vec![
                json!({"provider": decl.id, "sha256": decl.sha256, "capability": "unrestricted"}),
            ],
            ..Default::default()
        }),
    );
    let expected = (Some(decl.sha256.clone()), Some("unrestricted".to_owned()));
    *state.declarations.write().await = vec![decl];
    let alias = kotoyose_domain::Alias {
        surface: Surface::Full,
        ..Default::default()
    };
    for provider in ["agy-cli", "antigravity"] {
        let conn = serde_json::from_value(json!({
            "driver": "acp", "provider": provider, "auth": {"kind": "subscription"}
        }))
        .unwrap();
        assert_eq!(
            child_capability(&state, "desktop", &alias, &conn)
                .await
                .unwrap(),
            expected,
        );
    }
}

#[cfg(test)]
#[tokio::test]
async fn child_capability_matches_the_child_platform_pin() {
    use kotoyose_protocol::Capability;
    use serde_json::json;

    let state = AppState::new(
        Default::default(),
        None,
        kotoyose_storage::StoragePool::memory(),
        crate::AdminAuthConfig::new("admin", None),
        None,
    );
    let mut decl = kotoyose_protocol::bundled_declarations()
        .into_iter()
        .find(|d| d.id == "agy-cli")
        .unwrap();
    let (tx, _rx) = tokio::sync::mpsc::channel(4);
    state.child_hub.register_child_with_info(
        "desktop",
        tx,
        Some(crate::child_hub::ChildHelloInfo {
            platform: Some("windows-x64".into()),
            providers: vec![
                json!({"provider": decl.id, "sha256": decl.sha256, "capability": "unrestricted"}),
            ],
            ..Default::default()
        }),
    );
    let conn = serde_json::from_value(json!({
        "driver": "acp", "provider": decl.id, "auth": {"kind": "subscription"}
    }))
    .unwrap();
    for (pin_capability, surface, expected) in [
        (Capability::Unrestricted, Surface::Read, None),
        (Capability::Unrestricted, Surface::Write, None),
        (
            Capability::Unrestricted,
            Surface::Full,
            Some("unrestricted"),
        ),
        (Capability::Read, Surface::Read, Some("read")),
    ] {
        decl.platforms
            .iter_mut()
            .find(|pin| pin.os == "windows" && pin.arch == "x64")
            .unwrap()
            .max_capability = pin_capability;
        *state.declarations.write().await = vec![decl.clone()];
        let alias = kotoyose_domain::Alias {
            surface,
            ..Default::default()
        };
        let result = child_capability(&state, "desktop", &alias, &conn).await;
        if let Some(capability) = expected {
            assert_eq!(
                result.unwrap(),
                (Some(decl.sha256.clone()), Some(capability.into()))
            );
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.status, StatusCode::FORBIDDEN);
            assert_eq!(
                error.detail,
                "agy-cli on child desktop runs only with full access; set the chat permission to Full"
            );
        }
    }
}

/// turn の実行上限。alias、非同期子の既定、settings、組み込み既定の順に優先する。
fn resolve_turn_timeout(
    alias: Option<u64>,
    execution_default: Option<u64>,
    setting: Option<u64>,
) -> u64 {
    alias
        .or(execution_default)
        .or(setting)
        .unwrap_or(kotoyose_domain::config::DEFAULT_TURN_TIMEOUT_SECONDS)
}

#[cfg(test)]
mod turn_timeout_tests {
    use super::resolve_turn_timeout;

    #[test]
    fn falls_back_to_one_hour_without_alias_or_setting() {
        assert_eq!(resolve_turn_timeout(None, None, None), 3600);
    }

    #[test]
    fn setting_replaces_the_builtin_default() {
        assert_eq!(resolve_turn_timeout(None, None, Some(7200)), 7200);
    }

    #[test]
    fn alias_and_async_child_default_win_over_setting() {
        assert_eq!(resolve_turn_timeout(Some(90), Some(600), Some(7200)), 90);
        assert_eq!(resolve_turn_timeout(None, Some(600), Some(7200)), 600);
    }
}
