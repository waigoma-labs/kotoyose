//! OpenAI 互換ワイヤ、Host と Child のフレーム、`kotoyose.provider-data/1`。
//! 実行や永続化は持たず、配送形式と宣言の検証だけを担当する。

/// Child → Host: turn の途中で、開き直せる CLI のセッションを知らせる (`{runtime_session_id}`)。
/// 完了の前に止まった turn を続けるために使う。知らない Host は読み飛ばす。
pub const TURN_SESSION: &str = "turn_session";

pub mod app_update_remote;
mod child_frame;
pub mod child_log;
pub mod command;
pub mod delegation_relay;
pub mod file_adopt;
pub mod file_transfer;
pub mod handoff;
mod openai;
mod provider_data;
pub mod rewind;

pub use child_frame::*;
pub use openai::*;
pub use provider_data::*;
