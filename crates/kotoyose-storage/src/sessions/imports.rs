//! Host / Child の履歴取り込みで使う、匿名行の重複判定と保存。
use super::{InteractionRecord, Memory, Result, SessionRepository, StorageError};
use crate::nul::{reject_nul, reject_nul_opt, scrub_nul, scrub_nul_json};
use crate::{ImportedTurn, importer::launcher};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

/// 取り込む会話キーと元の turn。旧 Host は session_id を会話キーとしていた。
pub struct SessionImport {
    pub key: String,
    pub legacy: bool,
    pub turn: ImportedTurn,
}

impl SessionImport {
    pub fn legacy_key(&self) -> Option<&str> {
        self.legacy.then_some(self.turn.session_id.as_str())
    }

    pub fn origin(&self) -> launcher::Origin {
        launcher::classify(
            &self.turn.source_kind,
            self.turn.launcher.as_deref(),
            self.turn.is_subagent,
        )
    }

    pub fn fields(&self) -> Option<Value> {
        launcher::metadata_fields(
            self.turn.launcher.as_deref(),
            self.origin(),
            self.turn.is_subagent,
        )
    }

    /// 元の完了時刻は metadata に残し、エクスポート用の completed_at は保存時刻とする。
    fn into_record(self, source: &str) -> Result<InteractionRecord> {
        let fields = self.fields();
        let turn = self.turn;
        let mut metadata = json!({
            "session_title": turn.session_title,
            "is_subagent": turn.is_subagent,
            "completed_at": turn.completed_at,
        });
        launcher::merge_fields(&mut metadata, fields.as_ref());
        let now = Utc::now();
        let record = InteractionRecord {
            conversation_key: Some(self.key),
            runtime_session_id: Some(turn.session_id),
            provider: Some(turn.source_kind),
            model: turn.model,
            source: Some(source.to_owned()),
            received_at: turn.received_at,
            completed_at: Some(now),
            duration_ms: Some(
                (now - turn.received_at)
                    .num_milliseconds()
                    .clamp(0, i32::MAX as i64) as i32,
            ),
            prompt_chars: turn
                .prompt
                .chars()
                .count()
                .try_into()
                .map_err(|_| StorageError::Invalid("prompt too long"))?,
            prompt: turn.prompt,
            response_chars: Some(
                turn.response
                    .chars()
                    .count()
                    .try_into()
                    .map_err(|_| StorageError::Invalid("response too long"))?,
            ),
            response: Some(turn.response),
            tokens_in: turn.tokens_in.and_then(|n| n.try_into().ok()),
            tokens_out: turn.tokens_out.and_then(|n| n.try_into().ok()),
            status: "completed".into(),
            metadata,
            ..Default::default()
        };
        Ok(record)
    }
}

impl Memory {
    fn duplicate_key(
        &self,
        key: &str,
        legacy: Option<&str>,
        received_at: DateTime<Utc>,
        prompt: &str,
    ) -> Option<String> {
        let mut matched = None;
        for (_, id) in self
            .anonymous_by_time
            .range((received_at, i64::MIN)..=(received_at, i64::MAX))
        {
            let Some(row) = self.interaction(*id) else {
                continue;
            };
            if row.deleted_at.is_some() || row.status == "failed" || row.prompt != prompt {
                continue;
            }
            if row.conversation_key.as_deref() == Some(key) {
                return Some(key.to_owned());
            }
            if row.conversation_key.as_deref() == legacy {
                matched = legacy;
            }
        }
        matched.map(str::to_owned)
    }
}

impl SessionRepository {
    /// collect の同一会話・時刻・prompt の再送だけを重複と判定する。失敗した行は取り込み済みとみなさない。
    pub async fn exists_duplicate(
        &self,
        key: &str,
        received_at: DateTime<Utc>,
        prompt: &str,
    ) -> Result<bool> {
        reject_nul(key)?;
        // 書くときに NUL を置き換えるので、照合する側も同じに揃える。
        let prompt = &*scrub_nul(prompt);
        if let Some(pool) = self.pool.postgres() {
            return Ok(sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM kotoyose.interactions WHERE conversation_key=$1
                 AND received_at=$2 AND prompt=$3 AND api_key_name IS NULL AND deleted_at IS NULL AND status<>'failed')"
            ).bind(key).bind(received_at).bind(prompt).fetch_one(pool).await?);
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory
            .duplicate_key(key, None, received_at, prompt)
            .is_some())
    }

    /// 保存済みの行を入力順に照合。両方に一致したら現在のキーを優先する。
    pub async fn import_matches(&self, rows: &[SessionImport]) -> Result<Vec<Option<String>>> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        for row in rows {
            reject_nul(&row.key)?;
            reject_nul_opt(row.legacy_key())?;
        }
        let keys: Vec<_> = rows.iter().map(|r| r.key.as_str()).collect();
        let legacy_keys: Vec<_> = rows.iter().map(SessionImport::legacy_key).collect();
        // 書くときに NUL を置き換えるので、prompt は照合する側も同じに揃える。
        let prompts: Vec<_> = rows.iter().map(|r| scrub_nul(&r.turn.prompt)).collect();
        if let Some(pool) = self.pool.postgres() {
            return Ok(sqlx::query_scalar(
                "SELECT (
                    SELECT i.conversation_key FROM kotoyose.interactions i
                    WHERE i.conversation_key IN (r.key, r.legacy) AND i.received_at=r.stamp AND i.prompt=r.prompt
                      AND i.api_key_name IS NULL AND i.deleted_at IS NULL AND i.status<>'failed'
                    ORDER BY (i.conversation_key=r.key) DESC LIMIT 1
                 )
                 FROM unnest($1::text[], $2::text[], $3::timestamptz[], $4::text[])
                 WITH ORDINALITY AS r(key,legacy,stamp,prompt,ord) ORDER BY r.ord"
            )
            .bind(&keys)
            .bind(&legacy_keys)
            .bind(rows.iter().map(|r| r.turn.received_at).collect::<Vec<_>>())
            .bind(prompts.iter().map(|p| &**p).collect::<Vec<_>>())
            .fetch_all(pool).await?);
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                memory.duplicate_key(keys[i], legacy_keys[i], r.turn.received_at, &prompts[i])
            })
            .collect())
    }

    /// 重複を除いた取り込み行を完了済みとして保存し、途中状態を残さない。
    pub async fn record_imports(&self, source: &str, batch: Vec<SessionImport>) -> Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        let mut rows = batch
            .into_iter()
            .map(|item| item.into_record(source))
            .collect::<Result<Vec<_>>>()?;
        rows.iter_mut().try_for_each(InteractionRecord::scrub_nul)?;
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            for chunk in rows.chunks(100) {
                let mut query = sqlx::QueryBuilder::new(
                    "INSERT INTO kotoyose.interactions
                      (request_id, conversation_key, runtime_session_id, provider, model, source,
                       received_at, completed_at, duration_ms, prompt, prompt_chars, response,
                       response_chars, tokens_in, tokens_out, metadata, streamed, status) ",
                );
                query.push_values(chunk, |mut v, r| {
                    v.push_bind(&r.request_id)
                        .push_bind(&r.conversation_key)
                        .push_bind(&r.runtime_session_id)
                        .push_bind(&r.provider)
                        .push_bind(&r.model)
                        .push_bind(&r.source)
                        .push_bind(r.received_at)
                        .push_bind(r.completed_at)
                        .push_bind(r.duration_ms)
                        .push_bind(&r.prompt)
                        .push_bind(r.prompt_chars)
                        .push_bind(&r.response)
                        .push_bind(r.response_chars)
                        .push_bind(r.tokens_in)
                        .push_bind(r.tokens_out)
                        .push_bind(&r.metadata)
                        .push("false")
                        .push("'completed'");
                });
                query.build().execute(&mut *tx).await?;
            }
            tx.commit().await?;
        } else {
            let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
            for row in rows {
                memory.insert_interaction(row)?;
            }
        }
        Ok(())
    }

    /// 取り込み済みの行のうち、まだ `import_by_tool` を持たないものへ起動元の分類を書き足す。
    /// 会話キーと source が一致する行だけが対象で、本文は変えない。何度呼んでも同じ結果になる。
    pub async fn backfill_import_origin(
        &self,
        key: &str,
        source: &str,
        fields: &Value,
    ) -> Result<u64> {
        reject_nul(key)?;
        reject_nul(source)?;
        let fields = &*scrub_nul_json(fields);
        if let Some(pool) = self.pool.postgres() {
            Ok(sqlx::query("UPDATE kotoyose.interactions SET metadata=COALESCE(metadata,'{}'::jsonb)||$3::jsonb WHERE conversation_key=$1 AND source=$2 AND api_key_name IS NULL AND deleted_at IS NULL AND NOT (COALESCE(metadata,'{}'::jsonb) ? 'import_by_tool')")
                .bind(key).bind(source).bind(fields).execute(pool).await?.rows_affected())
        } else {
            let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
            let mut changed = 0;
            for row in memory.interactions.iter_mut().filter(|r| {
                r.conversation_key.as_deref() == Some(key)
                    && r.source.as_deref() == Some(source)
                    && r.api_key_name.is_none()
                    && r.deleted_at.is_none()
                    && r.metadata.get("import_by_tool").is_none()
            }) {
                if !row.metadata.is_object() {
                    row.metadata = json!({});
                }
                if let (Some(target), Some(add)) =
                    (row.metadata.as_object_mut(), fields.as_object())
                {
                    target.extend(add.clone());
                }
                changed += 1;
            }
            Ok(changed)
        }
    }
    /// 旧 Cursor パーサが 1970 年の時刻で作った取り込み行を消す。会話キーと source が一致し、
    /// `received_at` が Unix epoch で削除済みでない行だけが対象で、新しい時刻で取り込み直す前に呼ぶ。
    pub async fn delete_epoch_import_rows(&self, key: &str, source: &str) -> Result<u64> {
        reject_nul(key)?;
        reject_nul(source)?;
        if let Some(pool) = self.pool.postgres() {
            Ok(sqlx::query("DELETE FROM kotoyose.interactions WHERE conversation_key=$1 AND source=$2 AND api_key_name IS NULL AND deleted_at IS NULL AND received_at=to_timestamp(0)")
                .bind(key).bind(source).execute(pool).await?.rows_affected())
        } else {
            let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
            Ok(memory.delete_interactions(|r| {
                r.conversation_key.as_deref() == Some(key)
                    && r.source.as_deref() == Some(source)
                    && r.api_key_name.is_none()
                    && r.deleted_at.is_none()
                    && r.received_at == DateTime::<Utc>::UNIX_EPOCH
            }))
        }
    }
    /// この runtime session id が、Kotoyose 自身が実行した会話 (import / child 収集以外) のものか。
    /// Host の CLI が `~/.codex/sessions` などへ残した記録を、再度取り込まないために使う。
    pub async fn is_own_runtime_session(&self, session_id: &str) -> Result<bool> {
        if let Some(pool) = self.pool.postgres() {
            Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM kotoyose.interactions WHERE runtime_session_id=$1 AND source IS DISTINCT FROM 'import' AND COALESCE(source,'') NOT LIKE 'child:%') OR EXISTS(SELECT 1 FROM kotoyose.interactions WHERE claude_session_id=$1 AND source IS DISTINCT FROM 'import' AND COALESCE(source,'') NOT LIKE 'child:%')")
                .bind(session_id).fetch_one(pool).await?)
        } else {
            Ok(self
                .memory
                .lock()
                .map_err(|_| StorageError::Lock)?
                .interactions
                .iter()
                .any(|r| {
                    (r.runtime_session_id.as_deref() == Some(session_id)
                        || r.claude_session_id.as_deref() == Some(session_id))
                        && r.source.as_deref() != Some("import")
                        && !r.source.as_deref().unwrap_or("").starts_with("child:")
                }))
        }
    }
}
