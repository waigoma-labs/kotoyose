use super::{FileRecord, HandoffRecord, ResumeKey, SessionRepository};
use crate::error::Result;
use crate::sql::{scalar, sql};
use sqlx::types::Json;

/// 会話の削除で消えたもの。実体の後片付けは呼び出し側が行う。
#[derive(Debug, Default)]
pub struct DeletedSession {
    /// 消した runtime の対応の会話キー。
    pub keys: Vec<String>,
    pub handoffs: Vec<HandoffRecord>,
    /// どの会話にも結び付かなくなって、行を消したファイル。
    pub files: Vec<FileRecord>,
}

impl SessionRepository {
    pub async fn delete_session(&self, key: &str) -> Result<Vec<String>> {
        Ok(self.delete_session_with_handoffs(key).await?.0)
    }

    pub async fn delete_session_with_handoffs(
        &self,
        key: &str,
    ) -> Result<(Vec<String>, Vec<HandoffRecord>)> {
        let deleted = self.delete_session_with_files(key).await?;
        Ok((deleted.keys, deleted.handoffs))
    }

    /// 会話を消し、ファイルの結び付きも同じ transaction で外す。
    pub async fn delete_session_with_files(&self, key: &str) -> Result<DeletedSession> {
        let mut tx = self.pool.begin().await?;
        let candidates: Vec<String> = scalar(
            "SELECT conversation_key FROM kotoyose.sessions
                 WHERE conversation_key=$1 OR strpos(conversation_key, ':' || $1 || ':') > 0",
        )
        .bind(key)
        .all(&mut tx)
        .await?;
        let keys: Vec<_> = candidates
            .into_iter()
            .filter(|stored| ResumeKey::belongs_to(stored, key))
            .collect();
        // 取り出し・戻し・追加と同じ錠を取り、削除の途中に孤児の行を戻させない。
        super::session_queue::lock_queue(&mut tx, key).await?;
        sql("DELETE FROM kotoyose.interactions WHERE conversation_key=$1")
            .bind(key)
            .execute(&mut tx)
            .await?;
        sql("DELETE FROM kotoyose.sessions WHERE conversation_key=ANY($1)")
            .bind(&keys)
            .execute(&mut tx)
            .await?;
        sql("DELETE FROM kotoyose.session_titles WHERE conversation_key=$1")
            .bind(key)
            .execute(&mut tx)
            .await?;
        sql("DELETE FROM kotoyose.session_auto_titles WHERE conversation_key=$1")
            .bind(key)
            .execute(&mut tx)
            .await?;
        sql("DELETE FROM kotoyose.background_commands WHERE conversation_key=$1")
            .bind(key)
            .execute(&mut tx)
            .await?;
        sql("DELETE FROM kotoyose.approval_decisions
                 WHERE conversation_key=$1 OR parent_conversation_key=$1")
        .bind(key)
        .execute(&mut tx)
        .await?;
        sql("DELETE FROM kotoyose.session_settings WHERE conversation_key=$1")
            .bind(key)
            .execute(&mut tx)
            .await?;
        for table in [
            "session_queued_messages",
            "session_queue_state",
            "session_reads",
            "session_memo_items",
        ] {
            sql(format!(
                "DELETE FROM kotoyose.{table} WHERE conversation_key=$1"
            ))
            .bind(key)
            .execute(&mut tx)
            .await?;
        }
        let handoffs: Vec<Json<HandoffRecord>> =
            scalar("DELETE FROM kotoyose.handoffs WHERE conversation_key=$1 RETURNING record")
                .bind(key)
                .all(&mut tx)
                .await?;
        let files = super::files::unlink_conversation(&mut tx, key).await?;
        tx.commit().await?;
        Ok(DeletedSession {
            keys,
            handoffs: handoffs.into_iter().map(|record| record.0).collect(),
            files,
        })
    }
}
