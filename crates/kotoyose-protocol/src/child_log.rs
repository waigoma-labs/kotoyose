//! Child の記録 (ログ) の末尾を Host が読む。読み取りだけで、利用者が Child の設定で許したときだけ応える。
//!
//! - Child は、許しているときだけ [`FEATURE`] を広告する。Host は広告の無い Child へ送らない。
//! - 読めるのは [`Log`] の種類だけで、パスは受け取らない。
//! - Child は秘密の値を伏せてから返し、行数と大きさを上限で切る。
use serde::{Deserialize, Serialize};

/// `log_read` に応答できる (利用者が許している) ことを示す hello の機能名。
pub const FEATURE: &str = "log-read/1";

pub const READ: &str = "log_read";
pub const READ_RESULT: &str = "log_read_result";
pub const READ_ERROR: &str = "log_read_error";
pub const READ_CANCEL: &str = "log_read_cancel";

/// 1 回に返す行数の上限。
pub const MAX_LINES: usize = 500;
/// 1 回に返す文字列の合計の上限 (バイト)。通常レコード (1 MiB) に、JSON のエスケープで膨らんでも収まる値。
pub const MAX_BYTES: usize = 128 * 1024;

/// 読む記録の種類。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Log {
    /// Child アプリ (`child.log`)。
    #[default]
    Child,
    /// デスクトップアプリ (`desktop.log`)。
    Desktop,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadRequest {
    pub log: Log,
    pub lines: usize,
}

/// `lines` は古い順。`truncated` は、これより前の行を省いたこと。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadResult {
    pub lines: Vec<String>,
    pub truncated: bool,
}
