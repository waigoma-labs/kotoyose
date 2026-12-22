//! `POST /admin/chat/turns/{turn_id}/steer`: 実行中の turn へ途中で指示を渡す。
//!
//! 渡せるときは driver へ直接渡す (`handled: "steered"`)。渡せないとき (driver が受けない・承認待ち・
//! 開始直後・`/` で始まる文・その会話にキューが溜まっているときなど) は、3b のキューへ積むのと同じ処理に落ちる
//! (`handled: "queued"`)。
//!
//! 「渡した」の確認 (`accepted`) は短い上限まで待つ。上限を過ぎても未確認のまま `steered` を返し、
//! 後から渡せなかったと分かったら、別の task が 1 回だけキューへ戻す。送り直しはしないので二重にならない。
//! 渡ったことは driver が自分のストリームに `user_steer` として流す (保存・出力ガード・位置は他のイベントと同じ)。
//! `interactions.prompt` は変えない。
//!
//! 戻すときの扱い:
//! - 書く前に決まった失敗 (受けられない・上限超過・断られた) は、普通に積む。会話が空いていればそのまま流れる。
//!   送る前に取った `epoch` を持ち回るので、その後に停止・失敗で終わった turn の結末は、戻した分にも及ぶ (保留になる)。
//! - 渡ったか確かめられなかった失敗 (`Unconfirmed`) は、積むのと同時に `steer_unconfirmed` で保留にする。
use super::{
    api::{self, PostBody, Ready, Rejection},
    reason,
};
use crate::{
    ADMIN_OWNER, auth::RequireAdmin, error::AppError, state::AppState, turns::LiveTurn,
    work_gauge::WorkGuard,
};
use axum::{
    Json,
    extract::{Path, State},
    http::{StatusCode, request::Parts},
    response::{IntoResponse, Response},
};
use kotoyose_domain::TurnEvent;
use kotoyose_runtime::{SteerFailure, SteerProgress, SteerTicket, Steerable};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::watch;

/// 「渡した」の確認を待つ上限。過ぎたら未確認のまま返す。
const ACCEPT_WAIT: Duration = Duration::from_secs(3);
const REQUEST_ID_MAX: usize = 128;
/// 同じ `request_id` の再送を同じ結果で返し続ける時間と件数の上限。
const REMEMBER: Duration = Duration::from_secs(600);
const REMEMBER_MAX: usize = 1024;

#[derive(Deserialize)]
pub(crate) struct SteerBody {
    /// 渡す指示の本文 (テキストだけ)。
    text: String,
    /// 画面が 1 回の操作ごとに振る識別子。同じ turn への同じ値の再送は、結果を返すだけで 2 度目は送らない。
    request_id: String,
    /// 渡せずキューへ落ちるときの `TurnSettings` (キューの追加と同じ)。省くと turn のモデルで積む。
    #[serde(default)]
    settings: Option<Value>,
}

/// `request_id` ごとの結果の覚え。`None` は実行中、`Some(None)` は失敗 (再送は最初からやり直せる)。
type Slot = watch::Receiver<Option<Option<Value>>>;
type Publisher = watch::Sender<Option<Option<Value>>>;

struct Entry {
    slot: Slot,
    at: Instant,
    /// 作り直された覚えを、古い持ち主が消さないための番号。
    generation: u64,
}

#[derive(Default)]
struct Seen {
    entries: HashMap<(String, String), Entry>,
    next_generation: u64,
}

pub(crate) struct SteerRequests {
    seen: Mutex<Seen>,
    /// 「渡した」の確認を待つ上限 (ミリ秒)。試験で短くするため、定数を初期値にして差し替えられる。
    accept_wait_ms: AtomicU64,
}

enum Claim {
    Owner {
        publisher: Publisher,
        generation: u64,
    },
    Waiter(Slot),
}

impl Default for SteerRequests {
    fn default() -> Self {
        Self {
            seen: Mutex::default(),
            accept_wait_ms: AtomicU64::new(ACCEPT_WAIT.as_millis() as u64),
        }
    }
}

impl SteerRequests {
    fn accept_wait(&self) -> Duration {
        Duration::from_millis(self.accept_wait_ms.load(Ordering::Relaxed))
    }

    #[cfg(test)]
    pub(super) fn set_accept_wait(&self, wait: Duration) {
        self.accept_wait_ms
            .store(wait.as_millis() as u64, Ordering::Relaxed);
    }

    fn claim(&self, turn: &str, request: &str) -> Claim {
        let mut seen = self.seen.lock().unwrap();
        // 決着して期限が過ぎたものは捨てる。実行中のものは持ち主が居るので残す。
        seen.entries
            .retain(|_, entry| entry.slot.borrow().is_none() || entry.at.elapsed() < REMEMBER);
        let key = (turn.to_owned(), request.to_owned());
        if let Some(entry) = seen.entries.get(&key) {
            return Claim::Waiter(entry.slot.clone());
        }
        if seen.entries.len() >= REMEMBER_MAX {
            // 追い出すのは、決着済みのうちいちばん古いもの。実行中しか無いときは、あふれても入れる。
            let oldest = seen
                .entries
                .iter()
                .filter(|(_, entry)| entry.slot.borrow().is_some())
                .min_by_key(|(_, entry)| entry.at)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                seen.entries.remove(&oldest);
            }
        }
        seen.next_generation += 1;
        let generation = seen.next_generation;
        let (publisher, slot) = watch::channel(None);
        seen.entries.insert(
            key,
            Entry {
                slot,
                at: Instant::now(),
                generation,
            },
        );
        Claim::Owner {
            publisher,
            generation,
        }
    }

    /// 番号が一致する覚えだけを消す。
    fn forget(&self, turn: &str, request: &str, generation: u64) {
        let mut seen = self.seen.lock().unwrap();
        let key = (turn.to_owned(), request.to_owned());
        if seen
            .entries
            .get(&key)
            .is_some_and(|entry| entry.generation == generation)
        {
            seen.entries.remove(&key);
        }
    }
}

/// 持ち主が結果を出す口。結果を出さずに捨てられたとき (失敗・panic) は、覚えを消して待っている側に
/// 「失敗した」と知らせる。待っている側はそれを見て自分がやり直す。
struct Publish {
    state: Arc<AppState>,
    turn: String,
    request: String,
    generation: u64,
    publisher: Publisher,
    done: bool,
}

impl Publish {
    fn succeed(mut self, reply: &Value) {
        self.done = true;
        let _ = self.publisher.send(Some(Some(reply.clone())));
    }
}

impl Drop for Publish {
    fn drop(&mut self) {
        if !self.done {
            self.state
                .queue
                .steers
                .forget(&self.turn, &self.request, self.generation);
            let _ = self.publisher.send(Some(None));
        }
    }
}

fn not_found() -> Rejection {
    AppError::new(StatusCode::NOT_FOUND, "turn not found")
        .into_response()
        .into()
}

/// 本文の頭で読み飛ばす文字。空白と、見えない書式文字 (soft hyphen・ゼロ幅・方向制御・BOM など)。
fn is_skipped(c: char) -> bool {
    c.is_whitespace()
        || matches!(c,
            '\u{00AD}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}')
}

/// `/` で始まる文は、claude がスラッシュコマンドとして解釈しうる。途中指示では確かめられないので、
/// 安全側に倒して通常のキュー (次の turn の入力) に回す。
fn steerable_text(text: &str) -> bool {
    !text.trim_start_matches(is_skipped).starts_with('/')
}

pub(crate) async fn post(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(turn_id): Path<String>,
    parts: Parts,
    Json(body): Json<SteerBody>,
) -> Result<Response, Rejection> {
    api::csrf(&parts)?;
    let live = state
        .turns
        .get(ADMIN_OWNER, &turn_id)
        .ok_or_else(not_found)?;
    if body.text.trim().is_empty() {
        return Err(api::invalid("text must not be empty"));
    }
    let id_chars = body.request_id.chars().count();
    if body.request_id.trim().is_empty() || id_chars > REQUEST_ID_MAX {
        return Err(api::invalid("request_id must be 1 to 128 characters"));
    }
    if live.meta.origin_child {
        return Err(api::coded(
            StatusCode::CONFLICT,
            "not_steerable",
            "A delegated turn cannot be steered.",
        ));
    }
    loop {
        match state.queue.steers.claim(&turn_id, &body.request_id) {
            Claim::Waiter(mut slot) => {
                let done = slot
                    .wait_for(|value| value.is_some())
                    .await
                    .map(|value| value.clone());
                // 最初の呼び出しが失敗していたら (`Some(None)`)、覚えは消えているので、ここから自分がやり直す。
                if let Ok(Some(Some(reply))) = done {
                    return Ok(Json(reply).into_response());
                }
            }
            Claim::Owner {
                publisher,
                generation,
            } => {
                let settings = body.settings.clone().unwrap_or_else(|| {
                    live.meta
                        .turn_settings
                        .clone()
                        .unwrap_or_else(|| json!({"model": live.meta.model, "approvals": false}))
                });
                let publish = Publish {
                    state: state.clone(),
                    turn: turn_id,
                    request: body.request_id,
                    generation,
                    publisher,
                    done: false,
                };
                let (task_state, text) = (state.clone(), body.text);
                // 接続が切れても最後まで進める。途中で止まると、渡したのに結果が残らない。
                let reply = tokio::spawn(async move {
                    let reply = run(&task_state, live, text, settings).await?;
                    publish.succeed(&reply);
                    Ok::<_, Rejection>(reply)
                })
                .await
                .map_err(|_| api::internal())??;
                return Ok(Json(reply).into_response());
            }
        }
    }
}

fn queued(item_id: i64, flushed: bool, held: Option<&str>) -> Value {
    let mut reply = json!({"handled": "queued", "queue_id": item_id, "flushed": flushed});
    if let Some(reason) = held {
        reply["held"] = json!(reason);
    }
    reply
}

/// 渡せるなら渡し、渡せなければキューへ積む。
async fn run(
    state: &Arc<AppState>,
    live: Arc<LiveTurn>,
    text: String,
    settings: Value,
) -> Result<Value, Rejection> {
    let key = live.meta.conversation_key.clone();
    // 渡す前に、キューへ落ちたときの形を検証しておく (渡した後に 422 で落とさない)。
    let ready = api::prepare(&PostBody {
        content: json!(text),
        settings,
        files: Vec::new(),
    })?;
    // 渡した後の決着を待つ間は、Host の更新 (drain) に「作業中」と数えさせる。
    let work = state
        .work
        .enter()
        .map_err(|draining| Rejection::from(draining.http().into_response()))?;
    // キューに溜まっている分があるときは、順番を入れ替えないよう、この文も末尾へ積む。
    let backlog = state
        .sessions
        .queued_count(&key)
        .await
        .map_err(api::storage)?
        > 0;
    if !backlog && steerable_text(&text) && matches!(live.steerable(), Steerable::Yes) {
        // 送る前に印を取る。送った後に終わった turn の結末 (保留) を、戻すときに拾うため。
        let epoch = state.queue.epoch();
        match live.steer(text.clone()) {
            Ok(ticket) => return sent(state, live, key, text, ready, epoch, work, ticket).await,
            // 受付の瞬間に受けられなくなった。キューへ落ちる。
            Err(failure) => tracing::debug!(reason = failure.as_str(), "steer not accepted"),
        }
    }
    let (item, flushed) = api::add_item(state, &key, ready, std::future::ready(())).await?;
    Ok(queued(item.id, flushed, None))
}

/// 渡せなかった steer をキューへ戻す。確かめられなかった (`Unconfirmed`) ものは保留にして戻す。
/// 会話がもう無ければ戻さず捨てる (戻すと、削除した会話の孤児の行になる)。そのときは `Err(gone)` を返す。
async fn put_back(
    state: &Arc<AppState>,
    key: &str,
    ready: Ready,
    epoch: super::runtime::Epoch,
    why: SteerFailure,
) -> Result<Value, PutBackError> {
    let gone = || {
        // 本文は出さない。
        tracing::info!(conversation = %key, "the conversation was deleted; an undelivered steer was discarded");
        PutBackError::Gone
    };
    if why == SteerFailure::Unconfirmed {
        let held = reason::STEER_UNCONFIRMED;
        let item = api::requeue_held(state, key, ready, held).await?;
        let item = item.ok_or_else(gone)?;
        return Ok(queued(item.id, false, Some(held)));
    }
    let requeued = api::requeue(state, key, ready, epoch).await?;
    let (item, flushed) = requeued.ok_or_else(gone)?;
    Ok(queued(item.id, flushed, None))
}

/// `put_back` が戻せなかった理由。
enum PutBackError {
    /// 会話が削除されていた。本文は捨てて、警告も出さない (消した会話への警告は要らない)。
    Gone,
    Failed(Rejection),
}

impl From<Rejection> for PutBackError {
    fn from(rejection: Rejection) -> Self {
        Self::Failed(rejection)
    }
}

#[allow(clippy::too_many_arguments)]
async fn sent(
    state: &Arc<AppState>,
    live: Arc<LiveTurn>,
    key: String,
    text: String,
    ready: Ready,
    epoch: super::runtime::Epoch,
    work: WorkGuard,
    mut ticket: SteerTicket,
) -> Result<Value, Rejection> {
    let confirmed =
        match tokio::time::timeout(state.queue.steers.accept_wait(), ticket.accepted()).await {
            // 上限内に渡せなかったと分かった。ここでキューへ戻す (後続の task は作らない)。
            Ok(SteerProgress::Undelivered(why)) => {
                return match put_back(state, &key, ready, epoch, why).await {
                    Ok(reply) => Ok(reply),
                    Err(PutBackError::Gone) => Err(api::gone()),
                    Err(PutBackError::Failed(rejection)) => Err(rejection),
                };
            }
            Ok(_) => true,
            Err(_) => false,
        };
    // 結果を返したあとも、渡った / 渡らなかったの決着を 1 つの task が見届ける。
    let state = state.clone();
    tokio::spawn(async move {
        let _work = work;
        settle(&state, &live, &key, text, ready, epoch, ticket).await;
    });
    Ok(json!({"handled": "steered", "confirmed": confirmed}))
}

/// 決着を待つ。渡ったことは driver が `user_steer` として流すので、ここでは何もしない。
/// 渡らなかったら (turn の終了後でも) 1 回だけキューへ戻す。
async fn settle(
    state: &Arc<AppState>,
    live: &LiveTurn,
    key: &str,
    text: String,
    ready: Ready,
    epoch: super::runtime::Epoch,
    mut ticket: SteerTicket,
) {
    let Err(why) = ticket.settled().await else {
        return;
    };
    tracing::info!(turn = %live.turn_id, reason = why.as_str(), "steer was not delivered; queueing it");
    match put_back(state, key, ready, epoch, why).await {
        Ok(_) | Err(PutBackError::Gone) => return,
        Err(PutBackError::Failed(_)) => {}
    }
    // 戻せなかった。本文を失うので、動いている turn には本文の先頭を載せた警告で知らせる。
    // 終わっていればログだけ (本文は入れず、長さと会話だけ)。
    let preview: String = text.chars().take(200).collect();
    let warned = live.inject(TurnEvent::Warning {
        message: format!("A steer could not be delivered or queued. Send it again: {preview}"),
    });
    if !warned {
        tracing::error!(
            conversation = %key,
            chars = text.chars().count(),
            "an undelivered steer could not be queued and was lost"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(requests: &SteerRequests, turn: &str, request: &str) -> (Publisher, u64) {
        match requests.claim(turn, request) {
            Claim::Owner {
                publisher,
                generation,
            } => (publisher, generation),
            Claim::Waiter(_) => panic!("expected to own {turn}/{request}"),
        }
    }

    fn len(requests: &SteerRequests) -> usize {
        requests.seen.lock().unwrap().entries.len()
    }

    fn finish(publisher: &Publisher) {
        publisher.send_replace(Some(Some(json!({"handled": "steered"}))));
    }

    #[test]
    fn only_the_current_generation_may_forget() {
        let requests = SteerRequests::default();
        let (first, old) = owner(&requests, "t", "r");
        // 持ち主が失敗して消え、別の呼び出しが作り直した。
        requests.forget("t", "r", old);
        let (_second, new) = owner(&requests, "t", "r");
        assert_ne!(old, new);
        // 古い持ち主の後始末 (遅れて届いた forget) は、作り直された覚えを消さない。
        requests.forget("t", "r", old);
        assert!(matches!(requests.claim("t", "r"), Claim::Waiter(_)));
        requests.forget("t", "r", new);
        assert_eq!(len(&requests), 0);
        drop(first);
    }

    #[test]
    fn expired_settled_entries_are_dropped_at_the_start_of_a_claim() {
        let requests = SteerRequests::default();
        let (done, _) = owner(&requests, "t", "done");
        finish(&done);
        let (_running, _) = owner(&requests, "t", "running");
        {
            let mut seen = requests.seen.lock().unwrap();
            for entry in seen.entries.values_mut() {
                entry.at = Instant::now() - REMEMBER - Duration::from_secs(1);
            }
        }
        // 決着して期限が過ぎたものだけ消える。実行中のものは期限が過ぎても残る (持ち主が居る)。
        let (_other, _) = owner(&requests, "t", "other");
        assert_eq!(len(&requests), 2);
        assert!(matches!(requests.claim("t", "running"), Claim::Waiter(_)));
        assert!(matches!(requests.claim("t", "done"), Claim::Owner { .. }));
    }

    #[test]
    fn a_full_table_evicts_only_settled_entries_and_overflows_when_all_are_running() {
        let requests = SteerRequests::default();
        let mut running = Vec::new();
        for n in 0..REMEMBER_MAX {
            running.push(owner(&requests, "t", &format!("r{n}")).0);
        }
        // 全部が実行中のときは、追い出さずにあふれて入れる。
        let (extra, _) = owner(&requests, "t", "extra");
        assert_eq!(len(&requests), REMEMBER_MAX + 1);
        // 1 つ決着すれば、次に入るときに追い出されるのはその 1 つだけ。
        finish(&running[3]);
        let (_next, _) = owner(&requests, "t", "next");
        assert_eq!(len(&requests), REMEMBER_MAX + 1);
        assert!(matches!(requests.claim("t", "r3"), Claim::Owner { .. }));
        assert!(matches!(requests.claim("t", "r4"), Claim::Waiter(_)));
        drop(extra);
    }
}
