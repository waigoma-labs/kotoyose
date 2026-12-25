//! 実行中に積んだ追加メッセージ (`session_queued_messages`) と、自動で流さない保留 (`session_queue_state`)。
//!
//! 保存層は中身を解釈しない。`content` (`MessageContent` の JSON) と `settings` (積んだ時点の `TurnSettings`) は
//! そのまま持つ。件数と合計サイズの上限、取り出しと削除、保留の判定は、競合しても二重に送らず・取りこぼさないよう
//! 会話ごとの advisory lock (PG) かメモリのロックの中で行う。

use super::{Memory, SessionRepository};
use crate::error::{Result, StorageError};
use crate::nul::{reject_nul, scrub_nul_json};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::types::Json;

/// 保留の理由コードの最大長。
const REASON_MAX_CHARS: usize = 40;

/// 積まれた 1 件。
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct QueuedMessage {
    pub id: i64,
    pub conversation_key: String,
    pub content: Value,
    pub settings: Value,
    /// `content` を JSON にした長さ (バイト)。合計の上限の計算に使う。
    pub size_bytes: i64,
    pub created_at: DateTime<Utc>,
    pub edited_at: Option<DateTime<Utc>>,
}

/// キューを自動で流さない理由。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct QueueHold {
    pub reason: String,
    pub held_at: DateTime<Utc>,
}

/// 会話のキューの全体 (id の昇順) と保留の状態。
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct QueueSnapshot {
    pub items: Vec<QueuedMessage>,
    pub hold: Option<QueueHold>,
}

/// 1 会話あたりの上限。
#[derive(Clone, Copy, Debug)]
pub struct QueueLimits {
    pub max_items: usize,
    /// 全件の `size_bytes` (本文と設定) の合計の上限。
    pub max_bytes: i64,
    /// 全件の画像 (`image_url` の part) の枚数の上限。
    pub max_images: usize,
}

#[derive(Debug, PartialEq)]
pub enum EnqueueOutcome {
    Added(QueuedMessage),
    TooMany,
    TooLarge,
    TooManyImages,
    /// 会話が (未削除の interaction が 1 件も) 無いので積まなかった。会話の削除と重なった追加が、
    /// 孤児の行や復活した会話を残さないための確認。
    ConversationGone,
    /// 結び付けるファイルの行がもう無いので積まなかった。
    FileGone,
}

#[derive(Debug, PartialEq)]
pub enum UpdateOutcome {
    Updated(QueuedMessage),
    NotFound,
    TooLarge,
}

/// `take_queued_messages` の結果。
#[derive(Debug, PartialEq)]
pub enum TakeOutcome {
    /// 取り出して削除した。保留の印も消えている。
    Taken(Vec<QueuedMessage>),
    /// 保留中なので、何も取り出していない。
    Held,
    Empty,
}

/// 保留の理由は小文字・数字・`_` だけ (画面の文言の鍵になる)。
fn check_reason(reason: &str) -> Result<()> {
    let ok = !reason.is_empty()
        && reason.chars().count() <= REASON_MAX_CHARS
        && reason
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if ok {
        Ok(())
    } else {
        Err(StorageError::Invalid("queue hold must be a reason code"))
    }
}

fn size_of(value: &Value) -> Result<i64> {
    Ok(i64::try_from(serde_json::to_string(value)?.len()).unwrap_or(i64::MAX))
}

/// 本文と設定を合わせた大きさ。合計の上限はこれで数える。
fn size_of_item(content: &Value, settings: &Value) -> Result<i64> {
    Ok(size_of(content)?.saturating_add(size_of(settings)?))
}

/// content parts の中の画像 (`image_url`) の枚数。
fn image_count(content: &Value) -> usize {
    content.as_array().map_or(0, |parts| {
        parts
            .iter()
            .filter(|part| part["type"] == "image_url")
            .count()
    })
}

#[derive(sqlx::FromRow)]
struct QueuedRow {
    id: i64,
    conversation_key: String,
    content: Json<Value>,
    settings: Json<Value>,
    size_bytes: i64,
    created_at: DateTime<Utc>,
    edited_at: Option<DateTime<Utc>>,
}

impl From<QueuedRow> for QueuedMessage {
    fn from(row: QueuedRow) -> Self {
        Self {
            id: row.id,
            conversation_key: row.conversation_key,
            content: row.content.0,
            settings: row.settings.0,
            size_bytes: row.size_bytes,
            created_at: row.created_at,
            edited_at: row.edited_at,
        }
    }
}

const COLUMNS: &str = "id,conversation_key,content,settings,size_bytes,created_at,edited_at";

/// 会話ごとの変更を直列にする。トランザクションの終わりで外れる。会話の削除も同じ錠を取る。
pub(super) async fn lock_queue(tx: &mut sqlx::PgConnection, key: &str) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('kotoyose-queue:' || $1, 0))")
        .bind(key)
        .execute(tx)
        .await?;
    Ok(())
}

/// 1 会話ぶんのメモリ上のキュー。
#[derive(Default)]
pub(super) struct MemoryQueue {
    items: Vec<QueuedMessage>,
    hold: Option<QueueHold>,
}

impl MemoryQueue {
    /// 未送信の項目があるか。
    pub(super) fn has_items(&self) -> bool {
        !self.items.is_empty()
    }
}

impl Memory {
    fn queue_mut(&mut self, key: &str) -> &mut MemoryQueue {
        self.queue.entry(key.to_owned()).or_default()
    }

    /// 空になった会話の行を残さない。
    fn prune_queue(&mut self, key: &str) {
        if self
            .queue
            .get(key)
            .is_some_and(|queue| queue.items.is_empty())
        {
            self.queue.remove(key);
        }
    }
}

impl SessionRepository {
    /// 会話のキュー (id の昇順) と保留の状態。
    pub async fn queue_snapshot(&self, key: &str) -> Result<QueueSnapshot> {
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            // 保留を先に読む。逆だと、間で消されたときに「文はあるのに保留は無い」と見える。
            let hold: Option<(String, DateTime<Utc>)> = sqlx::query_as(
                "SELECT held_reason,held_at FROM kotoyose.session_queue_state
                 WHERE conversation_key=$1",
            )
            .bind(key)
            .fetch_optional(&mut *tx)
            .await?;
            let items: Vec<QueuedRow> = sqlx::query_as(&format!(
                "SELECT {COLUMNS} FROM kotoyose.session_queued_messages
                 WHERE conversation_key=$1 ORDER BY id"
            ))
            .bind(key)
            .fetch_all(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(QueueSnapshot {
                items: items.into_iter().map(Into::into).collect(),
                hold: hold.map(|(reason, held_at)| QueueHold { reason, held_at }),
            });
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory
            .queue
            .get(key)
            .map(|queue| QueueSnapshot {
                items: queue.items.clone(),
                hold: queue.hold.clone(),
            })
            .unwrap_or_default())
    }

    /// 溜まっている件数 (本文は読まない)。`flush` が空の会話で予約もトランザクションも張らないための確認。
    pub async fn queued_count(&self, key: &str) -> Result<usize> {
        if let Some(pool) = self.pool.postgres() {
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM kotoyose.session_queued_messages WHERE conversation_key=$1",
            )
            .bind(key)
            .fetch_one(pool)
            .await?;
            return Ok(usize::try_from(count).unwrap_or(usize::MAX));
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory.queue.get(key).map_or(0, |queue| queue.items.len()))
    }

    /// 1 件。
    pub async fn get_queued_message(&self, key: &str, id: i64) -> Result<Option<QueuedMessage>> {
        if let Some(pool) = self.pool.postgres() {
            let row: Option<QueuedRow> = sqlx::query_as(&format!(
                "SELECT {COLUMNS} FROM kotoyose.session_queued_messages
                 WHERE conversation_key=$1 AND id=$2"
            ))
            .bind(key)
            .bind(id)
            .fetch_optional(pool)
            .await?;
            return Ok(row.map(Into::into));
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory
            .queue
            .get(key)
            .and_then(|queue| queue.items.iter().find(|item| item.id == id))
            .cloned())
    }

    /// 末尾に積む。件数・合計サイズの上限を超えるときと、会話が無い (削除された) ときは積まない。
    /// 会話の確認は積むのと同じ錠の中で行うので、会話の削除と重なっても行が残らない。
    pub async fn enqueue_message(
        &self,
        key: &str,
        content: &Value,
        settings: &Value,
        limits: QueueLimits,
    ) -> Result<EnqueueOutcome> {
        self.enqueue_inner(key, content, settings, limits, None, &[])
            .await
    }

    /// 積むのと同じ 1 回の操作で、`files` (重複なし) を会話に結び付ける。片方だけが残ることは無い。
    pub async fn enqueue_message_with_files(
        &self,
        key: &str,
        content: &Value,
        settings: &Value,
        limits: QueueLimits,
        files: &[String],
    ) -> Result<EnqueueOutcome> {
        self.enqueue_inner(key, content, settings, limits, None, files)
            .await
    }

    /// 積むのと同じ 1 回の操作で保留にする (すでに保留なら理由を変えない)。積んだ直後に別の送信が
    /// 取り出す隙を作らないため。結果が確かめられない途中指示を戻すときに使う。
    pub async fn enqueue_message_held(
        &self,
        key: &str,
        content: &Value,
        settings: &Value,
        limits: QueueLimits,
        reason: &str,
    ) -> Result<EnqueueOutcome> {
        check_reason(reason)?;
        self.enqueue_inner(key, content, settings, limits, Some(reason), &[])
            .await
    }

    async fn enqueue_inner(
        &self,
        key: &str,
        content: &Value,
        settings: &Value,
        limits: QueueLimits,
        hold: Option<&str>,
        files: &[String],
    ) -> Result<EnqueueOutcome> {
        reject_nul(key)?;
        let (content, settings) = (scrub_nul_json(content), scrub_nul_json(settings));
        let (content, settings) = (&*content, &*settings);
        let size = size_of_item(content, settings)?;
        let images = image_count(content);
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            lock_queue(&mut tx, key).await?;
            // 会話の削除は同じ錠の中で interactions とキューを消す。錠を取った後に確かめるので、削除の後に行は残らない。
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM kotoyose.interactions
                                WHERE conversation_key=$1 AND deleted_at IS NULL)",
            )
            .bind(key)
            .fetch_one(&mut *tx)
            .await?;
            if !exists {
                return Ok(EnqueueOutcome::ConversationGone);
            }
            let (count, total, queued_images): (i64, i64, i64) = sqlx::query_as(
                "SELECT COUNT(*), COALESCE(SUM(size_bytes), 0)::bigint,
                        COALESCE(SUM((SELECT COUNT(*) FROM jsonb_array_elements(
                            CASE WHEN jsonb_typeof(content) = 'array' THEN content ELSE '[]'::jsonb END) part
                            WHERE part->>'type' = 'image_url')), 0)::bigint
                 FROM kotoyose.session_queued_messages WHERE conversation_key=$1",
            )
            .bind(key)
            .fetch_one(&mut *tx)
            .await?;
            if usize::try_from(count).unwrap_or(usize::MAX) >= limits.max_items {
                return Ok(EnqueueOutcome::TooMany);
            }
            if total.saturating_add(size) > limits.max_bytes {
                return Ok(EnqueueOutcome::TooLarge);
            }
            if usize::try_from(queued_images)
                .unwrap_or(usize::MAX)
                .saturating_add(images)
                > limits.max_images
            {
                return Ok(EnqueueOutcome::TooManyImages);
            }
            let row: QueuedRow = sqlx::query_as(&format!(
                "INSERT INTO kotoyose.session_queued_messages
                     (conversation_key,content,settings,size_bytes)
                 VALUES ($1,$2,$3,$4) RETURNING {COLUMNS}"
            ))
            .bind(key)
            .bind(Json(content))
            .bind(Json(settings))
            .bind(size)
            .fetch_one(&mut *tx)
            .await?;
            if let Some(reason) = hold {
                sqlx::query(
                    "INSERT INTO kotoyose.session_queue_state(conversation_key,held_reason)
                     VALUES ($1,$2) ON CONFLICT (conversation_key) DO NOTHING",
                )
                .bind(key)
                .bind(reason)
                .execute(&mut *tx)
                .await?;
            }
            // 錠の順はキュー、ファイル (会話の削除と同じ)。
            if !files.is_empty()
                && !super::files::link_files_in(&mut tx, key, files, Utc::now()).await?
            {
                return Ok(EnqueueOutcome::FileGone);
            }
            tx.commit().await?;
            return Ok(EnqueueOutcome::Added(row.into()));
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        if !memory.has_live_interaction(key) {
            return Ok(EnqueueOutcome::ConversationGone);
        }
        let (count, total, queued_images) = memory.queue.get(key).map_or((0, 0, 0), |queue| {
            (
                queue.items.len(),
                queue.items.iter().map(|item| item.size_bytes).sum::<i64>(),
                queue
                    .items
                    .iter()
                    .map(|item| image_count(&item.content))
                    .sum::<usize>(),
            )
        });
        if count >= limits.max_items {
            return Ok(EnqueueOutcome::TooMany);
        }
        if total.saturating_add(size) > limits.max_bytes {
            return Ok(EnqueueOutcome::TooLarge);
        }
        if queued_images.saturating_add(images) > limits.max_images {
            return Ok(EnqueueOutcome::TooManyImages);
        }
        if !memory.link_files(key, files, Utc::now()) {
            return Ok(EnqueueOutcome::FileGone);
        }
        memory.next_queue_id += 1;
        let item = QueuedMessage {
            id: memory.next_queue_id,
            conversation_key: key.to_owned(),
            content: content.clone(),
            settings: settings.clone(),
            size_bytes: size,
            created_at: Utc::now(),
            edited_at: None,
        };
        let queue = memory.queue_mut(key);
        queue.items.push(item.clone());
        if let Some(reason) = hold
            && queue.hold.is_none()
        {
            queue.hold = Some(QueueHold {
                reason: reason.to_owned(),
                held_at: Utc::now(),
            });
        }
        Ok(EnqueueOutcome::Added(item))
    }

    /// 本文を差し替える。`settings` が Some なら設定も差し替える。合計が `max_bytes` を超えるなら変えない。
    pub async fn update_queued_message(
        &self,
        key: &str,
        id: i64,
        content: &Value,
        settings: Option<&Value>,
        max_bytes: i64,
    ) -> Result<UpdateOutcome> {
        reject_nul(key)?;
        let content = scrub_nul_json(content);
        let content = &*content;
        let settings = settings.map(scrub_nul_json);
        let settings = settings.as_deref();
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            lock_queue(&mut tx, key).await?;
            let current: Option<Json<Value>> = sqlx::query_scalar(
                "SELECT settings FROM kotoyose.session_queued_messages
                 WHERE conversation_key=$1 AND id=$2",
            )
            .bind(key)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(current) = current else {
                return Ok(UpdateOutcome::NotFound);
            };
            let size = size_of_item(content, settings.unwrap_or(&current.0))?;
            let others: i64 = sqlx::query_scalar(
                "SELECT COALESCE(SUM(size_bytes), 0)::bigint
                 FROM kotoyose.session_queued_messages WHERE conversation_key=$1 AND id<>$2",
            )
            .bind(key)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
            if others.saturating_add(size) > max_bytes {
                return Ok(UpdateOutcome::TooLarge);
            }
            let row: QueuedRow = sqlx::query_as(&format!(
                "UPDATE kotoyose.session_queued_messages
                 SET content=$3, size_bytes=$4, settings=COALESCE($5, settings), edited_at=now()
                 WHERE conversation_key=$1 AND id=$2 RETURNING {COLUMNS}"
            ))
            .bind(key)
            .bind(id)
            .bind(Json(content))
            .bind(size)
            .bind(settings.map(Json))
            .fetch_one(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(UpdateOutcome::Updated(row.into()));
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let Some(queue) = memory.queue.get_mut(key) else {
            return Ok(UpdateOutcome::NotFound);
        };
        let Some(existing) = queue.items.iter().find(|item| item.id == id) else {
            return Ok(UpdateOutcome::NotFound);
        };
        let size = size_of_item(content, settings.unwrap_or(&existing.settings))?;
        let others: i64 = queue
            .items
            .iter()
            .filter(|item| item.id != id)
            .map(|item| item.size_bytes)
            .sum();
        if others.saturating_add(size) > max_bytes {
            return Ok(UpdateOutcome::TooLarge);
        }
        let item = queue
            .items
            .iter_mut()
            .find(|item| item.id == id)
            .expect("checked above");
        item.content = content.clone();
        item.size_bytes = size;
        if let Some(settings) = settings {
            item.settings = settings.clone();
        }
        item.edited_at = Some(Utc::now());
        Ok(UpdateOutcome::Updated(item.clone()))
    }

    /// 1 件を消す。最後の 1 件なら保留の印も消す。消したら true。
    pub async fn delete_queued_message(&self, key: &str, id: i64) -> Result<bool> {
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            lock_queue(&mut tx, key).await?;
            let deleted = sqlx::query(
                "DELETE FROM kotoyose.session_queued_messages WHERE conversation_key=$1 AND id=$2",
            )
            .bind(key)
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
                > 0;
            sqlx::query(
                "DELETE FROM kotoyose.session_queue_state WHERE conversation_key=$1
                 AND NOT EXISTS (SELECT 1 FROM kotoyose.session_queued_messages
                                 WHERE conversation_key=$1)",
            )
            .bind(key)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(deleted);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let Some(queue) = memory.queue.get_mut(key) else {
            return Ok(false);
        };
        let before = queue.items.len();
        queue.items.retain(|item| item.id != id);
        let deleted = queue.items.len() != before;
        memory.prune_queue(key);
        Ok(deleted)
    }

    /// 全件と保留の印を消す。消した件数を返す。
    pub async fn clear_queued_messages(&self, key: &str) -> Result<u64> {
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            lock_queue(&mut tx, key).await?;
            let deleted = sqlx::query(
                "DELETE FROM kotoyose.session_queued_messages WHERE conversation_key=$1",
            )
            .bind(key)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            sqlx::query("DELETE FROM kotoyose.session_queue_state WHERE conversation_key=$1")
                .bind(key)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(deleted);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory
            .queue
            .remove(key)
            .map_or(0, |queue| queue.items.len() as u64))
    }

    /// 全件を取り出して消す (1 トランザクション。二重に送らない)。保留の印も消す。
    /// `respect_hold` で保留中なら何もしない。
    pub async fn take_queued_messages(&self, key: &str, respect_hold: bool) -> Result<TakeOutcome> {
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            lock_queue(&mut tx, key).await?;
            if respect_hold {
                let held: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM kotoyose.session_queue_state
                                    WHERE conversation_key=$1)",
                )
                .bind(key)
                .fetch_one(&mut *tx)
                .await?;
                if held {
                    return Ok(TakeOutcome::Held);
                }
            }
            let mut rows: Vec<QueuedRow> = sqlx::query_as(&format!(
                "DELETE FROM kotoyose.session_queued_messages
                 WHERE conversation_key=$1 RETURNING {COLUMNS}"
            ))
            .bind(key)
            .fetch_all(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM kotoyose.session_queue_state WHERE conversation_key=$1")
                .bind(key)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            if rows.is_empty() {
                return Ok(TakeOutcome::Empty);
            }
            rows.sort_by_key(|row| row.id);
            return Ok(TakeOutcome::Taken(
                rows.into_iter().map(Into::into).collect(),
            ));
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let Some(queue) = memory.queue.get(key) else {
            return Ok(TakeOutcome::Empty);
        };
        if respect_hold && queue.hold.is_some() {
            return Ok(TakeOutcome::Held);
        }
        let queue = memory.queue.remove(key).expect("checked above");
        Ok(TakeOutcome::Taken(queue.items))
    }

    /// 送れなかった分を元の id のまま戻す。`hold` があれば保留にする。
    /// 取り出した後に会話が削除されていたら戻さず (戻すと孤児の行が残る)、false を返す。
    pub async fn restore_queued_messages(
        &self,
        key: &str,
        items: &[QueuedMessage],
        hold: Option<&str>,
    ) -> Result<bool> {
        reject_nul(key)?;
        if let Some(reason) = hold {
            check_reason(reason)?;
        }
        if items.is_empty() {
            return Ok(true);
        }
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            lock_queue(&mut tx, key).await?;
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM kotoyose.interactions
                                WHERE conversation_key=$1 AND deleted_at IS NULL)",
            )
            .bind(key)
            .fetch_one(&mut *tx)
            .await?;
            if !exists {
                return Ok(false);
            }
            for item in items {
                sqlx::query(
                    "INSERT INTO kotoyose.session_queued_messages
                         (conversation_key,id,content,settings,size_bytes,created_at,edited_at)
                     VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING",
                )
                .bind(key)
                .bind(item.id)
                .bind(Json(&item.content))
                .bind(Json(&item.settings))
                .bind(item.size_bytes)
                .bind(item.created_at)
                .bind(item.edited_at)
                .execute(&mut *tx)
                .await?;
            }
            if let Some(reason) = hold {
                sqlx::query(
                    "INSERT INTO kotoyose.session_queue_state(conversation_key,held_reason)
                     VALUES ($1,$2) ON CONFLICT (conversation_key) DO NOTHING",
                )
                .bind(key)
                .bind(reason)
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await?;
            return Ok(true);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        if !memory.has_live_interaction(key) {
            return Ok(false);
        }
        let queue = memory.queue_mut(key);
        for item in items {
            if !queue.items.iter().any(|existing| existing.id == item.id) {
                queue.items.push(item.clone());
            }
        }
        queue.items.sort_by_key(|item| item.id);
        if let Some(reason) = hold
            && queue.hold.is_none()
        {
            queue.hold = Some(QueueHold {
                reason: reason.to_owned(),
                held_at: Utc::now(),
            });
        }
        Ok(true)
    }

    /// 会話にキューが残っているときだけ保留にする (すでに保留なら理由を変えない)。保留にしたら true。
    pub async fn hold_queue(&self, key: &str, reason: &str) -> Result<bool> {
        reject_nul(key)?;
        check_reason(reason)?;
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            lock_queue(&mut tx, key).await?;
            let held = sqlx::query(
                "INSERT INTO kotoyose.session_queue_state(conversation_key,held_reason)
                 SELECT $1::text,$2::text
                 WHERE EXISTS (SELECT 1 FROM kotoyose.session_queued_messages
                               WHERE conversation_key=$1)
                 ON CONFLICT (conversation_key) DO NOTHING",
            )
            .bind(key)
            .bind(reason)
            .execute(&mut *tx)
            .await?
            .rows_affected()
                > 0;
            tx.commit().await?;
            return Ok(held);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let Some(queue) = memory.queue.get_mut(key) else {
            return Ok(false);
        };
        if queue.items.is_empty() || queue.hold.is_some() {
            return Ok(false);
        }
        queue.hold = Some(QueueHold {
            reason: reason.to_owned(),
            held_at: Utc::now(),
        });
        Ok(true)
    }

    /// `reason` で保留になっているときだけ解く。解いたら true。ほかの理由の保留は変えない。
    pub async fn release_queue_hold(&self, key: &str, reason: &str) -> Result<bool> {
        reject_nul(key)?;
        check_reason(reason)?;
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            lock_queue(&mut tx, key).await?;
            let released = sqlx::query(
                "DELETE FROM kotoyose.session_queue_state
                 WHERE conversation_key=$1 AND held_reason=$2",
            )
            .bind(key)
            .bind(reason)
            .execute(&mut *tx)
            .await?
            .rows_affected()
                > 0;
            tx.commit().await?;
            return Ok(released);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let Some(queue) = memory.queue.get_mut(key) else {
            return Ok(false);
        };
        if queue
            .hold
            .as_ref()
            .is_some_and(|hold| hold.reason == reason)
        {
            queue.hold = None;
            return Ok(true);
        }
        Ok(false)
    }

    /// キューが残っていて保留でない全会話を保留にする (すでに保留なら理由を変えない)。保留にした会話の数を返す。
    /// 起動時に使う。
    pub async fn hold_all_queues(&self, reason: &str) -> Result<u64> {
        check_reason(reason)?;
        if let Some(pool) = self.pool.postgres() {
            let held = sqlx::query(
                "INSERT INTO kotoyose.session_queue_state(conversation_key,held_reason)
                 SELECT DISTINCT conversation_key,$1::text
                 FROM kotoyose.session_queued_messages
                 ON CONFLICT (conversation_key) DO NOTHING",
            )
            .bind(reason)
            .execute(pool)
            .await?;
            return Ok(held.rows_affected());
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let mut held = 0;
        for queue in memory
            .queue
            .values_mut()
            .filter(|q| !q.items.is_empty() && q.hold.is_none())
        {
            queue.hold = Some(QueueHold {
                reason: reason.to_owned(),
                held_at: Utc::now(),
            });
            held += 1;
        }
        Ok(held)
    }
}
