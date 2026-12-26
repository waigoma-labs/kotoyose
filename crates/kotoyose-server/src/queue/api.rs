//! `/admin/chat/queue/{key}` の API。管理者だけが使え、状態を変える呼び出しは CSRF を確かめる。
use super::{Flush, LIMITS, MAX_BYTES, MAX_ITEMS, Mode, Outcome, files, flush, merge};
use crate::{
    ADMIN_OWNER,
    auth::RequireAdmin,
    error::AppError,
    routes::chat_files::{Attached, FileProblem},
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
    http::{StatusCode, request::Parts},
    response::{IntoResponse, Response},
};
use kotoyose_protocol::MessageContent;
use kotoyose_storage::{EnqueueOutcome, QueueLimits, QueueSnapshot, QueuedMessage, UpdateOutcome};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{future::Future, sync::Arc};

/// 失敗の応答。`Response` は大きいので箱に入れて運ぶ。
#[derive(Debug)]
pub(crate) struct Rejection(Box<Response>);

impl IntoResponse for Rejection {
    fn into_response(self) -> Response {
        *self.0
    }
}

impl From<Response> for Rejection {
    fn from(response: Response) -> Self {
        Self(Box::new(response))
    }
}

/// 機械が読める `error.code` つきの応答。画面が理由ごとに出し分ける。
pub(crate) fn coded(status: StatusCode, code: &str, message: &str) -> Rejection {
    (
        status,
        Json(json!({"error": {"code": code, "message": message}})),
    )
        .into_response()
        .into()
}

pub(super) fn invalid(message: &'static str) -> Rejection {
    AppError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
        .into_response()
        .into()
}

fn check_key(key: &str) -> Result<(), Rejection> {
    if key.trim().is_empty() {
        return Err(invalid("conversation key must not be empty"));
    }
    Ok(())
}

pub(crate) fn csrf(parts: &Parts) -> Result<(), Rejection> {
    crate::routes::chat::require_admin_csrf(parts).map_err(|error| error.into_response().into())
}

pub(super) fn storage(error: kotoyose_storage::StorageError) -> Rejection {
    AppError::from(error).into_response().into()
}

/// 一覧に出す 1 件。画像のデータ URL と添付テキストの本体は返さない (数だけ)。毎回の取得を軽くするため。
/// `text` は利用者が打った本文だけ。
pub(super) fn item_view(item: &QueuedMessage) -> Value {
    let described = merge::parse_content(&item.content)
        .map(|content| merge::describe(&content))
        .unwrap_or(merge::Described {
            text: String::new(),
            attachments: 0,
            images: 0,
        });
    json!({
        "id": item.id,
        "text": described.text,
        "attachments": described.attachments,
        "images": described.images,
        "size_bytes": item.size_bytes,
        "settings": item.settings,
        "created_at": item.created_at,
        "edited_at": item.edited_at,
    })
}

fn queue_view(state: &AppState, key: &str, snapshot: &QueueSnapshot, steers: Vec<Value>) -> Value {
    json!({
        "steers": steers,
        "items": snapshot.items.iter().map(item_view).collect::<Vec<_>>(),
        "held": snapshot.hold.as_ref().map(|hold| json!({
            "reason": hold.reason,
            "held_at": hold.held_at,
        })),
        "total_bytes": snapshot.items.iter().map(|item| item.size_bytes).sum::<i64>(),
        "limit": state.delegation.limit_view(key),
        "limits": {"max_items": MAX_ITEMS, "max_bytes": MAX_BYTES},
        "idle": !state.turns.is_reserved(ADMIN_OWNER, key),
    })
}

pub(crate) async fn current(state: &AppState, key: &str) -> Result<Value, Rejection> {
    // 途中指示を先に読む。戻す側は「キューに積んでから一覧から外す」ので、この順なら、どちらにも無い瞬間が無い。
    let steers = state.queue.steers.list(key);
    let snapshot = state.sessions.queue_snapshot(key).await.map_err(storage)?;
    Ok(queue_view(state, key, &snapshot, steers))
}

pub(super) fn internal() -> Rejection {
    AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
        .into_response()
        .into()
}

/// 一覧と保留の状態。
pub(crate) async fn list(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
) -> Result<Json<Value>, Rejection> {
    check_key(&key)?;
    Ok(Json(current(&state, &key).await?))
}

#[derive(Deserialize)]
pub(crate) struct PostBody {
    /// 文字列か content parts (`composeOutgoingContent` の結果)。
    pub(super) content: Value,
    /// 積んだ時点の `TurnSettings`。モデルと一緒に決まるもの (model・effort・接続・cwd の有無・同意) が残り、
    /// 承認 preset・toolset・place・project と cwd の値は、送る時点の会話の保存値が使われる。
    pub(super) settings: Value,
    /// 添付するファイルの id (`/admin/files`)。本文に足すブロックは Host が作る。
    #[serde(default)]
    pub(super) files: Vec<String>,
}

/// 追加。会話が空いているときは積まず 409 `idle` を返す (画面はそのまま通常の送信をする)。
/// 会話が削除されていたときは 404 `conversation_gone` (通常の送信には回さない)。
pub(crate) async fn post(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    parts: Parts,
    Json(body): Json<PostBody>,
) -> Result<Response, Rejection> {
    csrf(&parts)?;
    add(&state, &key, body, std::future::ready(())).await
}

/// `post` の本体。`after_check` は「実行中」の確認の後、挿入の前に待つ。確認と挿入の間に turn が終わる競合を
/// 試験で再現するための継ぎ目で、本番は何もしない。
pub(super) async fn add(
    state: &Arc<AppState>,
    key: &str,
    body: PostBody,
    after_check: impl Future<Output = ()>,
) -> Result<Response, Rejection> {
    check_key(key)?;
    if state
        .sessions
        .side_parent(key)
        .await
        .map_err(storage)?
        .is_some()
    {
        return Err(coded(
            StatusCode::CONFLICT,
            "side_chat",
            "Messages cannot be queued in a side chat.",
        ));
    }
    let ready = if body.files.is_empty() {
        prepare(&body)?
    } else {
        files::attach(state, key, &body).await?
    };
    let (item, flushed) = add_item(state, key, ready, after_check).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "item": item_view(&item),
            "flushed": flushed,
            "queue": current(state, key).await?,
        })),
    )
        .into_response())
}

/// 検証を済ませた、積む中身と設定。
pub(super) struct Ready {
    stored: Value,
    settings: Value,
    /// 積めたら会話に結び付ける添付。
    files: Vec<Attached>,
}

/// 本文と設定を検証して、保存する形にする。
pub(super) fn prepare(body: &PostBody) -> Result<Ready, Rejection> {
    let content = merge::parse_content(&body.content).map_err(invalid)?;
    let settings = merge::normalize_settings(&body.settings).map_err(invalid)?;
    ready(&content, settings, Vec::new())
}

/// 中身があることを確かめて、保存する形にする。
pub(super) fn ready(
    content: &MessageContent,
    settings: Value,
    files: Vec<Attached>,
) -> Result<Ready, Rejection> {
    if !merge::has_substance(content) {
        return Err(invalid(
            "a queued message needs text, an attachment or an image",
        ));
    }
    let stored = serde_json::to_value(content).map_err(|_| invalid("content is not valid"))?;
    Ok(Ready {
        stored,
        settings,
        files,
    })
}

/// 会話が実行中のときだけ積む (空いていれば 409 `idle`)。積んだ 1 件と、その場で流したかを返す。
pub(super) async fn add_item(
    state: &Arc<AppState>,
    key: &str,
    ready: Ready,
    after_check: impl Future<Output = ()>,
) -> Result<(QueuedMessage, bool), Rejection> {
    // 実行中かの確認の前に印を取る。確認から挿入までの間に終わった turn の結末を、挿入の後で拾うため。
    let epoch = state.queue.epoch();
    if !state.turns.is_reserved(ADMIN_OWNER, key) {
        return Err(idle());
    }
    after_check.await;
    // 挿入から再確認までは、接続が切れても最後まで進める (挿入だけ済んで流れないのを避ける)。
    let (inner_state, inner_key) = (state.clone(), key.to_owned());
    tokio::spawn(async move { insert_and_recheck(&inner_state, &inner_key, &ready, epoch).await })
        .await
        .map_err(|_| internal())?
}

/// 途中指示を戻すときの上限。件数と合計の大きさは超えてよい (本文は 64 KiB 以下で画像も無く、失うよりまし)。
const UNBOUNDED: QueueLimits = QueueLimits {
    max_items: usize::MAX,
    max_bytes: i64::MAX,
    max_images: usize::MAX,
};

/// 会話が空いていても積む。空いていれば、その場で流す (途中指示が渡らず、turn も終わっていたとき)。
/// `epoch` は途中指示を送る前に取った印。送った後に終わった turn が保留で終わっていれば、積んだ分も保留にする。
/// 会話が削除されていて積めなかったときは `None`。
pub(super) async fn requeue(
    state: &Arc<AppState>,
    key: &str,
    ready: Ready,
    epoch: super::runtime::Epoch,
) -> Result<Option<(QueuedMessage, bool)>, Rejection> {
    let outcome = state
        .sessions
        .enqueue_message(key, &ready.stored, &ready.settings, UNBOUNDED)
        .await
        .map_err(storage)?;
    let Some(item) = added(outcome)? else {
        return Ok(None);
    };
    Ok(Some((item, recheck_after_insert(state, key, epoch).await)))
}

/// 積むのと同時に保留にする。渡ったかが分からない途中指示を、自動では流さず利用者に任せるため。
/// 会話が削除されていて積めなかったときは `None`。
pub(super) async fn requeue_held(
    state: &Arc<AppState>,
    key: &str,
    ready: Ready,
    reason: &str,
) -> Result<Option<QueuedMessage>, Rejection> {
    added(
        state
            .sessions
            .enqueue_message_held(key, &ready.stored, &ready.settings, UNBOUNDED, reason)
            .await
            .map_err(storage)?,
    )
}

fn added(outcome: EnqueueOutcome) -> Result<Option<QueuedMessage>, Rejection> {
    match outcome {
        EnqueueOutcome::Added(item) => Ok(Some(item)),
        EnqueueOutcome::ConversationGone => Ok(None),
        // 上限なしで積むので来ない。
        _ => Err(internal()),
    }
}

/// 会話が (削除されて) もう無いときの 404。固定の文で、会話の中身は返さない。
/// 画面はこれを通常の送信へ回さない (回すと、消した会話が復活する)。
pub(super) fn gone() -> Rejection {
    coded(
        StatusCode::NOT_FOUND,
        "conversation_gone",
        "This conversation no longer exists.",
    )
}

/// 会話が空いているときの 409。画面はそのまま通常の送信をする。
pub(super) fn idle() -> Rejection {
    coded(
        StatusCode::CONFLICT,
        "idle",
        "No turn is running in this conversation. Send the message normally.",
    )
}

async fn insert_and_recheck(
    state: &Arc<AppState>,
    key: &str,
    ready: &Ready,
    epoch: super::runtime::Epoch,
) -> Result<(QueuedMessage, bool), Rejection> {
    // 項目と添付の結び付きは 1 回の操作で書く (失敗を返したのに項目が残らないように)。
    let files: Vec<String> = ready
        .files
        .iter()
        .map(|file| file.record.id.clone())
        .collect();
    let item = match state
        .sessions
        .enqueue_message_with_files(key, &ready.stored, &ready.settings, LIMITS, &files)
        .await
        .map_err(storage)?
    {
        EnqueueOutcome::Added(item) => item,
        EnqueueOutcome::ConversationGone => return Err(gone()),
        // 確かめてから積むまでの間に、掃除か取り消しで消えた。
        EnqueueOutcome::FileGone => {
            return Err(AppError::from(FileProblem::Gone).into_response().into());
        }
        EnqueueOutcome::TooMany => {
            return Err(coded(
                StatusCode::CONFLICT,
                "queue_full",
                "At most 20 messages can be queued in a conversation.",
            ));
        }
        EnqueueOutcome::TooLarge => {
            return Err(coded(
                StatusCode::PAYLOAD_TOO_LARGE,
                "queue_too_large",
                "The queued messages would exceed 8 MiB in total.",
            ));
        }
        EnqueueOutcome::TooManyImages => {
            return Err(coded(
                StatusCode::UNPROCESSABLE_ENTITY,
                "too_many_images",
                "The queued messages would contain more than 20 images.",
            ));
        }
    };
    Ok((item, recheck_after_insert(state, key, epoch).await))
}

/// 挿入の後に、この文を誰が流すかを決め直す。順番が大事:
/// 1. 確認と挿入の間に終わった `settle` が保留を決めていたら、ここでも保留にする (その `settle` はこの文を見ていない)。
/// 2. まだ決着待ちの `settle` があれば、その最後の見直しに任せる。
/// 3. 正常に終わっていた、または会話が空いていれば、ここで流す。
/// 4. 予約を別の持ち主が持っているときは、その解放で流し直す印を立てる。
async fn recheck_after_insert(
    state: &Arc<AppState>,
    key: &str,
    epoch: super::runtime::Epoch,
) -> bool {
    let settled = state.queue.settled_since(key, epoch);
    if let Some(held @ Outcome::Held(_)) = &settled {
        super::apply(state, key, held, 0).await;
        return false;
    }
    if state.queue.is_settling(key) {
        return false;
    }
    if matches!(settled, Some(Outcome::Completed)) || !state.turns.is_reserved(ADMIN_OWNER, key) {
        return flush(state, key, Mode::Auto { settling: 0 }).done().await == Flush::Started;
    }
    super::recheck(state, key);
    false
}

#[derive(Deserialize)]
pub(crate) struct PatchBody {
    /// 利用者が打った本文の差し替え。添付テキストと画像は残る。
    text: Option<String>,
    /// 設定の差し替え (`TurnSettings`)。積むときと同じ形に揃えて保存する。
    settings: Option<Value>,
}

/// 1 件の編集。
pub(crate) async fn patch_item(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path((key, id)): Path<(String, i64)>,
    parts: Parts,
    Json(body): Json<PatchBody>,
) -> Result<Json<Value>, Rejection> {
    csrf(&parts)?;
    check_key(&key)?;
    let mut settings = body
        .settings
        .as_ref()
        .map(merge::normalize_settings)
        .transpose()
        .map_err(invalid)?;
    let not_found = || {
        coded(
            StatusCode::NOT_FOUND,
            "not_found",
            "No such queued message.",
        )
    };
    let existing = state
        .sessions
        .get_queued_message(&key, id)
        .await
        .map_err(storage)?
        .ok_or_else(not_found)?;
    if let Some(settings) = &mut settings {
        let ids = files::ids(&existing.settings);
        if !ids.is_empty() {
            files::check(&state, &key, settings, &ids).await?;
            files::keep(settings, &ids);
        }
    }
    let content = merge::parse_content(&existing.content).map_err(invalid)?;
    let content = match &body.text {
        Some(text) => merge::with_text(&content, text),
        None => content,
    };
    if !merge::has_substance(&content) {
        return Err(invalid(
            "a queued message needs text, an attachment or an image",
        ));
    }
    let stored = serde_json::to_value(&content).map_err(|_| invalid("content is not valid"))?;
    match state
        .sessions
        .update_queued_message(&key, id, &stored, settings.as_ref(), MAX_BYTES)
        .await
        .map_err(storage)?
    {
        UpdateOutcome::Updated(item) => Ok(Json(json!({
            "item": item_view(&item),
            "queue": current(&state, &key).await?,
        }))),
        UpdateOutcome::NotFound => Err(not_found()),
        UpdateOutcome::TooLarge => Err(coded(
            StatusCode::PAYLOAD_TOO_LARGE,
            "queue_too_large",
            "The queued messages would exceed 8 MiB in total.",
        )),
    }
}

/// 1 件の削除。
pub(crate) async fn delete_item(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path((key, id)): Path<(String, i64)>,
    parts: Parts,
) -> Result<Json<Value>, Rejection> {
    csrf(&parts)?;
    check_key(&key)?;
    if !state
        .sessions
        .delete_queued_message(&key, id)
        .await
        .map_err(storage)?
    {
        return Err(coded(
            StatusCode::NOT_FOUND,
            "not_found",
            "No such queued message.",
        ));
    }
    Ok(Json(json!({"queue": current(&state, &key).await?})))
}

/// 全件の削除 (保留も解く)。
pub(crate) async fn delete_all(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    parts: Parts,
) -> Result<Json<Value>, Rejection> {
    csrf(&parts)?;
    check_key(&key)?;
    let deleted = state
        .sessions
        .clear_queued_messages(&key)
        .await
        .map_err(storage)?;
    Ok(Json(json!({
        "deleted": deleted,
        "queue": current(&state, &key).await?,
    })))
}

/// 保留を解いて、溜まった分を今すぐまとめて送る。実行中なら 409 `turn_in_progress`。
pub(crate) async fn send_now(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
    parts: Parts,
) -> Result<Json<Value>, Rejection> {
    csrf(&parts)?;
    check_key(&key)?;
    match flush(&state, &key, Mode::Manual).done().await {
        Flush::Started => Ok(Json(json!({
            "started": true,
            "queue": current(&state, &key).await?,
        }))),
        Flush::Busy => Err(coded(
            StatusCode::CONFLICT,
            "turn_in_progress",
            "A turn is already running in this conversation.",
        )),
        Flush::Empty | Flush::Held => Err(coded(
            StatusCode::CONFLICT,
            "empty",
            "There are no queued messages to send.",
        )),
        Flush::Draining => Err(coded(
            StatusCode::SERVICE_UNAVAILABLE,
            "draining",
            "The Host is restarting.",
        )),
        Flush::Failed(what) => Err(coded(
            StatusCode::CONFLICT,
            "start_failed",
            &format!("The queued messages could not be sent ({what})."),
        )),
    }
}
