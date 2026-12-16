use serde::Deserialize;

/// Host が Child にネイティブ分岐を送る前に確認する hello feature。
pub const FEATURE: &str = "rewind/1";

pub use kotoyose_domain::rewind::ForkFrom;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
/// Console が新しい会話の初回送信で指定する分岐元と境界。
/// `before_interaction` を省くと境界なし (Fork) で、分岐元の完了したターンを引き継ぐ。
/// Fork が引き継ぎ範囲を固定するときは `through_interaction` (そのターンを含む) を使う。両方は指定できない。
pub struct Rewind {
    pub source_session: String,
    pub source_provider: Option<String>,
    pub source_runtime_session_id: Option<String>,
    #[serde(default)]
    pub before_interaction: Option<i64>,
    #[serde(default)]
    pub through_interaction: Option<i64>,
}
