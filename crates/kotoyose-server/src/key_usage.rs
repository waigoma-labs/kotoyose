//! API キーごとの実行時の状態 (メモリのみ。Host の再起動で消える)。
//! 鍵は `{connection}#{key}` (`kotoyose_domain::resolve::key_state_id`)。
//! cooldown は `AppState::pool_state` が持つので、ここでは二重に持たない。
//! 残量の窓などは、この構造体に項目を足して広げる。
use crate::state::AppState;

/// キーの状態。`Rejected` は 401/403 で拒否されたキーで、そのキーでの成功か再確認で消える。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyStatus {
    #[default]
    Unknown,
    Ok,
    Rejected,
}

/// 1 本のキーの状態。
#[derive(Debug, Default, Clone)]
pub struct KeyUsage {
    pub status: KeyStatus,
}

/// キーの状態を書き換える。行がなければ作る。
pub(crate) async fn set_status(state: &AppState, connection: &str, key: &str, status: KeyStatus) {
    let id = kotoyose_domain::resolve::key_state_id(connection, key);
    state.key_usage.write().await.entry(id).or_default().status = status;
}
