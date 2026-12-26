//! Host / Child の履歴取り込みで使う、匿名行の重複判定と保存。
use super::{InteractionRecord, Result, SessionRepository, StorageError};
use crate::nul::{reject_nul, reject_nul_opt, scrub_nul, scrub_nul_json};
use crate::sql::{scalar, sql, time_text, values_list};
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

        return scalar(
                "SELECT EXISTS(SELECT 1 FROM kotoyose.interactions WHERE conversation_key=$1
                 AND received_at=$2 AND prompt=$3 AND api_key_name IS NULL AND deleted_at IS NULL AND status<>'failed')"
            ).bind(key).bind(received_at).bind(prompt).one(self.pool.db()).await;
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
        // 書くときに NUL を置き換えるので、prompt は照合する側も同じに揃える。
        let list: Value = rows
            .iter()
            .enumerate()
            .map(|(ord, row)| {
                json!({
                    "ord": ord,
                    "key": row.key,
                    "legacy": row.legacy_key(),
                    "stamp": time_text(row.turn.received_at),
                    "prompt": scrub_nul(&row.turn.prompt),
                })
            })
            .collect();
        let stored = |key: &str| {
            format!(
                "EXISTS (SELECT 1 FROM kotoyose.interactions i
                    WHERE i.conversation_key={key} AND i.received_at=r.stamp AND i.prompt=r.prompt
                      AND i.api_key_name IS NULL AND i.deleted_at IS NULL AND i.status<>'failed')"
            )
        };
        scalar(format!(
            "SELECT CASE WHEN {} THEN r.key WHEN {} THEN r.legacy END FROM {} ORDER BY r.ord",
            stored("r.key"),
            stored("r.legacy"),
            self.pool.dialect().json_rows(
                "$1",
                "r",
                &[
                    ("ord", "bigint"),
                    ("key", "text"),
                    ("legacy", "text"),
                    ("stamp", "timestamptz"),
                    ("prompt", "text"),
                ],
            )
        ))
        .bind(list)
        .all(self.pool.db())
        .await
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

        let mut tx = self.pool.begin().await?;
        for chunk in rows.chunks(100) {
            let mut insert = sql(format!(
                "INSERT INTO kotoyose.interactions
                   (request_id, conversation_key, runtime_session_id, provider, model, source,
                    received_at, completed_at, duration_ms, prompt, prompt_chars, response,
                    response_chars, tokens_in, tokens_out, metadata, streamed, status)
                 VALUES {}",
                values_list(chunk.len(), 18)
            ));
            for r in chunk {
                insert = insert
                    .bind(&r.request_id)
                    .bind(&r.conversation_key)
                    .bind(&r.runtime_session_id)
                    .bind(&r.provider)
                    .bind(&r.model)
                    .bind(&r.source)
                    .bind(r.received_at)
                    .bind(r.completed_at)
                    .bind(r.duration_ms)
                    .bind(&r.prompt)
                    .bind(r.prompt_chars)
                    .bind(&r.response)
                    .bind(r.response_chars)
                    .bind(r.tokens_in)
                    .bind(r.tokens_out)
                    .bind(&r.metadata)
                    .bind(false)
                    .bind("completed");
            }
            insert.execute(&mut tx).await?;
        }
        tx.commit().await?;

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

        sql(format!(
            "UPDATE kotoyose.interactions SET metadata={}
             WHERE conversation_key=$1 AND source=$2 AND api_key_name IS NULL AND deleted_at IS NULL
               AND metadata->'import_by_tool' IS NULL",
            self.pool.dialect().json_merge("metadata", "$3")
        ))
        .bind(key)
        .bind(source)
        .bind(fields)
        .execute(self.pool.db())
        .await
    }
    /// 旧 Cursor パーサが 1970 年の時刻で作った取り込み行を消す。会話キーと source が一致し、
    /// `received_at` が Unix epoch で削除済みでない行だけが対象で、新しい時刻で取り込み直す前に呼ぶ。
    pub async fn delete_epoch_import_rows(&self, key: &str, source: &str) -> Result<u64> {
        reject_nul(key)?;
        reject_nul(source)?;

        sql("DELETE FROM kotoyose.interactions WHERE conversation_key=$1 AND source=$2 AND api_key_name IS NULL AND deleted_at IS NULL AND received_at=$3")
                .bind(key).bind(source).bind(DateTime::<Utc>::UNIX_EPOCH).execute(self.pool.db()).await
    }
    /// この runtime session id が、Kotoyose 自身が実行した会話 (import / child 収集以外) のものか。
    /// Host の CLI が `~/.codex/sessions` などへ残した記録を、再度取り込まないために使う。
    pub async fn is_own_runtime_session(&self, session_id: &str) -> Result<bool> {
        scalar("SELECT EXISTS(SELECT 1 FROM kotoyose.interactions WHERE runtime_session_id=$1 AND source IS DISTINCT FROM 'import' AND COALESCE(source,'') NOT LIKE 'child:%') OR EXISTS(SELECT 1 FROM kotoyose.interactions WHERE claude_session_id=$1 AND source IS DISTINCT FROM 'import' AND COALESCE(source,'') NOT LIKE 'child:%')")
                .bind(session_id).one(self.pool.db()).await
    }
}
