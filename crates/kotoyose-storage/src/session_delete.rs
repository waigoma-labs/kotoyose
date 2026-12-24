use super::{FileRecord, HandoffRecord, ResumeKey, SessionRepository};
use crate::error::{Result, StorageError};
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
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            let candidates: Vec<String> = sqlx::query_scalar(
                "SELECT conversation_key FROM kotoyose.sessions
                 WHERE conversation_key=$1 OR strpos(conversation_key, ':' || $1 || ':') > 0",
            )
            .bind(key)
            .fetch_all(&mut *tx)
            .await?;
            let keys: Vec<_> = candidates
                .into_iter()
                .filter(|stored| ResumeKey::belongs_to(stored, key))
                .collect();
            // 取り出し・戻し・追加と同じ錠を取り、削除の途中に孤児の行を戻させない。
            super::session_queue::lock_queue(&mut tx, key).await?;
            sqlx::query("DELETE FROM kotoyose.interactions WHERE conversation_key=$1")
                .bind(key)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM kotoyose.sessions WHERE conversation_key=ANY($1)")
                .bind(&keys)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM kotoyose.session_titles WHERE conversation_key=$1")
                .bind(key)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM kotoyose.session_auto_titles WHERE conversation_key=$1")
                .bind(key)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM kotoyose.background_commands WHERE conversation_key=$1")
                .bind(key)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "DELETE FROM kotoyose.approval_decisions
                 WHERE conversation_key=$1 OR parent_conversation_key=$1",
            )
            .bind(key)
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM kotoyose.session_settings WHERE conversation_key=$1")
                .bind(key)
                .execute(&mut *tx)
                .await?;
            for table in [
                "session_queued_messages",
                "session_queue_state",
                "session_reads",
                "session_memo_items",
            ] {
                sqlx::query(&format!(
                    "DELETE FROM kotoyose.{table} WHERE conversation_key=$1"
                ))
                .bind(key)
                .execute(&mut *tx)
                .await?;
            }
            let handoffs: Vec<Json<HandoffRecord>> = sqlx::query_scalar(
                "DELETE FROM kotoyose.handoffs WHERE conversation_key=$1 RETURNING record",
            )
            .bind(key)
            .fetch_all(&mut *tx)
            .await?;
            let files = super::files::unlink_conversation(&mut tx, key).await?;
            tx.commit().await?;
            return Ok(DeletedSession {
                keys,
                handoffs: handoffs.into_iter().map(|record| record.0).collect(),
                files,
            });
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        memory.delete_interactions(|row| row.conversation_key.as_deref() == Some(key));
        let keys: Vec<_> = memory
            .sessions
            .keys()
            .filter(|stored| ResumeKey::belongs_to(stored, key))
            .cloned()
            .collect();
        for stored in &keys {
            memory.sessions.remove(stored);
        }
        memory.titles.remove(key);
        memory.auto_titles.remove(key);
        memory.settings.remove(key);
        memory.queue.remove(key);
        memory.memo.remove(key);
        memory.delete_commands_of(key);
        memory.delete_decisions_of(key);
        memory
            .reads
            .retain(|(_, conversation), _| conversation != key);
        let mut handoffs = Vec::new();
        memory.handoffs.retain(|(conversation, _), record| {
            if conversation == key {
                handoffs.push(record.clone());
                return false;
            }
            true
        });
        memory.cwd_changed_at.remove(key);
        let files = memory.unlink_conversation_files(key);
        Ok(DeletedSession {
            keys,
            handoffs,
            files,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SessionSettingsPatch, StoragePool};

    /// メモリ版の cwd 時刻は設定行と一緒に消え、削除後に残らない。
    #[tokio::test]
    async fn deleting_a_session_prunes_its_cwd_time() {
        let sessions = SessionRepository::new(StoragePool::memory());
        sessions
            .patch_session_settings(
                "gone",
                &SessionSettingsPatch {
                    cwd: Some(Some("/a".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(
            sessions
                .memory
                .lock()
                .unwrap()
                .cwd_changed_at
                .contains_key("gone")
        );
        sessions.delete_session("gone").await.unwrap();
        assert!(sessions.memory.lock().unwrap().cwd_changed_at.is_empty());
    }

    /// メモリ版の既読の位置は、会話の削除で消え、ほかの会話の分は残る。
    #[tokio::test]
    async fn deleting_a_session_drops_its_memory_read_positions() {
        let sessions = SessionRepository::new(StoragePool::memory());
        {
            let mut memory = sessions.memory.lock().unwrap();
            for (owner, key) in [("admin", "gone"), ("other", "gone"), ("admin", "kept")] {
                memory.reads.insert((owner.into(), key.into()), 5);
            }
        }
        sessions.delete_session("gone").await.unwrap();
        let memory = sessions.memory.lock().unwrap();
        assert_eq!(
            memory.reads.keys().cloned().collect::<Vec<_>>(),
            vec![("admin".to_owned(), "kept".to_owned())]
        );
    }
}
