//! HTTP を介さずにデタッチ turn を開始する入口。委譲された子 turn がこれを使う。
use super::{
    chat::prepare, chat_execution::start_detached, chat_headers::Delivery, chat_side::SideTurn,
};
use crate::{error::AppError, state::AppState, turns::LiveTurn};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use kotoyose_domain::ClientPolicy;
use kotoyose_protocol::ChatCompletionRequest;
use serde_json::{Value, json};
use std::sync::Arc;

/// turn を始めた経路。
#[derive(Debug, Clone)]
pub enum TurnOrigin {
    Direct,
    /// 通知を渡すための自動起床。
    Wake {
        chain: u32,
    },
    Delegated(DelegatedFrom),
    /// キューに溜めた追加メッセージを `count` 件まとめて送る。通常の管理者の送信と同じに扱う。
    Queued {
        count: usize,
        /// ファイルを持つ項目のすべてに、学習されうる接続へ渡す同意があるか。
        files_consent: bool,
        /// Child の turn で使う同意 (最後の項目)。作業フォルダが無くても、place が同じなら残る。
        child_consent: bool,
        /// Child の turn で、ファイルを持つ項目のすべてに同意があるか。
        child_files_consent: bool,
    },
    /// 作成済み worktree から始め、Child 上の場合は実パスを検証したマシンも保持する。
    DelegatedWorktree {
        from: DelegatedFrom,
        child: Option<String>,
        worktree: Value,
    },
    /// 元の会話の脇の質問 (サイドチャット)。道具を持たず、元の会話に何も書かない。
    Side(Arc<SideTurn>),
    /// Host の再起動か利用制限で止まった親の turn の続き。通常の管理者の送信と違い、利用者の設定を書き換えない。
    Resume(Resumption),
}

/// `TurnOrigin::Resume` が運ぶ値。
#[derive(Debug, Clone)]
pub struct Resumption {
    /// 止まった理由ごとの `turn_origin` (`RESTART_ORIGIN` / `LIMIT_ORIGIN`)。
    pub origin: &'static str,
    /// 止まった turn の interaction ID。
    pub interrupted: i64,
    /// 続ける CLI のセッション。開けなければ新しい会話にせず、失敗にする。
    pub session: String,
    /// 止まった turn が実際に使った alias。組み合わせでも別の候補へは移らない。
    pub candidate: String,
    pub wake_chain: u32,
}

impl Resumption {
    pub(crate) const RESTART_ORIGIN: &str = "resume";
    pub(crate) const LIMIT_ORIGIN: &str = "limit_resume";

    pub(crate) fn is_origin(origin: &str) -> bool {
        origin == Self::RESTART_ORIGIN || origin == Self::LIMIT_ORIGIN
    }
}

/// 子 turn を委譲した親の情報。子の interactions.metadata に残る。
#[derive(Debug, Clone)]
pub struct DelegatedFrom {
    pub parent_conversation_key: String,
    pub parent_turn_id: String,
    pub parent_alias: String,
    pub task_id: String,
    pub mode: &'static str,
    pub scope: &'static str,
    /// 承認の助言者を付けるための材料。team limit を確かめられた子 (compose) だけが持つ。
    pub advice: Option<ChildAdvice>,
}

/// 子の turn に承認の助言者を付けるために、起動時に確定して運ぶもの。
#[derive(Clone)]
pub struct ChildAdvice {
    /// 起動時に確かめた team limit (`TeamFrame.max_approval`)。実行中に設定が変わっても動かない。
    pub team_limit: kotoyose_domain::approval::PresetId,
    /// 子へ渡した依頼 (伏せていない。助言者へ渡すときに先頭を切る)。
    pub first_request: String,
    /// 子の名前 (親 agent への承認の求めに載せる)。
    pub label: String,
}

impl std::fmt::Debug for ChildAdvice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChildAdvice")
            .field("team_limit", &self.team_limit)
            .finish_non_exhaustive()
    }
}

impl TurnOrigin {
    pub(crate) fn is_child(&self) -> bool {
        self.delegated_from().is_some()
    }

    pub(crate) fn side(&self) -> Option<&SideTurn> {
        match self {
            Self::Side(side) => Some(side),
            _ => None,
        }
    }

    pub(crate) fn delegated_from(&self) -> Option<&DelegatedFrom> {
        match self {
            Self::Direct
            | Self::Wake { .. }
            | Self::Queued { .. }
            | Self::Side(_)
            | Self::Resume(_) => None,
            Self::Delegated(from) | Self::DelegatedWorktree { from, .. } => Some(from),
        }
    }

    /// interactions.metadata に足すキー。サイドバーの絞り込みは `agent_origin` で子を隠す。
    pub(super) fn metadata(&self) -> Option<Value> {
        use kotoyose_storage::sessions::meta;

        if let Self::Wake { chain } = self {
            return Some(json!({ (meta::TURN_ORIGIN): "wake", (meta::WAKE_CHAIN): chain }));
        }
        if let Self::Resume(resumption) = self {
            let mut metadata = json!({
                (meta::TURN_ORIGIN): resumption.origin,
                (meta::RESUMED_FROM): resumption.interrupted,
                (meta::RESUME_SESSION): resumption.session,
            });
            if resumption.wake_chain > 0 {
                metadata[meta::WAKE_CHAIN] = json!(resumption.wake_chain);
            }
            return Some(metadata);
        }
        if let Self::Queued { count, .. } = self {
            return Some(json!({ (meta::QUEUED): count }));
        }
        if let Self::Side(side) = self {
            return Some(side.metadata());
        }
        self.delegated_from().map(|from| {
            let mut metadata = json!({
                "agent_origin": "subagent",
                "parent_conversation_key": from.parent_conversation_key,
                "parent_turn_id": from.parent_turn_id,
                "delegated_by": from.parent_alias,
                (meta::TASK_ID): from.task_id,
                (meta::MODE): from.mode,
                (meta::SCOPE): from.scope,
            });
            if let Self::DelegatedWorktree { worktree, .. } = self {
                metadata[meta::WORKTREE] = worktree.clone();
            }
            metadata
        })
    }
}

/// `start_turn` への入力。
pub struct TurnStart {
    pub policy: Option<ClientPolicy>,
    pub owner: String,
    pub conversation_key: String,
    pub body: ChatCompletionRequest,
    pub approvals: bool,
    pub origin: TurnOrigin,
    /// alias に指定がないときに使う実行時間の上限。
    pub default_timeout_seconds: Option<u64>,
}

/// デタッチ開始の結果。自動起床では通知なしを通常の終了として扱える。
#[derive(Debug)]
pub enum StartFailure {
    Busy,
    NothingToDeliver,
    Http(AppError),
}

impl From<AppError> for StartFailure {
    fn from(error: AppError) -> Self {
        Self::Http(error)
    }
}

/// HTTP の detached と同じ検査・会話の予約・記録を通して turn を開始する。
/// 組み合わせの指定 (`body.selection`) は管理側 (`policy` なし) だけが使える。
pub async fn start_turn(state: Arc<AppState>, start: TurnStart) -> Result<Arc<LiveTurn>, AppError> {
    try_start_turn(state, start)
        .await
        .map_err(|failure| match failure {
            StartFailure::Busy => AppError::new(
                StatusCode::CONFLICT,
                "A turn is already running in this conversation.",
            ),
            StartFailure::NothingToDeliver => {
                AppError::new(StatusCode::CONFLICT, "No notices to deliver.")
            }
            StartFailure::Http(error) => error,
        })
}

/// 会話の競合と通知なしを区別できるデタッチ開始口。
pub async fn try_start_turn(
    state: Arc<AppState>,
    start: TurnStart,
) -> Result<Arc<LiveTurn>, StartFailure> {
    try_start_reserved_turn(state, start, None).await
}

/// 直近の親設定を保護するために取得済みの会話予約を引き継ぐ。
pub(crate) async fn try_start_reserved_turn(
    state: Arc<AppState>,
    start: TurnStart,
    lease: Option<crate::turns::ConversationLease>,
) -> Result<Arc<LiveTurn>, StartFailure> {
    let TurnStart {
        policy,
        owner,
        conversation_key,
        body,
        approvals,
        origin,
        default_timeout_seconds,
    } = start;
    if policy.is_some() && body.selection.is_some() {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "selection is not available for API keys",
        )
        .into());
    }
    if conversation_key.is_empty() {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "conversation_key is required",
        )
        .into());
    }
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-conversation-key",
        HeaderValue::from_str(&conversation_key).map_err(|_| {
            AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "conversation_key is not a valid header value",
            )
        })?,
    );
    if approvals {
        headers.insert("x-kotoyose-approvals", HeaderValue::from_static("1"));
    }
    let mut execution = prepare(
        state,
        policy,
        owner,
        headers,
        body,
        Delivery::Detached,
        origin,
    )
    .await?;
    execution.default_timeout_seconds = default_timeout_seconds;
    start_detached(execution, lease)
        .await
        .map(|launched| launched.turn)
}

#[cfg(test)]
mod delegation_tests {
    use super::*;

    #[test]
    fn delegated_metadata_records_task_id_mode_and_scope() {
        let origin = TurnOrigin::Delegated(DelegatedFrom {
            parent_conversation_key: "parent".into(),
            parent_turn_id: "turn".into(),
            parent_alias: "boss".into(),
            task_id: "task".into(),
            mode: "async",
            scope: "grant",
            advice: None,
        });
        let metadata = origin.metadata().unwrap();
        assert_eq!(metadata["delegation_task_id"], "task");
        assert_eq!(metadata["delegation_mode"], "async");
        assert_eq!(metadata["delegation_scope"], "grant");
    }
}
