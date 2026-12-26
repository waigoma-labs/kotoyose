//! 会話ごとの既読の位置 (`session_reads`) と、未読の導入時の基準 (`session_read_baselines`)。
//!
//! 未読の会話 = 持ち主 (`api_key_name`) が同じで、次をすべて満たす interactions 行を 1 件以上持つ会話。
//! - 削除されていない (`deleted_at IS NULL`)・`conversation_key` がある。
//! - `status` が `completed` か `failed` (実行中は数えない)。
//! - 委譲の子ではない: metadata の `agent_origin = "subagent"` か `is_subagent = true`
//!   (同じ式の生成列 `is_subagent`)。子の会話の完了は親の通知として届くので、ここでは数えない。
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

use super::{CANCELLED_REASON, SessionRepository};
use crate::error::Result;
use crate::sql::{scalar, sql};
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

impl SessionRepository {
    /// 持ち主の基準 (これ以前の id は既読として数える)。まだ無ければ、いまの `max(interactions.id)` で作る。
    pub async fn read_baseline(&self, owner: &str) -> Result<i64> {
        // 同時に作られても 1 つに決まる。
        const READ: &str =
            "SELECT interaction_id FROM kotoyose.session_read_baselines WHERE owner=$1";
        let db = self.pool.db();
        if let Some(baseline) = scalar(READ).bind(owner).optional(db).await? {
            return Ok(baseline);
        }
        sql(
            "INSERT INTO kotoyose.session_read_baselines (owner, interaction_id)
             SELECT $1, COALESCE(MAX(id), 0) FROM kotoyose.interactions WHERE true
             ON CONFLICT (owner) DO NOTHING",
        )
        .bind(owner)
        .execute(db)
        .await?;
        scalar(READ).bind(owner).one(db).await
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
        let baseline = self.read_baseline(owner).await?;
        // `recent` は索引 (api_key_name, id) を新しい方から読み、条件を満たす turn を件数ぶんで打ち切る。
        // 名前付きの prepared statement にしない: 繰り返すと PostgreSQL が汎用プランに切り替わり、持ち主の割合を
        // 見積もれず主キーの逆順走査を選んで、該当行の少ない持ち主で履歴全体を読むため。毎回、実際の値で計画させる。
        let dialect = self.pool.dialect();
        let first = |column| dialect.first(column, "r.id DESC");
        return sql(format!("WITH recent AS (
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
                        {status} AS status,
                        {finished_at} AS finished_at,
                        COUNT(*) AS unread_turns
                 FROM recent r
                 LEFT JOIN kotoyose.session_reads s
                        ON s.owner = $1 AND s.conversation_key = r.conversation_key
                 WHERE r.id > COALESCE(s.seen_interaction_id, 0)
                 GROUP BY r.conversation_key
                 ORDER BY MAX(r.id) DESC, r.conversation_key", status = first("r.status"), finished_at = first("r.completed_at")))
            .bind(owner)
            .bind(baseline)
            .bind(CANCELLED_REASON)
            .bind(i64::try_from(recent_turns).unwrap_or(i64::MAX))
            .planned_each_time()
            .all(self.pool.db())
            .await;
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
        // 導入時の基準を先に確定する (この呼び出しより前の turn を未読にしない)。
        self.read_baseline(owner).await?;
        let mut tx = self.pool.begin().await?;
        // 会話の削除と同じ錠を取り、削除の途中に孤児の行を作らない。
        super::session_queue::lock_queue(&mut tx, key).await?;
        let exists: bool = scalar(
                "SELECT EXISTS (SELECT 1 FROM kotoyose.interactions
                                WHERE api_key_name=$1 AND conversation_key=$2 AND deleted_at IS NULL)",
            )
            .bind(owner)
            .bind(key)
            .one(&mut tx)
            .await?;
        if !exists {
            return Ok(None);
        }
        let target: Option<i64> = scalar(
            "SELECT MAX(id) FROM kotoyose.interactions
                 WHERE api_key_name=$1 AND conversation_key=$2 AND deleted_at IS NULL
                   AND status IN ('completed', 'failed') AND id <= $3",
        )
        .bind(owner)
        .bind(key)
        .bind(interaction_id)
        .one(&mut tx)
        .await?;
        let seen: i64 = match target {
            Some(target) => scalar(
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
            .one(&mut tx)
            .await?,
            None => {
                scalar(
                    "SELECT COALESCE((SELECT seen_interaction_id FROM kotoyose.session_reads
                                      WHERE owner=$1 AND conversation_key=$2), 0)",
                )
                .bind(owner)
                .bind(key)
                .one(&mut tx)
                .await?
            }
        };
        tx.commit().await?;
        Ok(Some(seen))
    }
}
