//! いつ通知を送るか。turn の状態の変化を受けて少し待ち、attention と同じ判定でまだ対応が要れば送る。
//!
//! 出来事が起きたときにだけ予定するので、Host の起動時に既にあった項目は送らない。
//! 購読が無いときは、タイマーも DB の読み取りも動かさない。

use super::Notification;
use crate::turns::{LiveTurn, TurnSignal};
use crate::{ADMIN_OWNER, state::AppState};
use kotoyose_storage::{
    DetailPage, DetailPageRequest, SessionScope, SessionSelection, SessionSubagents,
};
use std::sync::{Arc, Weak};
use std::time::Duration;

/// 承認・質問は、すぐ答えた分を鳴らさないために少し待つ。
const WAITING_DELAY: Duration = Duration::from_secs(5);
/// 完了・失敗は、手元の画面で見ている会話を鳴らさないために、既読になるのを待つ。
const ENDED_DELAY: Duration = Duration::from_secs(10);
const MAX_TITLE_CHARS: usize = 120;

/// turn の状態の変化をここへ届ける。`build_router` が 1 度呼ぶ。
pub(crate) fn install(state: &Arc<AppState>) {
    let weak = Arc::downgrade(state);
    state
        .turns
        .set_signal_hook(move |turn, signal| on_signal(&weak, turn, signal));
}

/// turn の進行の中から呼ばれるので、待たずに別の task へ渡す。
fn on_signal(weak: &Weak<AppState>, turn: &LiveTurn, signal: TurnSignal) {
    let Some(state) = weak.upgrade() else { return };
    // attention に出るのは、Console の turn だけ (委譲の子の承認は親の turn に映る)。
    if !state.push.has_subscribers() || turn.meta.owner != ADMIN_OWNER || turn.meta.origin_child {
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let key = turn.meta.conversation_key.clone();
    let interaction_id = turn.meta.interaction_id;
    let weak = weak.clone();
    runtime.spawn(async move {
        match signal {
            TurnSignal::Waiting(request_id) => {
                tokio::time::sleep(WAITING_DELAY).await;
                waiting(&weak, &request_id).await;
            }
            TurnSignal::Ended => {
                tokio::time::sleep(ENDED_DELAY).await;
                ended(&weak, &key, interaction_id).await;
            }
        }
    });
}

/// 同じ要求は別の turn に映し直されることがあるので、要求の ID で探し、送ったことも要求の ID で覚える。
async fn waiting(weak: &Weak<AppState>, request_id: &str) {
    let Some(state) = weak.upgrade() else { return };
    if !state.push.has_subscribers() {
        return;
    }
    let Some(request) = state
        .turns
        .awaiting(ADMIN_OWNER)
        .into_iter()
        .find(|r| r.request_id == request_id)
    else {
        return;
    };
    if !state.push.first_time(request_id.to_owned()) {
        return;
    }
    let kind = if request.question {
        "question"
    } else {
        "approval"
    };
    let title = conversation_title(&state, &request.conversation_key).await;
    state
        .push
        .send_all(Notification::new(kind, &request.conversation_key, title))
        .await;
}

async fn ended(weak: &Weak<AppState>, key: &str, interaction_id: i64) {
    let Some(state) = weak.upgrade() else { return };
    if !state.push.has_subscribers() {
        return;
    }
    let unread = match state.sessions.unread_conversations(ADMIN_OWNER).await {
        Ok(unread) => unread,
        Err(error) => {
            tracing::warn!(%error, "could not check what is unread; no notification was sent");
            return;
        }
    };
    // より新しい turn が未読なら、そちらの終わりが知らせる。
    let Some(conversation) = unread
        .iter()
        .find(|c| c.conversation_key == key && c.interaction_id == interaction_id)
    else {
        return;
    };
    // 停止中の失敗は、起動後に再開するかを決めてから未読に出す。
    if conversation.status == "failed" && state.turns.is_shutting_down() {
        return;
    }
    let kind = if conversation.status == "failed" {
        "failed"
    } else {
        "completed"
    };
    let title = conversation_title(&state, key).await;
    state
        .push
        .send_all(Notification::new(kind, key, title))
        .await;
}

/// 再開を待つつもりで知らせなかった失敗を、利用者に聞くことにしたときに知らせる。
pub(crate) fn remind(state: &Arc<AppState>, key: &str, interaction_id: i64) {
    let (weak, key) = (Arc::downgrade(state), key.to_owned());
    tokio::spawn(async move {
        let Some(state) = weak.upgrade() else { return };
        // 終わってすぐなら、turn の終わりの通知がこれから確かめる。
        let row = state.sessions.find_by_id(interaction_id).await;
        let told = row.is_ok_and(|row| {
            row.and_then(|row| row.completed_at).is_some_and(|at| {
                (chrono::Utc::now() - at)
                    .to_std()
                    .is_ok_and(|age| age >= ENDED_DELAY)
            })
        });
        drop(state);
        if told {
            ended(&weak, &key, interaction_id).await;
        }
    });
}

/// 一覧の題名の元になる、依頼の文の最初の行。
fn prompt_line(prompt: &str) -> &str {
    prompt
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
}

/// 通知に出してよい会話の題名。依頼の文が題名の代わりになっている会話では None
/// (通知はロック画面にも出る。デスクトップアプリと同じ決まり)。
///
/// 利用者や agent が付けた題名と自動の題名のほかは、取り込んだ題名と確かめられ、依頼の文の切り出しでも
/// ないものだけを出す。
async fn conversation_title(state: &AppState, key: &str) -> Option<String> {
    let page = state
        .sessions
        .session_detail_page(
            key,
            SessionSelection {
                runtime: None,
                provider: None,
                scope: SessionScope::All,
                subagents: SessionSubagents::Exclude,
            },
            DetailPageRequest {
                limit: Some(1),
                before: None,
            },
        )
        .await
        .ok()?;
    let DetailPage::Page(page) = page else {
        return None;
    };
    let named = page.summary.custom_title.is_some() || page.summary.auto_title.is_some();
    let title = page.summary.title?;
    let turns = || page.first_turn.iter().chain(&page.turns);
    let quoted = turns().any(|turn| {
        let line = prompt_line(&turn.prompt);
        line.chars().take(MAX_TITLE_CHARS).eq(title.chars())
            || (!named && line.starts_with(title.trim_end_matches(['…', '.']).trim_end()))
    });
    let imported =
        || turns().any(|turn| turn.metadata["session_title"].as_str() == Some(title.as_str()));
    if quoted || title == key || !(named || imported()) {
        return None;
    }
    let title: String = title
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_TITLE_CHARS)
        .collect();
    let title = title.trim();
    (!title.is_empty()).then(|| title.to_owned())
}
