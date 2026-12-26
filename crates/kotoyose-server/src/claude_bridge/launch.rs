//! bridge の接続を、Claude Code を Host の変換口へ向ける接続に置き換える。
use kotoyose_domain::{AuthConfig, Connection, Driver};
use kotoyose_runtime::RuntimeError;
use std::net::SocketAddr;

/// 変換口のパス。
const BRIDGE_PATH: &str = "/v1/bridge/anthropic";

/// 同じ機械の CLI が届く変換口の URL。origin の規則は `/v1/mcp` と同じ。
pub(crate) fn bridge_base_url(bound: SocketAddr) -> String {
    format!(
        "{}{BRIDGE_PATH}",
        crate::routes::mcp_server::loopback_origin(bound)
    )
}

/// 起動用の接続。鍵は turn ごとのトークン (`resolved_secret`) で渡すので持たない。
/// モデル名の環境変数は利用者の設定より turn のモデルを優先する。
pub(crate) fn launch_connection(bridge: &Connection, base_url: &str, model: &str) -> Connection {
    let mut env = bridge.env.clone();
    for name in [
        "ANTHROPIC_DEFAULT_OPUS_MODEL",
        "ANTHROPIC_DEFAULT_SONNET_MODEL",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
        "CLAUDE_CODE_SUBAGENT_MODEL",
    ] {
        env.insert(name.into(), model.into());
    }
    env.insert(
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(),
        "1".into(),
    );
    Connection {
        driver: Driver::Claude,
        auth: AuthConfig::ApiKey {
            secret: None,
            env: None,
            base_url: Some(base_url.into()),
            keys: None,
        },
        on: bridge.on.clone(),
        provider: bridge.provider.clone(),
        data_policy: bridge.data_policy,
        show_quota: bridge.show_quota,
        artifacts: false,
        env,
    }
}

/// runtime へ渡す接続を決める。bridge は Host の変換口へ向けた起動用の接続に置き換え、
/// 待ち受け前 (`bound` なし) は起動しない。bridge 以外はそのまま。
pub(crate) fn connection_to_launch(
    connection: &Connection,
    bound: Option<SocketAddr>,
    model: &str,
) -> Result<Connection, RuntimeError> {
    if !matches!(connection.auth, AuthConfig::Bridge { .. }) {
        return Ok(connection.clone());
    }
    let bound =
        bound.ok_or_else(|| RuntimeError::ProviderError("bridge endpoint is not ready".into()))?;
    Ok(launch_connection(
        connection,
        &bridge_base_url(bound),
        model,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kotoyose_domain::{DataPolicy, Placement};

    #[test]
    fn launch_connection_points_claude_code_at_the_host() {
        let bridge = Connection {
            driver: Driver::Claude,
            auth: AuthConfig::Bridge {
                connection: "glm".into(),
                tools: None,
            },
            on: Placement::Local,
            provider: Some("zhipu".into()),
            data_policy: DataPolicy::NoTraining,
            show_quota: true,
            artifacts: false,
            env: [
                ("ANTHROPIC_DEFAULT_HAIKU_MODEL".to_owned(), "x".to_owned()),
                ("CLAUDE_CODE_MAX_OUTPUT_TOKENS".to_owned(), "9".to_owned()),
            ]
            .into(),
        };
        let base = bridge_base_url("0.0.0.0:8099".parse().unwrap());
        assert_eq!(base, "http://127.0.0.1:8099/v1/bridge/anthropic");
        let launched = launch_connection(&bridge, &base, "glm-5.4");
        assert_eq!(launched.driver, Driver::Claude);
        assert!(matches!(
            &launched.auth,
            AuthConfig::ApiKey { base_url: Some(url), secret: None, env: None, keys: None }
                if url == "http://127.0.0.1:8099/v1/bridge/anthropic"
        ));
        assert_eq!(launched.provider.as_deref(), Some("zhipu"));
        assert_eq!(launched.data_policy, DataPolicy::NoTraining);
        for name in [
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            "CLAUDE_CODE_SUBAGENT_MODEL",
        ] {
            assert_eq!(launched.env[name], "glm-5.4", "{name}");
        }
        assert_eq!(
            launched.env["CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"],
            "1"
        );
        assert_eq!(launched.env["CLAUDE_CODE_MAX_OUTPUT_TOKENS"], "9");
    }

    #[test]
    fn bridge_base_url_follows_the_mcp_origin_rule() {
        assert_eq!(
            bridge_base_url("192.168.1.5:80".parse().unwrap()),
            "http://192.168.1.5:80/v1/bridge/anthropic"
        );
        assert_eq!(
            bridge_base_url("[::1]:80".parse().unwrap()),
            "http://[::1]:80/v1/bridge/anthropic"
        );
    }

    fn bridge() -> Connection {
        Connection {
            driver: Driver::Claude,
            auth: AuthConfig::Bridge {
                connection: "glm".into(),
                tools: None,
            },
            on: Placement::Local,
            provider: None,
            data_policy: DataPolicy::NoTraining,
            show_quota: true,
            artifacts: false,
            env: Default::default(),
        }
    }

    #[test]
    fn non_bridge_connection_launches_unchanged() {
        let mut plain = bridge();
        plain.auth = AuthConfig::LocalLlm {
            base_url: "http://x".into(),
        };
        let launched = connection_to_launch(&plain, None, "m").unwrap();
        assert!(launched == plain);
    }

    #[test]
    fn bridge_connection_launches_against_the_host() {
        let bound = "127.0.0.1:8099".parse().unwrap();
        let launched = connection_to_launch(&bridge(), Some(bound), "glm-5.4").unwrap();
        assert_eq!(launched.driver, Driver::Claude);
        assert!(matches!(
            &launched.auth,
            AuthConfig::ApiKey { base_url: Some(url), .. }
                if url == "http://127.0.0.1:8099/v1/bridge/anthropic"
        ));
        for name in [
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            "CLAUDE_CODE_SUBAGENT_MODEL",
        ] {
            assert_eq!(launched.env[name], "glm-5.4", "{name}");
        }
        assert_eq!(
            launched.env["CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"],
            "1"
        );
    }

    #[test]
    fn bridge_without_bound_address_is_refused() {
        let error = connection_to_launch(&bridge(), None, "m").unwrap_err();
        assert!(error.to_string().contains("bridge endpoint is not ready"));
    }
}
