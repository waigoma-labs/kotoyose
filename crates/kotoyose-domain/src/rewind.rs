use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
/// CLI のセッションを分岐する指示。`at` があればそのターンまで、無ければセッション全体を残す。
pub struct ForkFrom {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}
