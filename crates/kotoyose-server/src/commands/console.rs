//! Console (管理者の画面) の Agents パネルが使う、会話のコマンドの一覧と取消。
//!
//! 一覧は、ラベル・状態・開始時刻・経過・終了コードと、短く切った命令 (伏せ済み) だけを返す。出力の末尾は返さない
//! (読むのは agent の `command_status`)。取消は `cancel_command` と同じく取り消すが、結果を agent が読んだものとは
//! しない (`claim_in` を呼ばない)。取り消したことは次の送信の通知に残り、`killed` は会話を起こさない。
use super::{Snapshot, Status, Stop, tool};
use crate::{ADMIN_OWNER, state::AppState};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{Value, json};
use std::sync::Arc;

/// 一覧に載せる命令の長さ (文字数)。
const COMMAND_CHARS: usize = 120;

/// 終わったものを、一覧と件数に残す時間。
const RECENT_FOR: Duration = Duration::minutes(10);

/// 一覧に出すものか: 実行中、または `RECENT_FOR` 以内に終わった。
fn shown_in_panel(snapshot: &Snapshot, now: DateTime<Utc>) -> bool {
    snapshot.status == Status::Running
        || snapshot
            .ended_at
            .is_some_and(|end| now.signed_duration_since(end) <= RECENT_FOR)
}

fn view(snapshot: &Snapshot) -> Value {
    let rfc3339 = |at: DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Secs, true);
    let command = match snapshot.command.char_indices().nth(COMMAND_CHARS) {
        Some((end, _)) => format!("{}…", &snapshot.command[..end]),
        None => snapshot.command.clone(),
    };
    json!({
        "command_id": snapshot.id,
        "label": snapshot.label,
        "status": snapshot.status.as_str(),
        "exit_code": snapshot.exit_code,
        "started_at": rfc3339(snapshot.started_at),
        "ended_at": snapshot.ended_at.map(rfc3339),
        "command": command,
    })
}

/// 会話 `key` で今見せるコマンドの数 (実行中と、10 分以内に終わったもの)。`conversation-agents` に載せ、Console が
/// 一覧を取りに行くかの目印にする。台帳の分はメモリで数え、表は数だけを問い合わせる (行は読まない)。
pub(crate) async fn count(state: &AppState, key: &str) -> usize {
    let now = Utc::now();
    let book = state.commands.list(ADMIN_OWNER, key);
    let known: Vec<String> = book.iter().map(|snapshot| snapshot.id.clone()).collect();
    let in_book = book
        .iter()
        .filter(|snapshot| shown_in_panel(snapshot, now))
        .count();
    let stored = state
        .sessions
        .count_recent_commands(ADMIN_OWNER, key, now - RECENT_FOR, &known)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "counting stored commands failed");
            0
        });
    in_book + stored
}

/// 会話 `key` のコマンド (始めた順)。
pub(crate) async fn list(state: &AppState, key: &str) -> Value {
    let now = Utc::now();
    let commands: Vec<_> = tool::snapshots(state, ADMIN_OWNER, key)
        .await
        .iter()
        .filter(|snapshot| shown_in_panel(snapshot, now))
        .map(view)
        .collect();
    json!({ "commands": commands })
}

/// 取り消して、そのあとの状態を返す。会話に無いものは `None`。終わっているものは状態をそのまま返す。
pub(crate) async fn cancel(state: &Arc<AppState>, key: &str, id: &str) -> Option<Value> {
    let snapshot = match state
        .commands
        .cancel_as(ADMIN_OWNER, key, id, 0, tool::CANCEL_WAIT, Stop::User)
        .await
    {
        Some(snapshot) => snapshot,
        None => tool::restored(state, ADMIN_OWNER, key, id, 0).await?,
    };
    Some(view(&snapshot))
}
