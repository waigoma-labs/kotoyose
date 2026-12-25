//! サイドチャット (元の会話の脇の質問) の行の見分け方と引き当て。
//!
//! 行は `metadata.side_of` に元の会話キーを持つ。生成列 `is_side` で判定し、
//! 会話の一覧・検索・件数・未読・エクスポートから外す。費用が掛かるので Executions と Usage には残す。
use super::{Result, SessionRepository};
use crate::sql::scalar;

impl SessionRepository {
    /// `parent` のサイドチャットの会話キー。新しい順。通常は 0 か 1 件。
    pub async fn side_chat_keys(&self, parent: &str, owner: &str) -> Result<Vec<String>> {
        return scalar(
            "SELECT conversation_key FROM kotoyose.interactions
                 WHERE is_side AND deleted_at IS NULL AND metadata->>'side_of' = $1
                   AND api_key_name = $2 AND conversation_key IS NOT NULL
                 GROUP BY conversation_key ORDER BY MAX(id) DESC",
        )
        .bind(parent)
        .bind(owner)
        .all(self.pool.db())
        .await;
    }

    /// 会話がサイドチャットなら、その元の会話キー。
    pub async fn side_parent(&self, key: &str) -> Result<Option<String>> {
        return scalar(
            "SELECT metadata->>'side_of' FROM kotoyose.interactions
                 WHERE conversation_key = $1 AND deleted_at IS NULL AND is_side
                 ORDER BY received_at DESC, id DESC LIMIT 1",
        )
        .bind(key)
        .optional(self.pool.db())
        .await;
    }
}
