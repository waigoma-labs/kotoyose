//! interaction のメタデータに残した委譲の記録を読み書きする。

use super::{InteractionRecord, SessionRepository};
use crate::error::{Result, StorageError};
use crate::nul::scrub_nul_json;
use crate::sql::{scalar, sql};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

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
    /// 利用制限で止まった turn の再開の予定 `{resume_at, resets_at}`。時刻が分からなければ null。
    pub const LIMIT_WAIT: &str = "limit_wait";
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

/// `STOPPED` の `cause`: 接続の利用制限。
pub const USAGE_LIMIT_CAUSE: &str = "usage_limit";

/// `AUTO_RESUME` の値。
pub mod auto_resume {
    pub const PENDING: &str = "pending";
    pub const DONE: &str = "done";
    pub const SKIPPED: &str = "skipped";
    /// 自動では再開せず、利用者に聞いている。失敗として知らせる。
    pub const ASK: &str = "ask";
}

impl SessionRepository {
    /// JSON オブジェクトのトップレベルのキーだけを上書きする。
    pub async fn merge_interaction_metadata(&self, id: i64, patch: &Value) -> Result<()> {
        let patch = &*scrub_nul_json(patch);
        if !patch.is_object() {
            return Err(StorageError::Invalid("metadata patch must be an object"));
        }

        sql(format!(
            "UPDATE kotoyose.interactions SET metadata = {} WHERE id = $1",
            self.pool.dialect().json_merge("metadata", "$2")
        ))
        .bind(id)
        .bind(patch)
        .execute(self.pool.db())
        .await?;

        Ok(())
    }

    /// Host の再起動で止まり、再開するかがまだ決まっていない turn。`since` より後に受け付けたもの。
    pub async fn interrupted_turns(
        &self,
        owner: &str,
        since: DateTime<Utc>,
    ) -> Result<Vec<InteractionRecord>> {
        return sql("SELECT i.* FROM kotoyose.interactions i
                 WHERE api_key_name = $1 AND received_at >= $2 AND deleted_at IS NULL
                   AND status = 'failed' AND metadata->'stopped'->>'cause' = $3
                   AND COALESCE(metadata->>'auto_resume', $4) = $4
                 ORDER BY received_at, id")
        .bind(owner)
        .bind(since)
        .bind(HOST_RESTART_CAUSE)
        .bind(auto_resume::PENDING)
        .all(self.pool.db())
        .await;
    }

    /// 利用制限で止まり、再開を待っている (か、利用者に聞いている) turn。委譲の子も含む。
    pub async fn limited_turns(
        &self,
        owner: &str,
        since: DateTime<Utc>,
    ) -> Result<Vec<InteractionRecord>> {
        sql("SELECT i.* FROM kotoyose.interactions i
                 WHERE api_key_name = $1 AND received_at >= $2 AND deleted_at IS NULL
                   AND status = 'failed' AND metadata->'stopped'->>'cause' = $3
                   AND metadata->>'auto_resume' IN ($4, $5)
                 ORDER BY received_at, id")
        .bind(owner)
        .bind(since)
        .bind(USAGE_LIMIT_CAUSE)
        .bind(auto_resume::PENDING)
        .bind(auto_resume::ASK)
        .all(self.pool.db())
        .await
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
        return scalar(
            "SELECT metadata->>'parent_conversation_key' FROM kotoyose.interactions
                 WHERE conversation_key=$1 AND api_key_name=$2 AND deleted_at IS NULL
                   AND metadata->>'parent_conversation_key' IS NOT NULL
                 ORDER BY received_at, id LIMIT 1",
        )
        .bind(key)
        .bind(owner)
        .optional(self.pool.db())
        .await;
    }

    /// task ID で未削除の記録を引く。呼び出し元で主体を確認する。
    pub async fn find_delegation(&self, task_id: &str) -> Result<Option<InteractionRecord>> {
        sql("SELECT i.* FROM kotoyose.interactions i
                 WHERE deleted_at IS NULL AND metadata->>'delegation_task_id' = $1
                 ORDER BY received_at DESC, id DESC LIMIT 1")
        .bind(task_id)
        .optional(self.pool.db())
        .await
    }

    /// 指定主体の会話の起点を返す。後続ターンの metadata は所有権の判定に使わない。
    pub async fn first_conversation_interaction(
        &self,
        owner: &str,
        key: &str,
    ) -> Result<Option<InteractionRecord>> {
        sql("SELECT i.* FROM kotoyose.interactions i
                 WHERE api_key_name = $1 AND conversation_key = $2 AND deleted_at IS NULL
                 ORDER BY received_at, id LIMIT 1")
        .bind(owner)
        .bind(key)
        .optional(self.pool.db())
        .await
    }

    /// 指定した task の未配送行だけに時刻を書き、更新件数を返す。
    pub async fn mark_delegations_delivered(
        &self,
        task_ids: &[String],
        at: DateTime<Utc>,
    ) -> Result<u64> {
        sql(format!(
            "UPDATE kotoyose.interactions SET metadata = {}
             WHERE {} AND metadata->>'delegation_task_id' = ANY($1)
               AND metadata->'delivered_at' IS NULL",
            self.pool.dialect().json_merge("metadata", "$2"),
            self.has_task_id()
        ))
        .bind(task_ids)
        .bind(json!({meta::DELIVERED_AT: at}))
        .execute(self.pool.db())
        .await
    }

    /// 指定時刻以降に受け付けた、終了済みで未配送の非同期 grant 委譲を返す。
    pub async fn undelivered_async_children(
        &self,
        owner: &str,
        since: DateTime<Utc>,
    ) -> Result<Vec<InteractionRecord>> {
        sql(format!(
            "SELECT i.* FROM kotoyose.interactions i
             WHERE api_key_name = $1 AND received_at >= $2 AND deleted_at IS NULL
               AND metadata->>'delegation_scope' = 'grant' AND metadata->>'delegation_mode' = 'async'
               AND {} AND metadata->'delivered_at' IS NULL AND status <> 'in_progress'
             ORDER BY received_at, id",
            self.has_task_id()
        ))
        .bind(owner)
        .bind(since)
        .all(self.pool.db())
        .await
    }

    /// 同じ主体と会話の未削除の親ターンを受信時刻の降順で 1 件返す。
    pub async fn latest_parent_turn(
        &self,
        owner: &str,
        conversation_key: &str,
    ) -> Result<Option<InteractionRecord>> {
        sql("SELECT i.* FROM kotoyose.interactions i
             WHERE api_key_name = $1 AND conversation_key = $2 AND deleted_at IS NULL
               AND metadata->>'agent_origin' IS DISTINCT FROM 'subagent'
             ORDER BY received_at DESC, id DESC LIMIT 1")
        .bind(owner)
        .bind(conversation_key)
        .optional(self.pool.db())
        .await
    }

    /// 指定の親会話に属する未配送の grant の子を配送済みにする。
    pub async fn suppress_children_of(
        &self,
        owner: &str,
        parent_conversation_key: &str,
        at: DateTime<Utc>,
    ) -> Result<u64> {
        sql(format!(
            "UPDATE kotoyose.interactions SET metadata = {}
             WHERE api_key_name = $1 AND metadata->>'parent_conversation_key' = $2
               AND metadata->>'delegation_scope' = 'grant' AND metadata->>'agent_origin' = 'subagent'
               AND metadata->'delivered_at' IS NULL",
            self.pool.dialect().json_merge("metadata", "$3")
        ))
        .bind(owner)
        .bind(parent_conversation_key)
        .bind(json!({meta::DELIVERED_AT: at}))
        .execute(self.pool.db())
        .await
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

        sql(format!(
            "SELECT i.* FROM kotoyose.interactions i
                 WHERE api_key_name = $1 AND metadata->>'parent_conversation_key' = $2
                   AND metadata->>'delegation_scope' = 'grant' AND deleted_at IS NULL
                   AND {}
                 ORDER BY received_at DESC, id DESC LIMIT $3",
            self.has_task_id()
        ))
        .bind(owner)
        .bind(parent_conversation_key)
        .bind(limit)
        .all(self.pool.db())
        .await
    }

    /// 委譲の task ID を持つ行か。
    fn has_task_id(&self) -> String {
        self.pool
            .dialect()
            .json_is_text("metadata", "delegation_task_id")
    }
}
