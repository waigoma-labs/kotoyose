//! サイドチャット (元の会話の脇の質問) の行の見分け方と引き当て。
//!
//! 行は `metadata.side_of` に元の会話キーを持つ。PostgreSQL は生成列 `is_side`、メモリは `is_side` で同じ判定をし、
//! 会話の一覧・検索・件数・未読・エクスポートから外す。費用が掛かるので Executions と Usage には残す。
use super::{InteractionRecord, Result, SessionRepository, StorageError, meta};
use serde_json::Value;

/// サイドチャットの行か。
pub(super) fn is_side(metadata: &Value) -> bool {
    metadata[meta::SIDE_OF].is_string()
}

impl SessionRepository {
    /// `parent` のサイドチャットの会話キー。新しい順。通常は 0 か 1 件。
    pub async fn side_chat_keys(&self, parent: &str, owner: &str) -> Result<Vec<String>> {
        if let Some(pool) = self.pool.postgres() {
            return Ok(sqlx::query_scalar(
                "SELECT conversation_key FROM kotoyose.interactions
                 WHERE is_side AND deleted_at IS NULL AND metadata->>'side_of' = $1
                   AND api_key_name = $2 AND conversation_key IS NOT NULL
                 GROUP BY conversation_key ORDER BY MAX(id) DESC",
            )
            .bind(parent)
            .bind(owner)
            .fetch_all(pool)
            .await?);
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let mut keys: Vec<String> = Vec::new();
        for row in memory.interactions.iter().rev() {
            if row.deleted_at.is_none()
                && row.api_key_name.as_deref() == Some(owner)
                && row.metadata[meta::SIDE_OF] == parent
                && let Some(key) = &row.conversation_key
                && !keys.contains(key)
            {
                keys.push(key.clone());
            }
        }
        Ok(keys)
    }

    /// 会話がサイドチャットなら、その元の会話キー。
    pub async fn side_parent(&self, key: &str) -> Result<Option<String>> {
        if let Some(pool) = self.pool.postgres() {
            return Ok(sqlx::query_scalar(
                "SELECT metadata->>'side_of' FROM kotoyose.interactions
                 WHERE conversation_key = $1 AND deleted_at IS NULL AND is_side
                 ORDER BY received_at DESC, id DESC LIMIT 1",
            )
            .bind(key)
            .fetch_optional(pool)
            .await?);
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory
            .interactions
            .iter()
            .rev()
            .filter(|row: &&InteractionRecord| {
                row.deleted_at.is_none() && row.conversation_key.as_deref() == Some(key)
            })
            .find_map(|row| row.metadata[meta::SIDE_OF].as_str().map(str::to_owned)))
    }
}
