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
//! 渡したが決着していない steer は、一覧 (`GET /admin/chat/queue/{key}` の `steers`) に出し、
//! `DELETE /admin/chat/turns/{turn_id}/steer/{steer_id}` で取り下げられる。決着の扱いは `conclude` の 1 か所で、
//! 1 件につき 1 回だけ行う。キューへ戻すときは、戻してから一覧から外す (画面から文が消える瞬間を作らない)。
//!
//! 応答が失われても文を失わないよう、決着した分は行き先を覚える。取り下げに成功した steer への DELETE は、
//! 何度送っても (並行しても) 同じ本文を返す。DELETE の接続が切れても、CLI が取り下げを確かめた分は積まない
//! (送り直しで受け取れるので、積むと二重になる)。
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
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::watch;

/// 「渡した」の確認を待つ上限。過ぎたら未確認のまま返す。
const ACCEPT_WAIT: Duration = Duration::from_secs(3);
/// 取り下げの結果を待つ上限。過ぎたら `unconfirmed` を返す (取り下げの要求は生きている)。
const WITHDRAW_WAIT: Duration = Duration::from_secs(3);
/// 決着した steer の行き先を覚える件数と、取り下げた本文の合計の上限。超えたら古い順に忘れる。
/// DELETE は turn が Host に残る間 (終了から `turns` の保持時間) だけ受けるので、それより先は要らない。
const PAST_MAX: usize = 1024;
const PAST_TEXT_MAX: usize = 8 * 1024 * 1024;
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
    /// 渡したが決着していない steer。メモリだけに持つ (再起動では turn ごと消える)。
    unsettled: Mutex<Unsettled>,
    /// 「渡した」の確認を待つ上限 (ミリ秒)。試験で短くするため、定数を初期値にして差し替えられる。
    accept_wait_ms: AtomicU64,
    /// 取り下げの結果を待つ上限 (ミリ秒)。
    withdraw_wait_ms: AtomicU64,
}

#[derive(Default)]
struct Unsettled {
    /// 送った順。
    open: Vec<Arc<Outstanding>>,
    /// 決着した分。古い順。
    past: VecDeque<Past>,
    /// `past` が持つ本文の合計 (バイト)。
    past_text: usize,
}

/// 決着した steer の覚え。
struct Past {
    turn_id: String,
    id: String,
    verdict: Verdict,
    /// 取り下げた分だけ持つ (ほかは空)。
    text: String,
}

/// 渡したが決着していない steer 1 件。
struct Outstanding {
    /// 画面に返す id。推測できない値。
    id: String,
    turn_id: String,
    key: String,
    text: String,
    ticket: SteerTicket,
    removal: Mutex<Removal>,
    /// 待っている DELETE への答え。受け手の数が、待っている DELETE の数。
    verdict: watch::Sender<Option<Verdict>>,
}

/// 利用者の取り下げの進み具合。DELETE と決着の task が、ここを錠の中で見て、結果の行き先を 1 つに決める。
#[derive(Clone, Copy)]
enum Removal {
    /// 頼まれていない。
    No,
    /// DELETE が来た。`gave_up` は、結果が分からないまま返した DELETE がある。
    Requested { gave_up: bool },
    /// 決着の扱いを始めた。
    Decided,
}

/// steer の行き先。待っている DELETE への答えにも、決着した後の覚えにも使う。
#[derive(Clone)]
enum Verdict {
    Withdrawn,
    Delivered,
    /// 渡ったかが分からない。
    Unconfirmed,
    /// キューへ戻した。
    Requeued {
        key: String,
        queue_id: i64,
    },
    /// 戻せずに捨てた (会話の削除・保存の失敗)。
    Discarded,
}

impl Outstanding {
    fn decided(&self) -> bool {
        matches!(*self.removal.lock().unwrap(), Removal::Decided)
    }

    /// 取り下げを頼んだと記録して、答えを受ける口を返す。決着の扱いが始まった後は、その答えを受けるだけ。
    fn request_removal(&self) -> watch::Receiver<Option<Verdict>> {
        let mut removal = self.removal.lock().unwrap();
        if matches!(*removal, Removal::No) {
            *removal = Removal::Requested { gave_up: false };
        }
        self.verdict.subscribe()
    }

    /// 待つのをやめる。決着の扱いが先に始まっていれば、口を返す (答えはそこから届く)。
    fn give_up(
        &self,
        verdict: watch::Receiver<Option<Verdict>>,
    ) -> Result<(), watch::Receiver<Option<Verdict>>> {
        let mut removal = self.removal.lock().unwrap();
        if matches!(*removal, Removal::Decided) {
            return Err(verdict);
        }
        *removal = Removal::Requested { gave_up: true };
        // 錠の中で口を捨てる (決着の扱いが、待っている数に数えないように)。
        drop(verdict);
        Ok(())
    }

    /// 決着の扱いを始める。返すのは、それまでの進み具合と、待っている DELETE の数。
    fn decide(&self) -> (Removal, usize) {
        let mut removal = self.removal.lock().unwrap();
        let before = std::mem::replace(&mut *removal, Removal::Decided);
        (before, self.verdict.receiver_count())
    }
}

enum Found {
    Open(Arc<Outstanding>),
    /// 決着した。2 つ目は取り下げた本文 (ほかの行き先では空)。
    Past(Verdict, String),
    Unknown,
}

impl Unsettled {
    fn remember(&mut self, past: Past) {
        self.past_text += past.text.len();
        self.past.push_back(past);
        while self.past.len() > PAST_MAX || self.past_text > PAST_TEXT_MAX {
            let Some(oldest) = self.past.pop_front() else {
                break;
            };
            self.past_text -= oldest.text.len();
        }
    }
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
            unsettled: Mutex::default(),
            accept_wait_ms: AtomicU64::new(ACCEPT_WAIT.as_millis() as u64),
            withdraw_wait_ms: AtomicU64::new(WITHDRAW_WAIT.as_millis() as u64),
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

    fn withdraw_wait(&self) -> Duration {
        Duration::from_millis(self.withdraw_wait_ms.load(Ordering::Relaxed))
    }

    #[cfg(test)]
    pub(super) fn set_withdraw_wait(&self, wait: Duration) {
        self.withdraw_wait_ms
            .store(wait.as_millis() as u64, Ordering::Relaxed);
    }

    /// driver へ送り、一覧に載せる。錠を持ったまま送るので、一覧は送った順になる。
    fn send(
        &self,
        live: &LiveTurn,
        key: &str,
        text: &str,
    ) -> Result<Arc<Outstanding>, SteerFailure> {
        let mut unsettled = self.unsettled.lock().unwrap();
        let ticket = live.steer(text.to_owned())?;
        let entry = Arc::new(Outstanding {
            id: uuid::Uuid::new_v4().simple().to_string(),
            turn_id: live.turn_id.clone(),
            key: key.to_owned(),
            text: text.to_owned(),
            ticket,
            removal: Mutex::new(Removal::No),
            verdict: watch::channel(None).0,
        });
        unsettled.open.push(entry.clone());
        Ok(entry)
    }

    /// 一覧から外して行き先を覚え、待っている DELETE に答える。外した後に呼んでも何もしない。
    /// `told` は待っている DELETE への答え、`kept` は後から来る DELETE への答え。
    fn close(&self, id: &str, told: Verdict, kept: Verdict) {
        let mut unsettled = self.unsettled.lock().unwrap();
        let Some(at) = unsettled.open.iter().position(|entry| entry.id == id) else {
            return;
        };
        let entry = unsettled.open.remove(at);
        let text = match kept {
            Verdict::Withdrawn => entry.text.clone(),
            _ => String::new(),
        };
        unsettled.remember(Past {
            turn_id: entry.turn_id.clone(),
            id: entry.id.clone(),
            verdict: kept,
            text,
        });
        entry.verdict.send_replace(Some(told));
    }

    fn find(&self, turn: &str, id: &str) -> Found {
        let unsettled = self.unsettled.lock().unwrap();
        if let Some(entry) = unsettled
            .open
            .iter()
            .find(|entry| entry.turn_id == turn && entry.id == id)
        {
            return Found::Open(entry.clone());
        }
        unsettled
            .past
            .iter()
            .find(|past| past.turn_id == turn && past.id == id)
            .map_or(Found::Unknown, |past| {
                Found::Past(past.verdict.clone(), past.text.clone())
            })
    }

    /// 会話の未決着の steer。キューの状態の `steers` にそのまま出す。
    pub(super) fn list(&self, key: &str) -> Vec<Value> {
        self.unsettled
            .lock()
            .unwrap()
            .open
            .iter()
            // 渡ったと決まった分は、外れるのを待たずに隠す。渡らなかった分は、キューへ戻すまで残す。
            .filter(|entry| entry.key == key && entry.ticket.progress() != SteerProgress::Delivered)
            .map(|entry| {
                json!({
                    "id": entry.id,
                    "turn_id": entry.turn_id,
                    "text": entry.text,
                    "withdrawable": entry.ticket.withdrawable(),
                })
            })
            .collect()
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
    if live.meta.turn_origin == Some(crate::routes::chat_side::TURN_ORIGIN) {
        return Err(api::coded(
            StatusCode::CONFLICT,
            "not_steerable",
            "A side chat turn cannot be steered.",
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
        match state.queue.steers.send(&live, &key, &text) {
            Ok(entry) => return sent(state, live, entry, ready, epoch, work).await,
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

/// 一覧に載せた 1 件を、決着の扱いが終わったら (途中で落ちても) 外す。
struct Listed {
    state: Arc<AppState>,
    entry: Arc<Outstanding>,
}

impl Drop for Listed {
    fn drop(&mut self) {
        // ふつうは `conclude` が先に外している。
        self.state
            .queue
            .steers
            .close(&self.entry.id, Verdict::Discarded, Verdict::Discarded);
    }
}

async fn sent(
    state: &Arc<AppState>,
    live: Arc<LiveTurn>,
    entry: Arc<Outstanding>,
    ready: Ready,
    epoch: super::runtime::Epoch,
    work: WorkGuard,
) -> Result<Value, Rejection> {
    let listed = Listed {
        state: state.clone(),
        entry: entry.clone(),
    };
    let mut ticket = entry.ticket.clone();
    let steered = |confirmed: bool| json!({"handled": "steered", "confirmed": confirmed, "steer_id": entry.id});
    let confirmed =
        match tokio::time::timeout(state.queue.steers.accept_wait(), ticket.accepted()).await {
            // 上限内に渡せなかったと分かった。ここで行き先を決める (後続の task は作らない)。
            Ok(SteerProgress::Undelivered(why)) => {
                return match conclude(listed, ready, epoch, Err(why)).await {
                    // 返事の前に、別の端末が取り下げた。
                    Conclusion::Dropped => Ok(steered(false)),
                    Conclusion::Queued(reply) => Ok(reply),
                    Conclusion::Gone => Err(api::gone()),
                    Conclusion::Failed(rejection) => Err(rejection),
                };
            }
            Ok(_) => true,
            Err(_) => false,
        };
    let reply = steered(confirmed);
    // 結果を返したあとも、渡った / 渡らなかったの決着を 1 つの task が見届ける。
    tokio::spawn(async move {
        let _work = work;
        settle(&live, listed, ready, epoch, ticket).await;
    });
    Ok(reply)
}

/// 渡らなかった / 渡った 1 件をどうしたか。
enum Conclusion {
    /// 何も積んでいない (渡った、または取り下げた)。
    Dropped,
    /// キューへ戻した。
    Queued(Value),
    Gone,
    Failed(Rejection),
}

/// 決着した 1 件の行き先を決め、待っている DELETE に答えて、一覧から外す。
///
/// - 渡った: 何も積まない。
/// - 取り下げを待つ DELETE があり、渡らなかったと分かった: 理由によらず取り下げた (積まない)。
/// - 待つ DELETE が無いが、取り下がった (`Withdrawn`) と確かめられ、`unconfirmed` も返していない: DELETE の
///   接続が切れた場合で、送り直しに本文を返せるので積まない。
/// - 取り下げを頼まれたが上のどれでもない (`unconfirmed` を返した、接続が切れたまま別の理由で終わった、渡ったかが
///   分からない): 利用者が消そうとした文を勝手に流さず、失いもしないよう、保留で積む。
/// - 取り下げを頼まれていない: キューへ戻す。
async fn conclude(
    listed: Listed,
    ready: Ready,
    epoch: super::runtime::Epoch,
    result: Result<(), SteerFailure>,
) -> Conclusion {
    let (state, entry) = (&listed.state, &listed.entry);
    let steers = &state.queue.steers;
    let (removal, waiting) = entry.decide();
    let why = match result {
        Ok(()) => {
            steers.close(&entry.id, Verdict::Delivered, Verdict::Delivered);
            return Conclusion::Dropped;
        }
        Err(why) => why,
    };
    let requested = match removal {
        Removal::Requested { gave_up } => {
            let withdrawn = match why {
                SteerFailure::Unconfirmed => false,
                SteerFailure::Withdrawn => waiting > 0 || !gave_up,
                _ => waiting > 0,
            };
            if withdrawn {
                steers.close(&entry.id, Verdict::Withdrawn, Verdict::Withdrawn);
                return Conclusion::Dropped;
            }
            true
        }
        Removal::No | Removal::Decided => false,
    };
    let why = if requested {
        SteerFailure::Unconfirmed
    } else {
        why
    };
    tracing::info!(turn = %entry.turn_id, reason = why.as_str(), "steer was not delivered; queueing it");
    let outcome = put_back(state, &entry.key, ready, epoch, why).await;
    let kept = match &outcome {
        Ok(reply) => reply["queue_id"]
            .as_i64()
            .map_or(Verdict::Discarded, |queue_id| Verdict::Requeued {
                key: entry.key.clone(),
                queue_id,
            }),
        Err(_) => Verdict::Discarded,
    };
    // 取り下げを待っていた側には、渡ったかが分からないと答える。後から来る DELETE には行き先を答える。
    let told = if requested {
        Verdict::Unconfirmed
    } else {
        kept.clone()
    };
    steers.close(&entry.id, told, kept);
    match outcome {
        Ok(reply) => Conclusion::Queued(reply),
        Err(PutBackError::Gone) => Conclusion::Gone,
        Err(PutBackError::Failed(rejection)) => Conclusion::Failed(rejection),
    }
}

/// 決着を待つ。渡ったことは driver が `user_steer` として流すので、ここでは何も流さない。
/// 渡らなかったら (turn の終了後でも) `conclude` が 1 回だけ扱う。
async fn settle(
    live: &LiveTurn,
    listed: Listed,
    ready: Ready,
    epoch: super::runtime::Epoch,
    mut ticket: SteerTicket,
) {
    let result = ticket.settled().await;
    let entry = listed.entry.clone();
    if !matches!(
        conclude(listed, ready, epoch, result).await,
        Conclusion::Failed(_)
    ) {
        return;
    }
    // 戻せなかった。本文を失うので、動いている turn には本文の先頭を載せた警告で知らせる。
    // 終わっていればログだけ (本文は入れず、長さと会話だけ)。
    let preview: String = entry.text.chars().take(200).collect();
    let warned = live.inject(TurnEvent::Warning {
        message: format!("A steer could not be delivered or queued. Send it again: {preview}"),
    });
    if !warned {
        tracing::error!(
            conversation = %entry.key,
            chars = entry.text.chars().count(),
            "an undelivered steer could not be queued and was lost"
        );
    }
}

fn already_delivered() -> Rejection {
    api::coded(
        StatusCode::CONFLICT,
        "already_delivered",
        "This steer has already been delivered or settled.",
    )
}

fn unconfirmed() -> Rejection {
    api::coded(
        StatusCode::CONFLICT,
        "unconfirmed",
        "Could not confirm the removal. The steer may still reach the agent.",
    )
}

/// 決着の task からの答えを待つ。
async fn answer(verdict: &mut watch::Receiver<Option<Verdict>>) -> Option<Verdict> {
    let told = verdict.wait_for(Option::is_some).await.ok()?;
    told.clone()
}

/// 行き先が決まった steer への DELETE の答え。`text` は取り下げたときに返す本文。
async fn removal_reply(
    state: &AppState,
    verdict: Verdict,
    text: &str,
) -> Result<Json<Value>, Rejection> {
    match verdict {
        Verdict::Withdrawn => Ok(Json(json!({"withdrawn": true, "text": text}))),
        Verdict::Unconfirmed => Err(unconfirmed()),
        Verdict::Requeued { key, queue_id } => {
            // キューから流れた・消された後は、戻っているとは言わない。
            let waiting = state
                .sessions
                .get_queued_message(&key, queue_id)
                .await
                .map_err(api::storage)?
                .is_some();
            Err(if waiting {
                api::coded(
                    StatusCode::CONFLICT,
                    "requeued",
                    "The message is back in the queue.",
                )
            } else {
                already_delivered()
            })
        }
        Verdict::Delivered | Verdict::Discarded => Err(already_delivered()),
    }
}

/// `DELETE /admin/chat/turns/{turn_id}/steer/{steer_id}`: 決着していない steer を取り下げる。
/// 200 を返したときは、その文はモデルに届かず、キューにも戻らない。同じ DELETE を送り直しても同じ 200 になる。
pub(crate) async fn delete(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path((turn_id, steer_id)): Path<(String, String)>,
    parts: Parts,
) -> Result<Json<Value>, Rejection> {
    api::csrf(&parts)?;
    state
        .turns
        .get(ADMIN_OWNER, &turn_id)
        .ok_or_else(not_found)?;
    let entry = match state.queue.steers.find(&turn_id, &steer_id) {
        Found::Open(entry) => entry,
        Found::Past(verdict, text) => return removal_reply(&state, verdict, &text).await,
        Found::Unknown => {
            return Err(api::coded(
                StatusCode::NOT_FOUND,
                "not_found",
                "No such steer.",
            ));
        }
    };
    if !entry.decided() {
        if entry.ticket.progress() == SteerProgress::Delivered {
            return Err(already_delivered());
        }
        if !entry.ticket.withdrawable() {
            return Err(api::coded(
                StatusCode::CONFLICT,
                "not_withdrawable",
                "This agent cannot take back a steer.",
            ));
        }
    }
    // 答えの口を作ってから頼む (先に決着すると、取り下げの結果を受け取れない)。
    let mut verdict = entry.request_removal();
    entry.ticket.withdraw();
    let wait = state.queue.steers.withdraw_wait();
    let answered = tokio::select! {
        biased;
        told = answer(&mut verdict) => Some(told),
        // CLI が取り下げを受け付けない版なら、上限まで待たない。steer は待ちのまま残る。
        () = entry.ticket.withdraw_refused() => None,
        () = tokio::time::sleep(wait) => None,
    };
    let told = match answered {
        Some(told) => told,
        None => match entry.give_up(verdict) {
            Ok(()) => None,
            // 待つのをやめるのと同時に決着の扱いが始まった。答えはすぐ届く。
            Err(mut verdict) => answer(&mut verdict).await,
        },
    };
    match told {
        Some(verdict) => removal_reply(&state, verdict, &entry.text).await,
        None => Err(unconfirmed()),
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
    fn past_steers_are_bounded_by_count_and_by_withdrawn_text() {
        let mut unsettled = Unsettled::default();
        let past = |id: usize, text: usize| Past {
            turn_id: "t".into(),
            id: id.to_string(),
            verdict: Verdict::Withdrawn,
            text: "x".repeat(text),
        };
        for n in 0..PAST_MAX + 3 {
            unsettled.remember(past(n, 1));
        }
        assert_eq!(unsettled.past.len(), PAST_MAX);
        assert_eq!(unsettled.past_text, PAST_MAX);
        assert_eq!(unsettled.past[0].id, "3");
        // 本文の合計が上限を超えたら、古い順に忘れる。
        let size = 64 * 1024;
        for n in 0..PAST_TEXT_MAX / size + 1 {
            unsettled.remember(past(10_000 + n, size));
        }
        assert!(unsettled.past_text <= PAST_TEXT_MAX);
        assert_eq!(unsettled.past.len(), PAST_TEXT_MAX / size);
        assert_eq!(unsettled.past[0].id, "10001");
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
