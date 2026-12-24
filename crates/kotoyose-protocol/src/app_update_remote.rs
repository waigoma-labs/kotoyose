//! Host から Child アプリの更新を頼む回線。取得・照合・入れ替えは `app-update/1` のまま。
//!
//! - 対応する Child は hello で [`FEATURE`] を名乗り、許可の状態を `app_update` ([`Permission`]) に載せる。
//! - 対応する Host は hello_ok の `features` に [`FEATURE`] を載せる。Child は、載せた Host にだけ状態を送る。
//! - Host が送れるのは「この sha256 の offer を入れてほしい」([`Install`]) だけ。URL・パス・引数・割り込みは持たない。
use serde::{Deserialize, Serialize};

pub const FEATURE: &str = "app-update-remote/1";

/// Host → Child。
pub const INSTALL: &str = "app_update_install";
/// Child → Host。
pub const STATUS: &str = "app_update_status";
/// Child → Host。[`INSTALL`] を受けなかった。
pub const REFUSED: &str = "app_update_refused";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Install {
    pub sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permission {
    pub allowed: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Idle,
    Requested,
    Downloading,
    Verifying,
    Waiting,
    Deferred,
    Installing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    Download,
    Disconnect,
    Timeout,
    Verify,
    Storage,
    Setup,
    /// Host が頼んだ更新の途中で、利用者が許可を切った。
    NotAllowed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    NotAllowed,
    /// この入れ方の Child は、自分では入れ替えられない。
    Unsupported,
    /// 頼まれた sha256 の offer を持っていない。
    NoOffer,
    Busy,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub allowed: bool,
    pub phase: Phase,
    #[serde(default)]
    pub error: Option<Failure>,
    #[serde(default)]
    pub received: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refused {
    pub reason: Refusal,
}
