//! Child の place の turn で、`alias.mcps` を「Child のもの」と「Host の HTTP MCP の中継」に振り分ける。
//!
//! - `child:<slug>` は Child のもの。
//! - 裸の名前は、その Child の hello の `mcp` 一覧にあれば Child のもの (従来どおり)。
//!   無くて `config.mcps` が HTTP MCP なら Host の中継。それ以外 (stdio・旧 SSE・どこにも無い) は 422。
//!
//! 中継するのは `data_policy` が `allows_capabilities()` の接続だけ。`restricted` は Child では常に false なので使わない。
use crate::{error::AppError, state::AppState};
use axum::http::StatusCode;
use kotoyose_domain::{ConfigV2, Connection, McpServer, is_child_mcp_reference};
use kotoyose_protocol::HOST_MCP_RELAY_FEATURE;

/// 振り分けの結果。`refs` は Child へ `preset.mcp_refs` で送る名前、`relayed` は Host が中継する名前。
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ChildMcps {
    pub refs: Vec<String>,
    pub relayed: Vec<String>,
}

impl ChildMcps {
    pub(super) fn is_empty(&self) -> bool {
        self.refs.is_empty() && self.relayed.is_empty()
    }
}

/// 名前だけで決まる振り分け。順序は `names` のまま。中継する名前だけ重複を 1 つにする。
pub(super) fn split(
    config: &ConfigV2,
    alias: &str,
    child: &str,
    child_mcps: &[String],
    names: &[String],
) -> Result<ChildMcps, AppError> {
    let mut plan = ChildMcps::default();
    for name in names {
        if is_child_mcp_reference(name) || child_mcps.contains(name) {
            plan.refs.push(name.clone());
            continue;
        }
        match config.mcps.get(name) {
            Some(server @ McpServer::Http { .. }) => {
                // Child に offer されない MCP (名前・URL・ヘッダー名が上限外) は、Child が必ず断る。
                // turn を始める前に Host で分かるので、警告で済ませず 422 にする。
                if crate::host_mcp_catalog::offer(name, server).is_none() {
                    return Err(AppError::new(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        format!(
                            "alias '{alias}' uses Host MCP '{name}', which can't be relayed to Child '{child}' (its name, URL or header names are outside the relay's limits)"
                        ),
                    ));
                }
                if !plan.relayed.contains(name) {
                    plan.relayed.push(name.clone());
                }
            }
            Some(McpServer::Stdio { .. } | McpServer::Sse { .. }) => {
                return Err(AppError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!(
                        "alias '{alias}' uses MCP '{name}', which is not on Child '{child}' and is not an HTTP MCP; only HTTP MCPs on the Host can be used from a Child"
                    ),
                ));
            }
            None => {
                return Err(AppError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!(
                        "alias '{alias}' uses unknown MCP '{name}' (it is neither on Child '{child}' nor registered on the Host)"
                    ),
                ));
            }
        }
    }
    Ok(plan)
}

/// turn の準備で呼ぶ。Host の MCP を中継するのに Child が対応していなければ 422。
/// `data_policy` が許さない接続では中継せず、その MCP は渡さない (Host の turn の `restricted` と同じく黙って外す)。
pub(super) fn plan(
    state: &AppState,
    config: &ConfigV2,
    alias: &str,
    child: &str,
    names: &[String],
    connection: &Connection,
) -> Result<ChildMcps, AppError> {
    use crate::child_hub::ChildFeature;
    let feature = state.child_hub.child_feature(child, HOST_MCP_RELAY_FEATURE);
    // 未接続の Child は hello の一覧が無い。振り分けず従来どおり名前を送り、起動時の ChildUnavailable に任せる。
    if names.is_empty() || feature == ChildFeature::Offline {
        return Ok(ChildMcps {
            refs: names.to_vec(),
            relayed: Vec::new(),
        });
    }
    let hello = state
        .child_hub
        .child_info(child)
        .map(|info| info.mcp)
        .unwrap_or_default();
    let mut plan = split(config, alias, child, &hello, names)?;
    if !connection.data_policy.allows_capabilities() {
        plan.relayed.clear();
    }
    if !plan.relayed.is_empty() && feature != ChildFeature::Supported {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "Child '{child}' doesn't support host MCP relay; update the child app (alias '{alias}' uses Host MCPs: {})",
                plan.relayed.join(", ")
            ),
        ));
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config() -> ConfigV2 {
        serde_yaml_ng::from_str(
            r#"
version: 2
mcps:
  docs: {type: http, url: "https://example.com/mcp"}
  shell: {type: stdio, command: "sh"}
  legacy: {type: sse, url: "https://example.com/sse"}
"#,
        )
        .unwrap()
    }

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).into()).collect()
    }

    #[test]
    fn names_are_sorted_into_child_and_relay() {
        let plan = split(
            &config(),
            "remote",
            "gpu",
            &names(&["local-tool", "docs"]),
            &names(&["child:x", "local-tool", "docs", "docs"]),
        )
        .unwrap();
        // hello にある裸の名前は、Host に同名があっても Child のもの。Child の名前は書かれたまま送る。
        assert_eq!(plan.refs, names(&["child:x", "local-tool", "docs", "docs"]));
        assert!(plan.relayed.is_empty());
        let plan = split(
            &config(),
            "remote",
            "gpu",
            &[],
            &names(&["docs", "child:x", "docs"]),
        )
        .unwrap();
        assert_eq!(plan.refs, names(&["child:x"]));
        assert_eq!(plan.relayed, names(&["docs"]));
    }

    #[test]
    fn stdio_sse_and_unknown_names_are_422_with_alias_and_mcp() {
        for (mcp, detail) in [
            ("shell", "not an HTTP MCP"),
            ("legacy", "not an HTTP MCP"),
            ("ghost", "unknown MCP 'ghost'"),
        ] {
            let error = split(&config(), "remote", "gpu", &[], &names(&[mcp])).unwrap_err();
            assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY);
            let message = error.to_string();
            assert!(
                message.contains("alias 'remote'") && message.contains(&format!("'{mcp}'")),
                "{message}"
            );
            assert!(message.contains(detail), "{message}");
        }
    }

    #[test]
    fn an_http_mcp_the_child_would_not_be_offered_is_422_before_the_turn_starts() {
        use kotoyose_protocol::{MAX_HOST_MCP_HEADER_NAME_BYTES, MAX_HOST_MCP_NAME_BYTES};
        let long_name = "n".repeat(MAX_HOST_MCP_NAME_BYTES + 1);
        let long_header = "H".repeat(MAX_HOST_MCP_HEADER_NAME_BYTES + 1);
        let ok = json!({"type": "http", "url": "https://example.com/mcp"});
        let config = ConfigV2 {
            mcps: serde_json::from_value(json!({
                "docs": ok,
                "a..b": ok,
                "kotoyose": ok,
                long_name.clone(): ok,
                "no-url": {"type": "http", "url": "${SOME_URL}"},
                "long-header": {"type": "http", "url": "https://example.com/mcp", "headers": {long_header: "v"}},
                "exact": {"type": "http", "url": "https://example.com/mcp", "headers": {"H".repeat(MAX_HOST_MCP_HEADER_NAME_BYTES): "v"}},
            }))
            .unwrap(),
            ..ConfigV2::default()
        };
        // 同じ判定 (`offer`) を通る MCP だけが中継の対象になる。
        for name in ["docs", "exact"] {
            let plan = split(&config, "remote", "gpu", &[], &names(&[name])).unwrap();
            assert_eq!(plan.relayed, names(&[name]));
            assert!(crate::host_mcp_catalog::offer(name, &config.mcps[name]).is_some());
        }
        for name in [
            "a..b",
            "kotoyose",
            long_name.as_str(),
            "no-url",
            "long-header",
        ] {
            assert!(crate::host_mcp_catalog::offer(name, &config.mcps[name]).is_none());
            let error = split(&config, "remote", "gpu", &[], &names(&["docs", name])).unwrap_err();
            assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY, "{name}");
            let message = error.to_string();
            assert!(
                message.contains("alias 'remote'")
                    && message.contains("can't be relayed")
                    && message.contains(&format!("'{name}'")),
                "{message}"
            );
        }
        // Child 自身の MCP の名前は対象外 (Host の設定に同名があっても Child のものが優先)。
        let plan = split(
            &config,
            "remote",
            "gpu",
            &names(&["a..b"]),
            &names(&["a..b"]),
        )
        .unwrap();
        assert_eq!(plan.refs, names(&["a..b"]));
    }

    fn state() -> std::sync::Arc<AppState> {
        AppState::new(
            ConfigV2::default(),
            None,
            kotoyose_storage::StoragePool::memory(),
            crate::AdminAuthConfig::new("admin", None),
            None,
        )
    }

    fn connection(policy: &str) -> Connection {
        serde_yaml_ng::from_str(&format!(
            "driver: claude\non: 'child:gpu'\nauth: {{kind: subscription}}\ndata_policy: {policy}\n"
        ))
        .unwrap()
    }

    /// 未接続の Child は hello の一覧が無い。振り分けも 422 もせず、名前をそのまま送る (起動時の ChildUnavailable に任せる)。
    #[test]
    fn an_offline_child_gets_the_names_unchanged_and_nothing_is_relayed() {
        let state = state();
        let config = config();
        for policy in ["no_training", "unknown"] {
            let requested = names(&["docs", "shell", "ghost", "child:x"]);
            let plan = plan(
                &state,
                &config,
                "remote",
                "gpu",
                &requested,
                &connection(policy),
            )
            .unwrap();
            assert_eq!(plan.refs, requested);
            assert!(plan.relayed.is_empty());
        }
        // 接続中なら、同じ名前でも振り分けられ、不明な名前は 422 になる。
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        state.child_hub.register_child("gpu", tx);
        let error = plan(
            &state,
            &config,
            "remote",
            "gpu",
            &names(&["ghost"]),
            &connection("no_training"),
        )
        .unwrap_err();
        assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY);
    }
}
