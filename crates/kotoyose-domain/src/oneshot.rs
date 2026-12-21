//! Host から 1 回だけモデルを呼ぶ部品 (タイトル生成・承認の判断役) が使える接続かの判定。
//!
//! 純粋関数で、実行時の候補選択と管理 API の PUT の検査が同じ規則を共有する。
//! 実行時は不適格な候補を飛ばし、API だけが 422 にする。接続が存在するかはここでは扱わない。

use crate::{AuthConfig, Connection, Driver, Placement};

/// 1 回呼び出しに使えない理由。`code` は管理 API とカウンタの理由コード。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ineligible {
    /// Child の接続。v1 では使わない。
    Child,
    /// bridge (鍵を持たず変換口を通る)。
    Bridge,
    /// codex・ACP の driver。道具と承認の経路が違い、封じ込めを確かめていない。
    Driver,
    /// driver と認証の組み合わせが対象外 (例: openai + subscription、claude + local_llm)。
    Auth,
}

impl Ineligible {
    pub fn code(self) -> &'static str {
        match self {
            Self::Child => "child",
            Self::Bridge => "bridge",
            Self::Driver => "driver",
            Self::Auth => "auth",
        }
    }
}

impl std::fmt::Display for Ineligible {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Child => "child connections are not supported",
            Self::Bridge => "bridge connections are not supported",
            Self::Driver => "only openai and claude drivers are supported",
            Self::Auth => "unsupported authentication for this driver",
        })
    }
}

/// 接続が 1 回呼び出しに使えるか。
///
/// - `on` が `local` か `isolated` (Child は不可)
/// - driver が `openai` で auth が `api_key` か `local_llm`、または driver が `claude` で auth が
///   `subscription` か `api_key`
/// - `codex`・`acp`・bridge は不可
pub fn oneshot_eligibility(connection: &Connection) -> Result<(), Ineligible> {
    if matches!(connection.on, Placement::Child(_)) {
        return Err(Ineligible::Child);
    }
    if matches!(connection.auth, AuthConfig::Bridge { .. }) {
        return Err(Ineligible::Bridge);
    }
    match (connection.driver, &connection.auth) {
        (Driver::Codex | Driver::Acp, _) => Err(Ineligible::Driver),
        (Driver::Openai, AuthConfig::ApiKey { .. } | AuthConfig::LocalLlm { .. })
        | (Driver::Claude, AuthConfig::Subscription { .. } | AuthConfig::ApiKey { .. }) => Ok(()),
        _ => Err(Ineligible::Auth),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection(driver: &str, on: &str, auth: &str) -> Connection {
        serde_yaml_ng::from_str(&format!("{{driver: {driver}, on: '{on}', auth: {auth}}}")).unwrap()
    }

    const SUB: &str = "{kind: subscription}";
    const KEY: &str = "{kind: api_key, secret: k, base_url: 'https://example.invalid/v1'}";
    const LOCAL: &str = "{kind: local_llm, base_url: 'http://localhost:1/v1'}";
    const BRIDGE: &str = "{kind: bridge, connection: other}";

    #[test]
    fn eligibility_table() {
        use Ineligible::*;
        let cases = [
            ("openai", "local", KEY, Ok(())),
            ("openai", "isolated", KEY, Ok(())),
            ("openai", "local", LOCAL, Ok(())),
            ("openai", "local", SUB, Err(Auth)),
            ("claude", "local", SUB, Ok(())),
            ("claude", "isolated", SUB, Ok(())),
            ("claude", "local", KEY, Ok(())),
            ("claude", "local", LOCAL, Err(Auth)),
            ("claude", "local", BRIDGE, Err(Bridge)),
            ("openai", "local", BRIDGE, Err(Bridge)),
            ("codex", "local", SUB, Err(Driver)),
            ("codex", "local", KEY, Err(Driver)),
            ("acp", "local", SUB, Err(Driver)),
            ("openai", "child:laptop", KEY, Err(Child)),
            ("claude", "child:laptop", SUB, Err(Child)),
            ("codex", "child:laptop", SUB, Err(Child)),
            ("claude", "child:laptop", BRIDGE, Err(Child)),
        ];
        for (driver, on, auth, expected) in cases {
            assert_eq!(
                oneshot_eligibility(&connection(driver, on, auth)),
                expected,
                "{driver} on {on} with {auth}"
            );
        }
    }

    #[test]
    fn reasons_have_stable_codes() {
        assert_eq!(Ineligible::Child.code(), "child");
        assert_eq!(Ineligible::Bridge.code(), "bridge");
        assert_eq!(Ineligible::Driver.code(), "driver");
        assert_eq!(Ineligible::Auth.code(), "auth");
        assert!(!Ineligible::Child.to_string().is_empty());
    }
}
