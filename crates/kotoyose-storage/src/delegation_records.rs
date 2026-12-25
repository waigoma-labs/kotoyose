//! interaction のメタデータに残した委譲の記録を読み書きする。

use super::{InteractionRecord, SessionRepository};
use crate::error::{Result, StorageError};
use crate::nul::scrub_nul_json;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::cmp::Reverse;

/// interaction に保存する委譲と起床のメタデータキー。
pub mod meta {
    pub const TASK_ID: &str = "delegation_task_id";
    pub const MODE: &str = "delegation_mode";
    pub const SCOPE: &str = "delegation_scope";
    pub const DELIVERED_AT: &str = "delivered_at";
    pub const WORKTREE: &str = "worktree";
    pub const TURN_ORIGIN: &str = "turn_origin";
    /// サイドチャットの行が持つ、元の会話キー。サーバーだけが書く。
    pub const SIDE_OF: &str = "side_of";
    pub const WAKE_CHAIN: &str = "wake_chain";
    /// 連続の自動起床が上限に達して起こさなかった印。`{limit, count}`。親の最後の turn に残す。
    pub const WAKE_LIMIT_REACHED: &str = "wake_limit_reached";
    pub const TURN_SETTINGS: &str = "turn_settings";
    pub const NOTICES: &str = "wake_notices";
    /// キューに積んだ追加メッセージをまとめて送った turn の、まとめた件数。
    pub const QUEUED: &str = "queued";
    /// この turn に `files` で付けて検査を通ったファイル。`[{id, name, size, machine}]`。
    pub const ATTACHED_FILES: &str = "attached_files";
    pub const CANCEL_REASON: &str = "cancel_reason";
    /// 失敗・取消で終わった子が、終わるまでに出した本文 (伏せ済み、上限つき)。
    pub const PARTIAL_TEXT: &str = "delegation_partial_text";
    /// 完了した子の最後の報告。前の本文を省いて呼び出し元へ渡したときだけ残す。
    pub const FINAL_TEXT: &str = "delegation_final_text";
    /// 実行に使った API キーの名前。`keys` を持つ接続だけ。
    pub const KEY_NAME: &str = "connection_key";
    /// detached の turn の依頼が渡った接続のうち、最も厳しい `data_policy` (自動タイトルの判定だけに使う)。
    /// 引き継ぎが読む `run_connection` とは別の名前にし、応答と書き出しには出さない。
    pub const RAN_ON_POLICY: &str = "ran_on_policy";
    /// turn が自分の終わりでなく外から止められた記録 `{cause, at}`。なぜ止まったかだけを持つ。
    pub const STOPPED: &str = "stopped";
    /// 自動の再開をどうするか。`pending` / `done` の行は失敗を知らせない (再開した turn の終わりが知らせる)。
    pub const AUTO_RESUME: &str = "auto_resume";
    /// 再開先になる CLI のセッション ID。turn の途中で保存する。
    pub const RESUME_SESSION: &str = "resume_session";
    /// 実行中の turn が定期的に書く時刻。異常終了で止まった時刻の見積もりに使う。
    pub const ALIVE_AT: &str = "alive_at";
    /// 再開の対象にできる turn (管理者の画面からの親の turn) の印。
    pub const RESUMABLE: &str = "restart_resumable";
    /// 利用者が停止を求めた turn。保存の前に Host が落ちても再開しない。
    pub const STOP_REQUESTED: &str = "stop_requested";
    /// 再開した turn が引き継いだ、止まった turn の interaction ID。
    pub const RESUMED_FROM: &str = "resumed_from";
}

/// `STOPPED` の `cause`: Host の再起動。
pub const HOST_RESTART_CAUSE: &str = "host_restart";

/// `AUTO_RESUME` の値。
pub mod auto_resume {
    pub const PENDING: &str = "pending";
    pub const DONE: &str = "done";
    pub const SKIPPED: &str = "skipped";
}

impl SessionRepository {
    /// JSON オブジェクトのトップレベルのキーだけを上書きする。
    pub async fn merge_interaction_metadata(&self, id: i64, patch: &Value) -> Result<()> {
        let patch = &*scrub_nul_json(patch);
        let fields = patch
            .as_object()
            .ok_or(StorageError::Invalid("metadata patch must be an object"))?;
        if let Some(pool) = self.storage().postgres() {
            sqlx::query(
                "UPDATE kotoyose.interactions
                 SET metadata = (CASE WHEN jsonb_typeof(metadata) = 'object'
                                      THEN metadata ELSE '{}'::jsonb END) || $2
                 WHERE id = $1",
            )
            .bind(id)
            .bind(patch)
            .execute(pool)
            .await?;
        } else {
            let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
            if let Some(row) = memory.interaction_mut(id) {
                let mut metadata = row
                    .metadata
                    .as_object_mut()
                    .map(std::mem::take)
                    .unwrap_or_default();
                metadata.extend(fields.clone());
                row.metadata = Value::Object(metadata);
            }
        }
        Ok(())
    }

    /// Host の再起動で止まり、再開するかがまだ決まっていない turn。`since` より後に受け付けたもの。
    pub async fn interrupted_turns(
        &self,
        owner: &str,
        since: DateTime<Utc>,
    ) -> Result<Vec<InteractionRecord>> {
        if let Some(pool) = self.storage().postgres() {
            return Ok(sqlx::query_as(
                "SELECT i.* FROM kotoyose.interactions i
                 WHERE api_key_name = $1 AND received_at >= $2 AND deleted_at IS NULL
                   AND status = 'failed' AND metadata->'stopped'->>'cause' = $3
                   AND COALESCE(metadata->>'auto_resume', $4) = $4
                 ORDER BY received_at, id",
            )
            .bind(owner)
            .bind(since)
            .bind(HOST_RESTART_CAUSE)
            .bind(auto_resume::PENDING)
            .fetch_all(pool)
            .await?);
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory
            .interactions
            .iter()
            .filter(|row| {
                row.api_key_name.as_deref() == Some(owner)
                    && row.received_at >= since
                    && row.deleted_at.is_none()
                    && row.status == "failed"
                    && row.metadata[meta::STOPPED]["cause"] == HOST_RESTART_CAUSE
                    && row.metadata[meta::AUTO_RESUME]
                        .as_str()
                        .is_none_or(|state| state == auto_resume::PENDING)
            })
            .cloned()
            .collect())
    }

    /// 処理中のまま残った行が、最後に動いていたと分かる時刻を `STOPPED` に残す。
    pub(super) async fn mark_stopped_by_restart(&self, id: i64) -> Result<()> {
        let Some(row) = self.find_by_id(id).await? else {
            return Ok(());
        };
        let alive = row.metadata[meta::ALIVE_AT]
            .as_str()
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.with_timezone(&Utc));
        let last_event = self
            .list_events(id)
            .await?
            .iter()
            .map(|event| event.ts)
            .max();
        let at = [alive, last_event]
            .into_iter()
            .flatten()
            .fold(row.received_at, DateTime::max);
        self.merge_interaction_metadata(
            id,
            &json!({ (meta::STOPPED): {"cause": HOST_RESTART_CAUSE, "at": at} }),
        )
        .await
    }

    /// `key` の会話が委譲の子なら、委譲した親の会話のキー。
    pub async fn delegation_parent(&self, owner: &str, key: &str) -> Result<Option<String>> {
        if let Some(pool) = self.storage().postgres() {
            return Ok(sqlx::query_scalar(
                "SELECT metadata->>'parent_conversation_key' FROM kotoyose.interactions
                 WHERE conversation_key=$1 AND api_key_name=$2 AND deleted_at IS NULL
                   AND metadata->>'parent_conversation_key' IS NOT NULL
                 ORDER BY received_at, id LIMIT 1",
            )
            .bind(key)
            .bind(owner)
            .fetch_optional(pool)
            .await?);
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory
            .interactions
            .iter()
            .filter(|row| {
                row.deleted_at.is_none()
                    && row.conversation_key.as_deref() == Some(key)
                    && row.api_key_name.as_deref() == Some(owner)
            })
            .find_map(|row| row.metadata["parent_conversation_key"].as_str())
            .map(str::to_owned))
    }

    /// task ID で未削除の記録を引く。呼び出し元で主体を確認する。
    pub async fn find_delegation(&self, task_id: &str) -> Result<Option<InteractionRecord>> {
        if let Some(pool) = self.storage().postgres() {
            Ok(sqlx::query_as(
                "SELECT i.* FROM kotoyose.interactions i
                 WHERE deleted_at IS NULL AND metadata->>'delegation_task_id' = $1
                 ORDER BY received_at DESC, id DESC LIMIT 1",
            )
            .bind(task_id)
            .fetch_optional(pool)
            .await?)
        } else {
            Ok(self
                .memory
                .lock()
                .map_err(|_| StorageError::Lock)?
                .interactions
                .iter()
                .filter(|row| {
                    row.deleted_at.is_none()
                        && row.metadata[meta::TASK_ID].as_str() == Some(task_id)
                })
                .max_by_key(|row| (row.received_at, row.id))
                .cloned())
        }
    }

    /// 指定主体の会話の起点を返す。後続ターンの metadata は所有権の判定に使わない。
    pub async fn first_conversation_interaction(
        &self,
        owner: &str,
        key: &str,
    ) -> Result<Option<InteractionRecord>> {
        if let Some(pool) = self.storage().postgres() {
            Ok(sqlx::query_as(
                "SELECT i.* FROM kotoyose.interactions i
                 WHERE api_key_name = $1 AND conversation_key = $2 AND deleted_at IS NULL
                 ORDER BY received_at, id LIMIT 1",
            )
            .bind(owner)
            .bind(key)
            .fetch_optional(pool)
            .await?)
        } else {
            Ok(self
                .memory
                .lock()
                .map_err(|_| StorageError::Lock)?
                .interactions
                .iter()
                .filter(|row| {
                    row.api_key_name.as_deref() == Some(owner)
                        && row.conversation_key.as_deref() == Some(key)
                        && row.deleted_at.is_none()
                })
                .min_by_key(|row| (row.received_at, row.id))
                .cloned())
        }
    }

    /// 指定した task の未配送行だけに時刻を書き、更新件数を返す。
    pub async fn mark_delegations_delivered(
        &self,
        task_ids: &[String],
        at: DateTime<Utc>,
    ) -> Result<u64> {
        if let Some(pool) = self.storage().postgres() {
            Ok(sqlx::query(
                "UPDATE kotoyose.interactions SET metadata = metadata || $2
                 WHERE jsonb_typeof(metadata->'delegation_task_id') = 'string'
                   AND metadata->>'delegation_task_id' = ANY($1)
                   AND NOT (metadata ? 'delivered_at')",
            )
            .bind(task_ids)
            .bind(json!({meta::DELIVERED_AT: at}))
            .execute(pool)
            .await?
            .rows_affected())
        } else {
            self.mark_matching_delivered(at, |row| {
                row.metadata[meta::TASK_ID]
                    .as_str()
                    .is_some_and(|id| task_ids.iter().any(|task_id| task_id == id))
            })
        }
    }

    /// 指定時刻以降に受け付けた、終了済みで未配送の非同期 grant 委譲を返す。
    pub async fn undelivered_async_children(
        &self,
        owner: &str,
        since: DateTime<Utc>,
    ) -> Result<Vec<InteractionRecord>> {
        if let Some(pool) = self.storage().postgres() {
            Ok(sqlx::query_as(
                "SELECT i.* FROM kotoyose.interactions i
                 WHERE api_key_name = $1 AND received_at >= $2 AND deleted_at IS NULL
                   AND metadata->>'delegation_scope' = 'grant' AND metadata->>'delegation_mode' = 'async'
                   AND jsonb_typeof(metadata->'delegation_task_id') = 'string'
                   AND NOT (metadata ? 'delivered_at') AND status <> 'in_progress'
                 ORDER BY received_at, id",
            )
            .bind(owner)
            .bind(since)
            .fetch_all(pool)
            .await?)
        } else {
            let mut rows: Vec<_> = self
                .memory
                .lock()
                .map_err(|_| StorageError::Lock)?
                .interactions
                .iter()
                .filter(|row| {
                    row.api_key_name.as_deref() == Some(owner)
                        && row.received_at >= since
                        && row.deleted_at.is_none()
                        && row.metadata[meta::SCOPE].as_str() == Some("grant")
                        && row.metadata[meta::MODE].as_str() == Some("async")
                        && row.metadata[meta::TASK_ID].is_string()
                        && row.metadata.get(meta::DELIVERED_AT).is_none()
                        && row.status != "in_progress"
                })
                .cloned()
                .collect();
            rows.sort_by_key(|row| (row.received_at, row.id));
            Ok(rows)
        }
    }

    /// 同じ主体と会話の未削除の親ターンを受信時刻の降順で 1 件返す。
    pub async fn latest_parent_turn(
        &self,
        owner: &str,
        conversation_key: &str,
    ) -> Result<Option<InteractionRecord>> {
        if let Some(pool) = self.storage().postgres() {
            Ok(sqlx::query_as(
                "SELECT i.* FROM kotoyose.interactions i
                 WHERE api_key_name = $1 AND conversation_key = $2 AND deleted_at IS NULL
                   AND metadata->>'agent_origin' IS DISTINCT FROM 'subagent'
                 ORDER BY received_at DESC, id DESC LIMIT 1",
            )
            .bind(owner)
            .bind(conversation_key)
            .fetch_optional(pool)
            .await?)
        } else {
            Ok(self
                .memory
                .lock()
                .map_err(|_| StorageError::Lock)?
                .interactions
                .iter()
                .filter(|row| {
                    row.api_key_name.as_deref() == Some(owner)
                        && row.conversation_key.as_deref() == Some(conversation_key)
                        && row.deleted_at.is_none()
                        && row.metadata["agent_origin"].as_str() != Some("subagent")
                })
                .max_by_key(|row| (row.received_at, row.id))
                .cloned())
        }
    }

    /// 指定の親会話に属する未配送の grant の子を配送済みにする。
    pub async fn suppress_children_of(
        &self,
        owner: &str,
        parent_conversation_key: &str,
        at: DateTime<Utc>,
    ) -> Result<u64> {
        if let Some(pool) = self.storage().postgres() {
            Ok(sqlx::query(
                "UPDATE kotoyose.interactions SET metadata = metadata || $3
                 WHERE api_key_name = $1 AND metadata->>'parent_conversation_key' = $2
                   AND metadata->>'delegation_scope' = 'grant' AND metadata->>'agent_origin' = 'subagent'
                   AND NOT (metadata ? 'delivered_at')",
            )
            .bind(owner)
            .bind(parent_conversation_key)
            .bind(json!({meta::DELIVERED_AT: at}))
            .execute(pool)
            .await?
            .rows_affected())
        } else {
            self.mark_matching_delivered(at, |row| {
                belongs_to_grant_parent(row, owner, parent_conversation_key)
                    && row.metadata["agent_origin"].as_str() == Some("subagent")
            })
        }
    }

    /// 指定の親会話に属する未削除の grant の委譲記録を新しい順に返す。
    pub async fn children_of(
        &self,
        owner: &str,
        parent_conversation_key: &str,
        limit: i64,
    ) -> Result<Vec<InteractionRecord>> {
        if limit < 0 {
            return Err(StorageError::Invalid("limit must be nonnegative"));
        }
        if let Some(pool) = self.storage().postgres() {
            Ok(sqlx::query_as(
                "SELECT i.* FROM kotoyose.interactions i
                 WHERE api_key_name = $1 AND metadata->>'parent_conversation_key' = $2
                   AND metadata->>'delegation_scope' = 'grant' AND deleted_at IS NULL
                   AND jsonb_typeof(metadata->'delegation_task_id') = 'string'
                 ORDER BY received_at DESC, id DESC LIMIT $3",
            )
            .bind(owner)
            .bind(parent_conversation_key)
            .bind(limit)
            .fetch_all(pool)
            .await?)
        } else {
            let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
            let mut rows: Vec<_> = memory
                .interactions
                .iter()
                .filter(|row| {
                    belongs_to_grant_parent(row, owner, parent_conversation_key)
                        && row.deleted_at.is_none()
                        && row.metadata[meta::TASK_ID].is_string()
                })
                .collect();
            rows.sort_by_key(|row| Reverse((row.received_at, row.id)));
            rows.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
            Ok(rows.into_iter().cloned().collect())
        }
    }

    // 判定と更新を同じロック内で行い、初回の配送時刻を保持する。
    fn mark_matching_delivered(
        &self,
        at: DateTime<Utc>,
        matches: impl Fn(&InteractionRecord) -> bool,
    ) -> Result<u64> {
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let mut updated = 0;
        for row in &mut memory.interactions {
            if matches(row)
                && let Some(metadata) = row.metadata.as_object_mut()
                && !metadata.contains_key(meta::DELIVERED_AT)
            {
                metadata.insert(meta::DELIVERED_AT.into(), json!(at));
                updated += 1;
            }
        }
        Ok(updated)
    }
}

fn belongs_to_grant_parent(row: &InteractionRecord, owner: &str, parent: &str) -> bool {
    row.api_key_name.as_deref() == Some(owner)
        && row.metadata["parent_conversation_key"].as_str() == Some(parent)
        && row.metadata[meta::SCOPE].as_str() == Some("grant")
}
