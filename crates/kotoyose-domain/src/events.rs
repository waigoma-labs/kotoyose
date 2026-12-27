use serde::{Deserialize, Serialize};

/// Runtime と streaming transport が共有するイベント。I/O や配信処理は含まない。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TurnEvent {
    TextDelta {
        text: String,
        /// ドライバーが識別できるときのメッセージ内テキストブロック。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block: Option<String>,
    },
    ThinkingDelta {
        text: String,
    },
    ToolCall {
        id: String,
        name: String,
        kind: String,
        title: String,
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<serde_json::Value>,
    },
    ToolResult {
        id: String,
        is_error: bool,
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<ToolOutput>,
    },
    PermissionRequest {
        request_id: String,
        tool_call_id: String,
        title: String,
        tool_kind: String,
        /// 質問への回答を求める要求のとき、提示する質問。通常の承認では付かない。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        questions: Option<Vec<ApprovalQuestion>>,
        /// Child が Host へ中継する `start_command` の承認で、生の命令と cwd。Host は title を作り直し、
        /// 許可したら Host 側に札を残す。Host が利用者へ配る事象には付かない。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<ApprovalCommand>,
        /// 利用者へ出す前に通った段 (判断役・親 agent) の結果。利用者が答える材料で、答えは変えない。
        /// 段を通らなかった要求には付かない。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        review: Vec<ApprovalNote>,
        /// セッション許可を選べない、1 回限りの要求。質問には付かない。
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        once: bool,
    },
    /// 実行中の turn へ途中で渡した利用者の指示。モデルへ届いたことが確かめられたときだけ出る。
    /// `interactions.prompt` (最初の依頼) は変えず、この列の位置で「いつ指示したか」を残す。
    UserSteer {
        text: String,
    },
    SubagentProgress {
        id: String,
        alias: String,
        status: String,
        summary: Option<String>,
        /// 委譲した子の実行方式。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
        /// 委譲した子会話のキー。委譲以外の進捗では付かない。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation_key: Option<String>,
        /// 子が一時的な組み合わせで動いたときの指定。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compose: Option<crate::delegation::ComposeRequest>,
    },
    /// 実際に動かす候補が決まった時点で 1 回出る。combo のときは `combo` に combo 名が入る。
    RunTarget {
        model_ref: String,
        connection: String,
        #[serde(default)]
        combo: Option<String>,
    },
    /// turn を止めない警告 (例: 許可されていない Host MCP を渡さなかった)。終端ではない。
    Warning {
        message: String,
    },
    Usage {
        prompt_tokens: u64,
        completion_tokens: u64,
        cache_read_tokens: u64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        input_includes_cache: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cache_read_unknown: bool,
        cache_write_tokens: u64,
        cost_usd: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_window: Option<u64>,
        /// driver が測った生成時間。道具の実行と次の応答の待ちは含まない。`rate_source` とそろって付く。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        generation_ms: Option<u64>,
        /// `generation_ms` の間に生成したトークン数。`completion_tokens` と範囲が違うときだけ付ける
        /// (Claude は子の agent を除いた最上位の分)。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        generation_tokens: Option<u64>,
        /// `generation_ms` の出どころ。知らない値は無いものとして読む。
        #[serde(
            default,
            deserialize_with = "known_rate_source",
            skip_serializing_if = "Option::is_none"
        )]
        rate_source: Option<RateSource>,
    },
    Done {
        runtime_session_id: Option<String>,
        finish_reason: String,
    },
    Error {
        code: String,
        message: String,
        retryable: bool,
    },
}
/// 生成速度の時間の出どころ。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RateSource {
    /// モデルのサーバーが報告した生成時間。
    Server,
    /// Kotoyose の driver が測った生成時間。
    Measured,
    /// トークン数が返らず、文字数から見積もった。
    Estimated,
}

impl RateSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Measured => "measured",
            Self::Estimated => "estimated",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [Self::Server, Self::Measured, Self::Estimated]
            .into_iter()
            .find(|source| source.as_str() == value)
    }
}

fn known_rate_source<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<RateSource>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .as_deref()
        .and_then(RateSource::parse))
}

/// ツールの実行結果。取得できない詳細は省略する。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ToolOutput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diffs: Vec<FileDiff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    /// サイズ上限によって詳細の一部が省略されたかを示す。
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

/// ファイル単位の変更。取得できた差分形式だけを格納する。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct FileDiff {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unified: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// 1 回の permission request にだけ適用する承認結果。
pub enum ApprovalDecision {
    AllowOnce,
    /// 同じ分類の以後の要求を、このターンの間だけ許可する。
    AllowForSession,
    RejectOnce,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// 会話の再利用・生成の状態。永続化や通知自体は担当しない。
pub enum SessionEvent {
    CacheHit,
    Resumed,
    Created,
    First,
}

/// 質問の選択肢。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// Child が承認の求めに載せる `start_command` の中身。道具に渡る文字列そのまま。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ApprovalCommand {
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

/// 前の段の結果の種類。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum NoteOutcome {
    /// 判断役が「わからない」と答えた。
    #[default]
    Unsure,
    /// 前の段が許す・断ると答えたが、上限などで採れなかった。
    NotApplied,
    /// 前の段を使えなかった (落ちた・遅れた・枠が無い・設定を読めない)。
    Unavailable,
    /// 前の段へ回さなかった (上限・回数・方針など)。
    NotAsked,
    /// 聞いたが答えが無かった (窓が切れた・親の turn が答えずに終わった)。
    NoAnswer,
}

/// 承認の要求に添える、前の段 (判断役・親 agent) の結果 1 行。伏せ済みで、短い。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ApprovalNote {
    /// `judge` / `parent`。
    pub stage: String,
    /// 結果の種類。画面が文を読まずに分岐できるようにする。
    #[serde(default)]
    pub outcome: NoteOutcome,
    /// 利用者に見せる 1 行 (例: `unsure — the command writes outside the repo`、`no answer`)。
    pub text: String,
}

/// 承認の代わりにユーザーへ尋ねる 1 件の質問。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ApprovalQuestion {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub header: String,
    pub question: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<QuestionOption>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multi_select: bool,
    /// 選択肢以外の自由記述を受け付ける。選択肢がない質問は常に自由記述になる。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_other: bool,
    /// 入力を伏せて表示すべき質問 (パスワードなど)。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_secret: bool,
}

/// 自由記述の回答の最大文字数。
pub const ANSWER_TEXT_MAX_CHARS: usize = 2000;

/// 質問ごとの回答 (質問 id → 選んだ選択肢または入力文)。
pub type QuestionAnswers = std::collections::BTreeMap<String, Vec<String>>;

/// 1 件の要求への回答。質問への回答は `answers` に載る。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalAnswer {
    pub decision: ApprovalDecision,
    pub answers: Option<QuestionAnswers>,
}

impl From<ApprovalDecision> for ApprovalAnswer {
    fn from(decision: ApprovalDecision) -> Self {
        Self {
            decision,
            answers: None,
        }
    }
}

/// 回答が質問の定義に合うかを検証する。全質問に回答があり、選択肢の質問は提示された
/// 選択肢だけ (自由記述を許す質問は 2000 文字までの文)、単一選択は 1 件、複数選択は 1 件以上。
pub fn validate_answers(
    questions: &[ApprovalQuestion],
    answers: &QuestionAnswers,
) -> Result<(), String> {
    if let Some(unknown) = answers
        .keys()
        .find(|id| !questions.iter().any(|q| &q.id == *id))
    {
        return Err(format!("unknown question id: {unknown}"));
    }
    for question in questions {
        let given = answers
            .get(&question.id)
            .filter(|values| !values.is_empty())
            .ok_or_else(|| format!("missing answer for question: {}", question.id))?;
        if !question.multi_select && given.len() != 1 {
            return Err(format!("question {} takes exactly one answer", question.id));
        }
        let cap = question.options.len()
            + usize::from(question.allow_other || question.options.is_empty());
        if given.len() > cap {
            return Err(format!("too many answers for question {}", question.id));
        }
        let mut seen = std::collections::BTreeSet::new();
        if !given.iter().all(|value| seen.insert(value)) {
            return Err(format!("duplicate answers for question {}", question.id));
        }
        let free_text = question.allow_other || question.options.is_empty();
        for value in given {
            if question.options.iter().any(|o| &o.label == value) {
                continue;
            }
            if !free_text {
                return Err(format!(
                    "answer for question {} is not one of the offered options",
                    question.id
                ));
            }
            if value.trim().is_empty() || value.chars().count() > ANSWER_TEXT_MAX_CHARS {
                return Err(format!(
                    "answer for question {} must be 1 to {ANSWER_TEXT_MAX_CHARS} characters",
                    question.id
                ));
            }
        }
    }
    Ok(())
}
