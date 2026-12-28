//! Console・デスクトップアプリへ「対応が要る数」を返す API。承認・質問・未読の完了を Host が数える。
//!
//! - 承認・質問は実行中のターン (`TurnRegistry`) から。委譲の子の承認は親のターンに映った分だけを数える。
//! - 未読は保存済みの既読の位置と interactions から (数え方は `kotoyose_storage::UnreadConversation` を参照)。
//!   端末ごとの状態を持たないので、ブラウザとアプリで同じ数になる。
use crate::{ADMIN_OWNER, auth::RequireAdmin, error::AppError, state::AppState};
use axum::{
    Json,
    extract::State,
    http::{StatusCode, request::Parts},
};
use kotoyose_storage::UnreadConversation;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

/// `items` に載せる未読の会話の上限 (新しい順)。`counts` は上限に関わらず全件を数える。
const MAX_UNREAD_ITEMS: usize = 100;

/// `GET /admin/chat/attention`。
///
/// ```json
/// {
///   "counts": {"approvals": 1, "questions": 0, "unread": 3, "total": 4},
///   "items": [
///     {"kind": "approval", "turn_id": "…", "conversation_key": "…", "interaction_id": 12,
///      "request_id": "…", "title": "…"},
///     {"kind": "question", "…": "approval と同じ項目"},
///     {"kind": "unread", "conversation_key": "…", "interaction_id": 34, "status": "completed",
///      "finished_at": "…", "unread_turns": 2}
///   ],
///   "conversations": {"<conversation_key>": {"approvals": 1, "questions": 0, "unread": 1}},
///   "limits": {"<conversation_key>": {"state": "waiting", "resume_at": "…", "resets_at": "…"}},
///   "running": 2,
///   "console": "…", "instance": "…"
/// }
/// ```
///
/// `console` は配っている画面の版、`instance` は Host の起動ごとの値。開いたままの画面が、更新と再起動に気づくために使う。
/// `limits` は利用制限で止まった会話の予定 (`/admin/chat/queue/{key}` の `limit` と同じ)、`running` は動いている会話の数。
/// どちらも `counts` には入れない (アイコンの数字は、対応が要るものだけ)。
/// `items` は承認・質問 (始まった順)、未読 (新しい順) の並び。
///
/// `counts` の単位が違う点に注意する。`approvals` と `questions` は要求の件数 (1 つの会話に 2 件あれば 2)、
/// `unread` は未読のある会話の数 (未読の turn が複数でも 1。turn の数は項目の `unread_turns`)。
/// `total` は 3 つの合計で、アイコンの重ね絵はこれを使う。
///
/// 未読は直近 `UNREAD_RECENT_TURNS` 件の turn の範囲で数える (これより古い未読は数えない)。
/// 利用者が止めた turn は数えず、失敗と再起動で打ち切られた turn は数える。
/// 未読の `items` と `conversations` は新しい 100 会話までで、`counts.unread` は上限なしの値。
pub(crate) async fn list(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, AppError> {
    let awaiting = state.turns.awaiting(ADMIN_OWNER);
    let unread = state.sessions.unread_conversations(ADMIN_OWNER).await?;
    let mut view = view(&awaiting, &unread);
    view["limits"] = state.delegation.limit_views().into_iter().collect();
    view["running"] = json!(state.delegation.running_conversations(&state));
    view["console"] = json!(crate::console::console_version());
    view["instance"] = json!(crate::instance_id());
    Ok(Json(view))
}

fn view(awaiting: &[crate::turns::AwaitingRequest], unread: &[UnreadConversation]) -> Value {
    let questions = awaiting.iter().filter(|request| request.question).count();
    let approvals = awaiting.len() - questions;
    let mut conversations: BTreeMap<&str, [usize; 3]> = BTreeMap::new();
    let mut items: Vec<Value> =
        Vec::with_capacity(awaiting.len() + unread.len().min(MAX_UNREAD_ITEMS));
    for request in awaiting {
        conversations.entry(&request.conversation_key).or_default()
            [usize::from(request.question)] += 1;
        items.push(json!({
            "kind": if request.question { "question" } else { "approval" },
            "turn_id": request.turn_id,
            "conversation_key": request.conversation_key,
            "interaction_id": request.interaction_id,
            "request_id": request.request_id,
            "title": request.title,
        }));
    }
    for conversation in unread.iter().take(MAX_UNREAD_ITEMS) {
        conversations
            .entry(&conversation.conversation_key)
            .or_default()[2] += 1;
    }
    items.extend(unread.iter().take(MAX_UNREAD_ITEMS).map(|conversation| {
        json!({
            "kind": "unread",
            "conversation_key": conversation.conversation_key,
            "interaction_id": conversation.interaction_id,
            "status": conversation.status,
            "finished_at": conversation.finished_at,
            "unread_turns": conversation.unread_turns,
        })
    }));
    json!({
        "counts": {
            "approvals": approvals,
            "questions": questions,
            "unread": unread.len(),
            "total": awaiting.len() + unread.len(),
        },
        "items": items,
        "conversations": conversations
            .into_iter()
            .map(|(key, [approvals, questions, unread])| {
                (key.to_owned(), json!({"approvals": approvals, "questions": questions, "unread": unread}))
            })
            .collect::<serde_json::Map<_, _>>(),
    })
}

#[derive(Deserialize)]
pub(crate) struct SeenBody {
    conversation_key: String,
    interaction_id: i64,
}

/// `POST /admin/chat/seen {conversation_key, interaction_id}` (CSRF あり)。
/// 既読の位置を `interaction_id` まで進める。戻さず、完了・失敗した turn の `id` に丸める。
/// 応答は `{"conversation_key": "…", "seen_interaction_id": 34}`。会話が無ければ 404。
pub(crate) async fn seen(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<SeenBody>,
) -> Result<Json<Value>, AppError> {
    super::chat::require_admin_csrf(&parts)?;
    if body.conversation_key.trim().is_empty() {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "conversation_key must not be empty",
        ));
    }
    if body.interaction_id <= 0 {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "interaction_id must be positive",
        ));
    }
    let seen = state
        .sessions
        .mark_seen(ADMIN_OWNER, &body.conversation_key, body.interaction_id)
        .await?
        .ok_or_else(|| AppError::new(StatusCode::NOT_FOUND, "conversation not found"))?;
    Ok(Json(json!({
        "conversation_key": body.conversation_key,
        "seen_interaction_id": seen,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turns::AwaitingRequest;

    fn waiting(conversation: &str, question: bool) -> AwaitingRequest {
        AwaitingRequest {
            question,
            turn_id: "turn".into(),
            conversation_key: conversation.into(),
            interaction_id: 7,
            request_id: format!("req-{conversation}-{question}"),
            title: "Run".into(),
        }
    }

    fn unread(conversation: &str, id: i64) -> UnreadConversation {
        UnreadConversation {
            conversation_key: conversation.into(),
            interaction_id: id,
            status: "completed".into(),
            finished_at: None,
            unread_turns: 1,
        }
    }

    #[test]
    fn counts_split_approvals_and_questions_and_group_by_conversation() {
        let body = view(
            &[waiting("a", false), waiting("a", true), waiting("b", false)],
            &[unread("a", 9), unread("c", 8)],
        );
        assert_eq!(
            body["counts"],
            json!({"approvals": 2, "questions": 1, "unread": 2, "total": 5})
        );
        assert_eq!(
            body["conversations"],
            json!({
                "a": {"approvals": 1, "questions": 1, "unread": 1},
                "b": {"approvals": 1, "questions": 0, "unread": 0},
                "c": {"approvals": 0, "questions": 0, "unread": 1},
            })
        );
        // 承認・質問が先、未読は渡された順 (新しい順)。
        let kinds: Vec<_> = body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["kind"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            ["approval", "question", "approval", "unread", "unread"]
        );
    }

    #[test]
    fn unread_items_are_capped_but_the_count_is_not() {
        let many: Vec<_> = (1..=150)
            .rev()
            .map(|id| unread(&format!("c{id}"), id))
            .collect();
        let body = view(&[], &many);
        assert_eq!(body["counts"]["unread"], 150);
        assert_eq!(body["counts"]["total"], 150);
        assert_eq!(body["items"].as_array().unwrap().len(), MAX_UNREAD_ITEMS);
        // 残すのは新しい方。
        assert_eq!(body["items"][0]["conversation_key"], "c150");
        // 内訳も同じ 100 会話まで。
        let listed = body["conversations"].as_object().unwrap();
        assert_eq!(listed.len(), MAX_UNREAD_ITEMS);
        assert!(listed.contains_key("c150") && !listed.contains_key("c50"));
    }
}
