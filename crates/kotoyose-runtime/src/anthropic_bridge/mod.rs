//! Claude Code (Anthropic Messages) と OpenAI 互換 API の間の変換。HTTP や I/O は持たない。
pub mod count;
pub mod errors;
pub mod request;
pub mod response;
pub mod stream;

/// thinking ブロックに入れる Kotoyose の印。履歴で送り返された thinking の判別に使う。
pub const THINKING_SIGNATURE: &str = "kyb1";
