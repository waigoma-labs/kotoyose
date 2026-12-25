//! 会話ごとの既読の位置 (`session_reads`) と、未読の導入時の基準 (`session_read_baselines`)。
//!
//! 未読の会話 = 持ち主 (`api_key_name`) が同じで、次をすべて満たす interactions 行を 1 件以上持つ会話。
//! - 削除されていない (`deleted_at IS NULL`)・`conversation_key` がある。
//! - `status` が `completed` か `failed` (実行中は数えない)。
//! - 委譲の子ではない: metadata の `agent_origin = "subagent"` か `is_subagent = true`
//!   (PostgreSQL では同じ式の生成列 `is_subagent`)。子の会話の完了は親の通知として届くので、ここでは数えない。
//! - 取り込み (`source = 'import'`) ではない。
//! - 利用者が止めた turn (`failed` で `error_message = CANCELLED_REASON`) ではない。失敗と、再起動で打ち切られた
//!   turn (`RESTART_REASON`) は数える。
//! - 再起動の後に自動で再開する (した) turn ではない (`auto_resume` が `pending` か `done`)。再開した turn の
//!   終わりが知らせる。
//! - `id` が、基準 (持ち主ごとの `session_read_baselines`) と、その会話の既読の位置の両方より大きい。
//!
//! 数える範囲は、上の条件を満たす turn のうち新しい `UNREAD_RECENT_TURNS` 件まで。履歴が増えても 1 回の費用は
//! この件数で頭打ちになり (索引を新しい id から読んで打ち切る)、それより古い未読は数えない。
//!
//! 自動起動 (`turn_origin = wake`) の turn は数える (利用者が読む応答のため)。
//! 既読の位置を進めるのは `mark_seen` だけで、戻さない。端末が複数でも、遅れて届いた小さい位置は無視される。

use super::{CANCELLED_REASON, Memory, SessionRepository};
use crate::error::{Result, StorageError};
use chrono::{DateTime, Utc};

/// 未読を数える範囲 (数える条件を満たす新しい turn の件数)。これより古い未読は数えない。
pub const UNREAD_RECENT_TURNS: usize = 2000;

/// 未読のある会話 1 件。
#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct UnreadConversation {
    pub conversation_key: String,
    /// 未読の turn のうち一番新しい `interactions.id`。`mark_seen` にはこの値を渡す。
    pub interaction_id: i64,
    /// その turn の `completed` / `failed`。
    pub status: String,
    pub finished_at: Option<DateTime<Utc>>,
    /// 未読の turn の数。
    pub unread_turns: i64,
}

/// 委譲の子の turn か。PostgreSQL の生成列 `is_subagent` と同じ判定。
fn is_subagent(metadata: &serde_json::Value) -> bool {
    metadata["is_subagent"] == true || metadata["agent_origin"] == "subagent"
}

fn is_finished(status: &str) -> bool {
    matches!(status, "completed" | "failed")
}

impl Memory {
    /// 持ち主の基準を返す。まだ無ければ、いま採番済みの最大の id で作る。
    fn read_baseline(&mut self, owner: &str) -> i64 {
        let current = self.next_id;
        *self
            .read_baselines
            .entry(owner.to_owned())
            .or_insert(current)
    }
}

impl SessionRepository {
    /// 持ち主の基準 (これ以前の id は既読として数える)。まだ無ければ、いまの `max(interactions.id)` で作る。
    pub async fn read_baseline(&self, owner: &str) -> Result<i64> {
        if let Some(pool) = self.storage().postgres() {
            return baseline_pg(pool, owner).await;
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory.read_baseline(owner))
    }

    /// 未読のある会話。新しい順 (最新の未読の `id` の降順)。直近 `UNREAD_RECENT_TURNS` 件の turn の範囲で数える。
    pub async fn unread_conversations(&self, owner: &str) -> Result<Vec<UnreadConversation>> {
        self.unread_conversations_within(owner, UNREAD_RECENT_TURNS)
            .await
    }

    /// `unread_conversations` の、数える範囲 (新しい turn の件数) を指定する版。
    pub async fn unread_conversations_within(
        &self,
        owner: &str,
        recent_turns: usize,
    ) -> Result<Vec<UnreadConversation>> {
        if let Some(pool) = self.storage().postgres() {
            let baseline = baseline_pg(pool, owner).await?;
            // `recent` は索引 (api_key_name, id) を新しい方から読み、条件を満たす turn を件数ぶんで打ち切る。
            // 名前付きの prepared statement にしない: 繰り返すと PostgreSQL が汎用プランに切り替わり、持ち主の割合を
            // 見積もれず主キーの逆順走査を選んで、該当行の少ない持ち主で履歴全体を読むため。毎回、実際の値で計画させる。
            return Ok(sqlx::query_as(
                "WITH recent AS (
                     SELECT i.id, i.conversation_key, i.status, i.completed_at
                     FROM kotoyose.interactions i
                     WHERE i.api_key_name = $1 AND i.id > $2
                       AND i.deleted_at IS NULL AND i.conversation_key IS NOT NULL
                       AND i.status IN ('completed', 'failed') AND NOT i.is_subagent AND NOT i.is_side
                       AND i.source IS DISTINCT FROM 'import'
                       AND (i.status = 'completed' OR i.error_message IS DISTINCT FROM $3)
                       AND (i.status = 'completed'
                            OR COALESCE(i.metadata->>'auto_resume', '') NOT IN ('pending', 'done'))
                     ORDER BY i.id DESC
                     LIMIT $4)
                 SELECT r.conversation_key,
                        MAX(r.id) AS interaction_id,
                        (ARRAY_AGG(r.status ORDER BY r.id DESC))[1] AS status,
                        (ARRAY_AGG(r.completed_at ORDER BY r.id DESC))[1] AS finished_at,
                        COUNT(*) AS unread_turns
                 FROM recent r
                 LEFT JOIN kotoyose.session_reads s
                        ON s.owner = $1 AND s.conversation_key = r.conversation_key
                 WHERE r.id > COALESCE(s.seen_interaction_id, 0)
                 GROUP BY r.conversation_key
                 ORDER BY MAX(r.id) DESC, r.conversation_key",
            )
            .bind(owner)
            .bind(baseline)
            .bind(CANCELLED_REASON)
            .bind(i64::try_from(recent_turns).unwrap_or(i64::MAX))
            .persistent(false)
            .fetch_all(pool)
            .await?);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let baseline = memory.read_baseline(owner);
        // `interactions` は id の昇順。条件を満たす turn の新しい `recent_turns` 件だけを見る。
        let counted: Vec<_> = memory
            .interactions
            .iter()
            .filter(|row| {
                row.api_key_name.as_deref() == Some(owner)
                    && row.conversation_key.is_some()
                    && row.id > baseline
                    && row.deleted_at.is_none()
                    && is_finished(&row.status)
                    && !is_subagent(&row.metadata)
                    && !super::side::is_side(&row.metadata)
                    && row.source.as_deref() != Some("import")
                    && !(row.status == "failed"
                        && (row.error_message.as_deref() == Some(CANCELLED_REASON)
                            || matches!(
                                row.metadata["auto_resume"].as_str(),
                                Some("pending" | "done")
                            )))
            })
            .collect();
        let mut unread: Vec<UnreadConversation> = Vec::new();
        for row in &counted[counted.len().saturating_sub(recent_turns)..] {
            let key = row.conversation_key.as_deref().expect("filtered above");
            let seen = memory
                .reads
                .get(&(owner.to_owned(), key.to_owned()))
                .copied()
                .unwrap_or(0);
            if row.id <= seen {
                continue;
            }
            match unread.iter_mut().find(|u| u.conversation_key == key) {
                Some(entry) => {
                    entry.interaction_id = row.id;
                    entry.status.clone_from(&row.status);
                    entry.finished_at = row.completed_at;
                    entry.unread_turns += 1;
                }
                None => unread.push(UnreadConversation {
                    conversation_key: key.to_owned(),
                    interaction_id: row.id,
                    status: row.status.clone(),
                    finished_at: row.completed_at,
                    unread_turns: 1,
                }),
            }
        }
        unread.sort_by(|a, b| {
            b.interaction_id
                .cmp(&a.interaction_id)
                .then_with(|| a.conversation_key.cmp(&b.conversation_key))
        });
        Ok(unread)
    }

    /// 会話の既読の位置を `interaction_id` まで進める。戻さない。進めた後の位置を返し、
    /// その持ち主の削除されていない turn が会話に無ければ None。
    ///
    /// 位置は「`interaction_id` 以下で一番新しい、完了・失敗した turn の id」に丸める。
    /// 実行中の turn の id を渡されても、その turn の完了は未読のまま残る。
    /// 既存の位置より小さい値や、丸めた結果が無い (完了した turn がまだ無い) 値では位置は変わらない。
    pub async fn mark_seen(
        &self,
        owner: &str,
        key: &str,
        interaction_id: i64,
    ) -> Result<Option<i64>> {
        if let Some(pool) = self.storage().postgres() {
            // 導入時の基準を先に確定する (この呼び出しより前の turn を未読にしない)。
            baseline_pg(pool, owner).await?;
            let mut tx = pool.begin().await?;
            // 会話の削除と同じ錠を取り、削除の途中に孤児の行を作らない。
            super::session_queue::lock_queue(&mut tx, key).await?;
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM kotoyose.interactions
                                WHERE api_key_name=$1 AND conversation_key=$2 AND deleted_at IS NULL)",
            )
            .bind(owner)
            .bind(key)
            .fetch_one(&mut *tx)
            .await?;
            if !exists {
                return Ok(None);
            }
            let target: Option<i64> = sqlx::query_scalar(
                "SELECT MAX(id) FROM kotoyose.interactions
                 WHERE api_key_name=$1 AND conversation_key=$2 AND deleted_at IS NULL
                   AND status IN ('completed', 'failed') AND id <= $3",
            )
            .bind(owner)
            .bind(key)
            .bind(interaction_id)
            .fetch_one(&mut *tx)
            .await?;
            let seen: i64 = match target {
                Some(target) => {
                    sqlx::query_scalar(
                        "INSERT INTO kotoyose.session_reads (owner, conversation_key, seen_interaction_id)
                         VALUES ($1, $2, $3)
                         ON CONFLICT (owner, conversation_key) DO UPDATE
                         SET seen_interaction_id = GREATEST(session_reads.seen_interaction_id,
                                                            EXCLUDED.seen_interaction_id),
                             seen_at = now()
                         RETURNING seen_interaction_id",
                    )
                    .bind(owner)
                    .bind(key)
                    .bind(target)
                    .fetch_one(&mut *tx)
                    .await?
                }
                None => sqlx::query_scalar(
                    "SELECT COALESCE((SELECT seen_interaction_id FROM kotoyose.session_reads
                                      WHERE owner=$1 AND conversation_key=$2), 0)",
                )
                .bind(owner)
                .bind(key)
                .fetch_one(&mut *tx)
                .await?,
            };
            tx.commit().await?;
            return Ok(Some(seen));
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        memory.read_baseline(owner);
        let mine = |row: &&super::InteractionRecord| {
            row.api_key_name.as_deref() == Some(owner)
                && row.conversation_key.as_deref() == Some(key)
                && row.deleted_at.is_none()
        };
        if !memory.interactions.iter().any(|row| mine(&row)) {
            return Ok(None);
        }
        let target = memory
            .interactions
            .iter()
            .filter(mine)
            .filter(|row| is_finished(&row.status) && row.id <= interaction_id)
            .map(|row| row.id)
            .max();
        let seen = memory
            .reads
            .entry((owner.to_owned(), key.to_owned()))
            .or_insert(0);
        if let Some(target) = target {
            *seen = (*seen).max(target);
        }
        Ok(Some(*seen))
    }
}

/// 基準を読む。無ければその時点の `max(id)` で作る (同時に作られても 1 つに決まる)。
async fn baseline_pg(pool: &sqlx::PgPool, owner: &str) -> Result<i64> {
    const READ: &str = "SELECT interaction_id FROM kotoyose.session_read_baselines WHERE owner=$1";
    if let Some(baseline) = sqlx::query_scalar(READ)
        .bind(owner)
        .fetch_optional(pool)
        .await?
    {
        return Ok(baseline);
    }
    sqlx::query(
        "INSERT INTO kotoyose.session_read_baselines (owner, interaction_id)
         SELECT $1, COALESCE(MAX(id), 0) FROM kotoyose.interactions
         ON CONFLICT (owner) DO NOTHING",
    )
    .bind(owner)
    .execute(pool)
    .await?;
    Ok(sqlx::query_scalar(READ).bind(owner).fetch_one(pool).await?)
}
