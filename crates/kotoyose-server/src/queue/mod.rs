//! 実行中に送った追加メッセージのキュー。
//!
//! 溜めた文は Host に保存し (端末をまたいで同じものが見える)、turn が**正常に終わった**あとに 1 つにまとめて
//! 1 回で送る。失敗・停止・時間切れ・Host の再起動で終わったときは送らずに保留にし、利用者の操作
//! (`send-now` / 削除) で解く。送るのは通常の管理者の送信と同じ経路で、子の完了通知もまとめて前置される。
//!
//! `flush` は先に会話の予約 (`TurnRegistry::reserve`) を取ってから、取り出しと削除を 1 トランザクションで行う。
//! 予約が取れなければ何も取り出さない。送れなかった分は元の id のまま戻す。

mod api;
mod files;
mod merge;
mod runtime;
mod steer;
#[cfg(test)]
mod tests;

pub(crate) use api::{
    Rejection, coded, csrf, current, delete_all, delete_item, list, patch_item, post, send_now,
};
pub(crate) use runtime::{Outcome, QueueRuntime, SettleGuard};
pub(crate) use steer::{delete as delete_steer, post as steer};

use crate::delegation::TurnSettings;
use crate::{
    ADMIN_OWNER, AppState,
    routes::{
        chat_files::FileProblem,
        chat_turn::{StartFailure, TurnOrigin, TurnStart, try_start_reserved_turn},
    },
    turns::{LiveTurn, Status},
};
use kotoyose_domain::approval::PresetId;
use kotoyose_protocol::{ChatCompletionRequest, TurnSelection};
use kotoyose_storage::{QueueLimits, QueueSnapshot, QueuedMessage, SessionSettings, TakeOutcome};
use serde_json::{Value, json};
use std::{future::Future, sync::Arc};

/// 1 会話に積める件数。
pub(crate) const MAX_ITEMS: usize = 20;
/// 1 会話に積める `content` の合計 (画像を含む)。
pub(crate) const MAX_BYTES: i64 = 8 * 1024 * 1024;
/// 1 会話の全件で、画像は 20 枚まで (1 メッセージの上限と同じ。まとめて 1 通で送るため)。
pub(crate) const MAX_IMAGES: usize = 20;
pub(crate) const LIMITS: QueueLimits = QueueLimits {
    max_items: MAX_ITEMS,
    max_bytes: MAX_BYTES,
    max_images: MAX_IMAGES,
};

/// 保留の理由コード。画面の文言の鍵になる。
pub(crate) mod reason {
    pub(crate) const FAILED: &str = "failed";
    pub(crate) const STOPPED: &str = "stopped";
    pub(crate) const TIMEOUT: &str = "timeout";
    pub(crate) const APPROVAL_DENIED: &str = "approval_denied";
    pub(crate) const HOST_RESTART: &str = "host_restart";
    pub(crate) const USAGE_LIMIT: &str = "usage_limit";
    /// まとめた文を送り始められなかった (モデルの設定が無いなど)。
    pub(crate) const START_FAILED: &str = "start_failed";
    /// 渡ったか確かめられなかった途中指示を戻した。自動では流さず、利用者が流すか消すかを決める。
    pub(crate) const STEER_UNCONFIRMED: &str = "steer_unconfirmed";
}

#[derive(Clone, Copy)]
pub(crate) enum Mode {
    /// turn の終わりや追加の直後の自動の送信。保留中は送らない。
    /// `settling` は呼び出し側が自分で持つ「決着待ち」の数。それより多く居れば、他の `settle` の最後の見直しに任せる。
    Auto { settling: u32 },
    /// 利用者の操作 (`send-now`)。保留を解いて送る。
    Manual,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Flush {
    /// まとめて送り始めた。
    Started,
    Empty,
    /// 保留中なので送らなかった。
    Held,
    /// 会話が別の turn で埋まっている。その turn の終わりが続きを引き受ける。
    Busy,
    Draining,
    /// 送り始められなかった。メッセージは保留つきで戻してある。理由は短い固定の分類だけ。
    Failed(&'static str),
}

/// 終了した親 turn の結末をキューの扱いに直す。
pub(crate) fn outcome_of(status: Status, turn: &LiveTurn) -> Outcome {
    if matches!(status, Status::Completed) {
        return Outcome::Completed;
    }
    if turn.stopped_by_restart() {
        return Outcome::Held(reason::HOST_RESTART);
    }
    Outcome::Held(match turn.terminal_error_code().as_deref() {
        Some("cancelled") => reason::STOPPED,
        Some("timeout") => reason::TIMEOUT,
        Some("rate_limited") => reason::USAGE_LIMIT,
        Some("tool_refused") => reason::APPROVAL_DENIED,
        _ => reason::FAILED,
    })
}

/// 結末をキューへ反映する。反映は冪等。まとめて送り始めたら true。
/// `own` は呼び出し側が持つ「決着待ち」の数 (`settle` の最初の反映は 1、それ以外は 0)。
pub(crate) async fn apply(state: &Arc<AppState>, key: &str, outcome: &Outcome, own: u32) -> bool {
    match outcome {
        Outcome::Completed => {
            flush(state, key, Mode::Auto { settling: own }).done().await == Flush::Started
        }
        Outcome::Held(reason) => {
            if let Err(error) = state.sessions.hold_queue(key, reason).await {
                tracing::error!(conversation = %key, %error, "holding the queue failed");
            }
            false
        }
    }
}

/// 親 turn の `settle` の最後に呼ぶ。キューの結末への反映は、起床より先に行う。
/// 目印を外した後にもう一度反映するのは、外す前後に挿入された分を取りこぼさないため。
/// まとめて送り始めたら true (起床は要らない)。
pub(crate) async fn settled(
    state: &Arc<AppState>,
    key: &str,
    guard: SettleGuard,
    outcome: Outcome,
) -> bool {
    settled_between(state, key, guard, outcome, std::future::ready(())).await
}

/// `settled` の本体。`between` は最初の反映の後、目印を外す前に待つ (試験が挿入を差し込む継ぎ目)。
async fn settled_between(
    state: &Arc<AppState>,
    key: &str,
    guard: SettleGuard,
    outcome: Outcome,
    between: impl Future<Output = ()>,
) -> bool {
    if apply(state, key, &outcome, 1).await {
        guard.finish(outcome);
        return true;
    }
    between.await;
    guard.finish(outcome.clone());
    // 他の `settle` が最後の見直しを持つあいだは、その結果に任せる (最後に外した者が必ず流す)。
    apply(state, key, &outcome, 0).await
}

/// 会話の予約が埋まっているあいだに溜まった分を、予約の解放で流し直すよう頼む。
/// 印を立ててから空きを見る順にして、解放が印の前に済んでいても取りこぼさない。
pub(crate) fn recheck(state: &Arc<AppState>, key: &str) {
    state.queue.request_recheck(key);
    if !state.turns.is_reserved(ADMIN_OWNER, key) && state.queue.take_recheck(key) {
        spawn_flush(state, key);
    }
}

fn spawn_flush(state: &Arc<AppState>, key: &str) {
    // 予約は同期の文脈 (Drop) でも解放される。タスクを起こせるときだけ起こす。
    if tokio::runtime::Handle::try_current().is_ok() {
        drop(flush(state, key, Mode::Auto { settling: 0 }));
    }
}

/// 管理者の会話の予約が解放されたとき、流し直しの印があれば流す。
/// 起動前の失敗・`launch` の失敗・起床の見送り・会話の削除・復元の見送りなど、決着待ちの目印を持たない持ち主の後ろで
/// 挿入された分を取りこぼさないため。
pub(crate) fn install_release_hook(state: &Arc<AppState>) {
    let weak = Arc::downgrade(state);
    state.turns.set_release_hook(move |key| {
        let Some(state) = weak.upgrade() else { return };
        if state.queue.take_recheck(key) {
            spawn_flush(&state, key);
        }
    });
}

/// 溜まった分を取り出し、まとめて 1 回の送信として始める。
///
/// 別のタスクで動かす。送信の開始は `settle` を起こし、`settle` はここを呼ぶので、そのまま `await` すると
/// 非同期の再帰になって `Send` を証明できない (`try_wake` と同じ形で切る)。
pub(crate) fn flush(state: &Arc<AppState>, key: &str, mode: Mode) -> Flushing {
    let (state, key) = (state.clone(), key.to_owned());
    Flushing(tokio::spawn(
        async move { flush_now(&state, &key, mode).await },
    ))
}

/// `flush` の結果を待つ。タスクが落ちたときは失敗として返す。
pub(crate) struct Flushing(tokio::task::JoinHandle<Flush>);

impl Flushing {
    pub(crate) async fn done(self) -> Flush {
        self.0.await.unwrap_or_else(|error| {
            tracing::error!(%error, "flushing the queue panicked");
            Flush::Failed("internal")
        })
    }
}

async fn flush_now(state: &Arc<AppState>, key: &str, mode: Mode) -> Flush {
    if state.work.is_draining() {
        return Flush::Draining;
    }
    // 空の会話では、予約もトランザクションも張らない。
    match state.sessions.queued_count(key).await {
        Ok(0) => return Flush::Empty,
        Ok(_) => {}
        Err(error) => {
            tracing::error!(conversation = %key, %error, "counting the queue failed");
            return Flush::Failed("storage");
        }
    }
    let snapshot = match state.sessions.queue_snapshot(key).await {
        Ok(snapshot) => snapshot,
        Err(error) => {
            tracing::error!(conversation = %key, %error, "reading the queue failed");
            return Flush::Failed("storage");
        }
    };
    // 保留中の分は自動では流さないので、予約もしない。一瞬の予約が、直後の Send now や送信を
    // `turn_in_progress` で断らせないようにする。
    if matches!(mode, Mode::Auto { .. }) && snapshot.hold.is_some() {
        return Flush::Held;
    }
    // 数えた後に消されて空になっていたときも、同じ理由で予約しない。
    if snapshot.items.is_empty() {
        return Flush::Empty;
    }
    // 取り出すと「未送信のキューがある会話」の保護が外れる。turn が始まるまでの間に期限の掃除が添付を
    // 消さないよう、先に使ったことにする。
    if let Err(error) = touch_queued_files(state, &snapshot).await {
        tracing::error!(conversation = %key, %error, "touching queued attachments failed");
        return Flush::Failed("storage");
    }
    // 予約を先に取る。取れなければ取り出さない (二重送信と、起動できないままの取り出しを避ける)。
    let Ok(lease) = state.turns.reserve(ADMIN_OWNER, key) else {
        // 自動の送信は、予約の持ち主が手放したときに続きを引き受ける。
        if matches!(mode, Mode::Auto { .. }) {
            recheck(state, key);
        }
        return Flush::Busy;
    };
    // 他の `settle` が結末を反映している途中なら、その結末 (保留かもしれない) を待つ。最後に目印を外す者が流す。
    if let Mode::Auto { settling } = mode
        && state.queue.settling_count(key) > settling
    {
        return Flush::Busy;
    }
    let items = match state
        .sessions
        .take_queued_messages(key, matches!(mode, Mode::Auto { .. }))
        .await
    {
        Ok(TakeOutcome::Taken(items)) => items,
        Ok(TakeOutcome::Held) => return Flush::Held,
        Ok(TakeOutcome::Empty) => return Flush::Empty,
        Err(error) => {
            tracing::error!(conversation = %key, %error, "taking the queue failed");
            return Flush::Failed("storage");
        }
    };
    let start = match start_for(state, key, &items).await {
        Ok(start) => start,
        Err(what) => return give_back(state, key, &items, what).await,
    };
    match try_start_reserved_turn(state.clone(), start, Some(lease)).await {
        Ok(_) => Flush::Started,
        Err(StartFailure::Http(error)) => {
            tracing::warn!(conversation = %key, status = %error.status, "the queued turn was refused");
            // 添付が理由なら、何をすればよいか分かる文を返す。
            let what = FileProblem::message_of(&error.detail).unwrap_or("start");
            give_back(state, key, &items, what).await
        }
        Err(StartFailure::Busy | StartFailure::NothingToDeliver) => {
            give_back(state, key, &items, "start").await
        }
    }
}

async fn touch_queued_files(
    state: &AppState,
    snapshot: &QueueSnapshot,
) -> Result<(), kotoyose_storage::StorageError> {
    let ids: Vec<String> = snapshot
        .items
        .iter()
        .flat_map(|item| files::ids(&item.settings))
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    state.sessions.touch_files(&ids, chrono::Utc::now()).await
}

/// 送れなかった分を保留つきで戻す。会話が消えていれば戻さずに捨てる。戻すのは失敗したら 1 回だけやり直す。
async fn give_back(
    state: &Arc<AppState>,
    key: &str,
    items: &[QueuedMessage],
    what: &'static str,
) -> Flush {
    tracing::warn!(conversation = %key, what, "queued messages could not be sent; holding them");
    for attempt in 1..=2 {
        match state
            .sessions
            .restore_queued_messages(key, items, Some(reason::START_FAILED))
            .await
        {
            Ok(true) => break,
            Ok(false) => {
                tracing::warn!(
                    conversation = %key,
                    count = items.len(),
                    "the conversation was deleted; the queued messages were discarded"
                );
                break;
            }
            Err(error) if attempt == 1 => {
                tracing::warn!(conversation = %key, %error, "restoring queued messages failed; retrying");
            }
            Err(error) => {
                tracing::error!(
                    conversation = %key,
                    count = items.len(),
                    %error,
                    "restoring queued messages failed; they are lost"
                );
            }
        }
    }
    Flush::Failed(what)
}

/// まとめた 1 件の送信。通常の管理者の送信と同じ種別で、まとめた件数だけを `queued` に残す。
async fn start_for(
    state: &AppState,
    key: &str,
    items: &[QueuedMessage],
) -> Result<TurnStart, &'static str> {
    let (content, last) = merge::merge(items)?;
    let saved = state
        .sessions
        .get_session_settings(key)
        .await
        .map_err(|_| "storage")?;
    let settings = current_settings(&last, &saved);
    let files_consent = items
        .iter()
        .filter(|item| !files::ids(&item.settings).is_empty())
        .all(|item| {
            merge::parse_settings(&item.settings)
                .is_ok_and(|item| consented(&current_settings(&item, &saved)))
        });
    let child_consent = child_consented(&last, &saved);
    let child_files_consent = items
        .iter()
        .filter(|item| !files::ids(&item.settings).is_empty())
        .all(|item| {
            merge::parse_settings(&item.settings).is_ok_and(|item| child_consented(&item, &saved))
        });
    let content = serde_json::to_value(&content).map_err(|_| "content")?;
    // 本文のブロックは積んだときに入れてある。id は送る時点の確かめ直しに使う。
    let mut attached: Vec<String> = Vec::new();
    for id in items.iter().flat_map(|item| files::ids(&item.settings)) {
        if !attached.contains(&id) {
            attached.push(id);
        }
    }
    let body = send_body(&settings, content, &attached)?;
    Ok(TurnStart {
        policy: None,
        owner: ADMIN_OWNER.into(),
        conversation_key: key.into(),
        body,
        approvals: settings.approvals,
        origin: TurnOrigin::Queued {
            count: items.len(),
            files_consent,
            child_consent,
            child_files_consent,
        },
        default_timeout_seconds: None,
    })
}

/// 送る設定が、フォルダ共有の同意を持つか。
fn consented(settings: &TurnSettings) -> bool {
    settings
        .selection
        .as_ref()
        .is_some_and(|selection| selection["allow_training_workspace"] == true)
}

/// Child の turn で、積んだときのファイルの同意が今も使えるか。Child では同意がファイルを渡してよいかだけに
/// 使われるので、作業フォルダが無くても落とさない。place (alias の形では alias が決める) と、フォルダを送って
/// いればフォルダが、今の保存値と同じことは Host と同じく求める。
fn child_consented(item: &TurnSettings, saved: &SessionSettings) -> bool {
    item.selection
        .as_ref()
        .and_then(|value| serde_json::from_value::<TurnSelection>(value.clone()).ok())
        .is_some_and(|selection| {
            selection.allow_training_workspace
                && (selection.model.is_none() || selection.place == saved.place)
        })
        && (item.cwd.is_none() || item.cwd == saved.cwd)
}

/// まとめた本文を送る要求。
fn send_body(
    settings: &TurnSettings,
    content: Value,
    files: &[String],
) -> Result<ChatCompletionRequest, &'static str> {
    serde_json::from_value(json!({
        "model": settings.model,
        "selection": settings.selection,
        "cwd": settings.cwd,
        "reasoning_effort": settings.reasoning_effort,
        "stream": true,
        "messages": [{"role": "user", "content": content}],
        "files": (!files.is_empty()).then_some(files),
    }))
    .map_err(|_| "request")
}

/// 送る時点の設定。モデルと一緒に決まるものは、最後の 1 件のもの:
/// model・reasoning_effort・`approvals` (承認の問い合わせに答えられる画面か)・選んだモデルの参照 (`selection.model` /
/// `effort` / `connection`)・cwd の有無・フォルダ共有の同意。
/// 承認 preset・toolset・place・project は会話の現在の保存値で、積んだ後に承認を厳しくしてもその値で流れる。
///
/// cwd は、項目が持っていたときだけ付け、値は今の保存値にする (place と cwd は一緒に保存されるので食い違わせない)。
/// 項目に cwd が無ければ (フォルダを使わないモデルなど) 保存値があっても付けない。
/// 同意は、項目が同意を持ち、かつ項目の cwd と place が今の保存値と同じときだけ付ける (別のフォルダや、別のマシンの
/// 同じ名前のフォルダへ同意を広げない)。alias の形では place は alias が決めるので、cwd だけを比べる。
/// 同意は項目ごとの値で、自動起床など他の経路へは広げない。
fn current_settings(last: &TurnSettings, saved: &SessionSettings) -> TurnSettings {
    let queued: Option<TurnSelection> = last
        .selection
        .as_ref()
        .and_then(|value| serde_json::from_value(value.clone()).ok());
    let consent = queued.as_ref().is_some_and(|selection| {
        selection.allow_training_workspace
            && (selection.model.is_none() || selection.place == saved.place)
    }) && last.cwd.is_some()
        && last.cwd == saved.cwd;
    let cwd = last.cwd.as_ref().and(saved.cwd.clone());
    let chosen = queued.filter(|selection| selection.model.is_some());
    let approval: Option<PresetId> = saved
        .approval
        .as_ref()
        .and_then(|name| serde_json::from_value(json!(name)).ok());
    let selection = match chosen {
        Some(chosen) => Some(TurnSelection {
            model: chosen.model,
            effort: chosen.effort,
            toolset: saved.toolset.clone(),
            place: saved.place.clone(),
            approval,
            project: saved.project.clone(),
            connection: chosen.connection,
            allow_training_workspace: consent,
            ..Default::default()
        }),
        None => (approval.is_some() || saved.project.is_some() || consent).then(|| TurnSelection {
            approval,
            project: saved.project.clone(),
            allow_training_workspace: consent,
            ..Default::default()
        }),
    };
    TurnSettings {
        model: last.model.clone(),
        selection: selection.map(|selection| json!(selection)),
        reasoning_effort: last.reasoning_effort.clone(),
        cwd,
        approvals: last.approvals,
    }
}

/// Host の起動時に 1 度呼ぶ。キューが残っている会話は全部保留にする。
/// 再起動で終わった turn が、流してよい終わり方だったかを確かめられないため、安全側に倒す。
/// 3 回まで試し、それでも書けなければ失敗を返す (保留にできないまま起動すると、残った分が勝手に流れうる)。
pub async fn hold_on_startup(state: &AppState) -> Result<(), kotoyose_storage::StorageError> {
    let held = retry(3, std::time::Duration::from_millis(500), || {
        state.sessions.hold_all_queues(reason::HOST_RESTART)
    })
    .await?;
    if held > 0 {
        tracing::info!(held, "queued messages are on hold after the restart");
    }
    Ok(())
}

async fn retry<T, Fut: Future<Output = Result<T, kotoyose_storage::StorageError>>>(
    attempts: u32,
    delay: std::time::Duration,
    mut op: impl FnMut() -> Fut,
) -> Result<T, kotoyose_storage::StorageError> {
    let mut attempt = 1;
    loop {
        match op().await {
            Ok(value) => return Ok(value),
            Err(error) if attempt >= attempts => return Err(error),
            Err(error) => {
                tracing::warn!(%error, attempt, "holding the queues failed; retrying");
                attempt += 1;
                tokio::time::sleep(delay).await;
            }
        }
    }
}
