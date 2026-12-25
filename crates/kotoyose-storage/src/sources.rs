//! import 元 (source) の由来レコードを `kotoyose.library_sources` に保存する。
//!
//! レコードの中身は不透明な JSON として扱い、解釈は呼び出し側が行う。
use crate::nul::scrub_nul_json;
use crate::{
    StoragePool,
    error::{Result, StorageError},
    sql::sql,
};
use chrono::{DateTime, Utc};
use serde_json::Value;

/// 1 レコードの直列化後の上限。
const MAX_RECORD_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SourceRow {
    pub id: String,
    pub record: Value,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Default)]
/// 由来レコードのストア。
pub struct SourceStore {
    pool: StoragePool,
}

impl SourceStore {
    pub fn new(pool: impl Into<StoragePool>) -> Self {
        Self { pool: pool.into() }
    }

    /// 保存先の種類。`memory` は再起動で消える。
    pub fn backend(&self) -> &'static str {
        self.pool.kind().as_str()
    }

    /// `id` のバイト順に全件を返す。
    pub async fn list(&self) -> Result<Vec<SourceRow>> {
        sql(
            r#"SELECT id, record, updated_at FROM kotoyose.library_sources ORDER BY id COLLATE "C""#,
        )
        .all(self.pool.db())
        .await
    }

    pub async fn get(&self, id: &str) -> Result<Option<SourceRow>> {
        sql("SELECT id, record, updated_at FROM kotoyose.library_sources WHERE id=$1")
            .bind(id)
            .optional(self.pool.db())
            .await
    }

    /// 上書き保存する。直列化後 1 MiB を超えるレコードは拒否する。
    pub async fn put(&self, id: &str, record: &Value) -> Result<()> {
        let record = &*scrub_nul_json(record);
        if serde_json::to_vec(record)?.len() > MAX_RECORD_BYTES {
            return Err(StorageError::Invalid("source record too large"));
        }
        sql(
            "INSERT INTO kotoyose.library_sources(id, record, updated_at) VALUES($1, $2, $3)
             ON CONFLICT (id) DO UPDATE SET record=EXCLUDED.record, updated_at=EXCLUDED.updated_at",
        )
        .bind(id)
        .bind(record)
        .bind(Utc::now())
        .execute(self.pool.db())
        .await?;
        Ok(())
    }

    /// 削除して、存在していたかを返す。
    pub async fn delete(&self, id: &str) -> Result<bool> {
        let deleted = sql("DELETE FROM kotoyose.library_sources WHERE id=$1")
            .bind(id)
            .execute(self.pool.db())
            .await?;
        Ok(deleted > 0)
    }
}
