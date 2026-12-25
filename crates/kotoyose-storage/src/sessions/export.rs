//! 会話履歴のエクスポート。表示対象を絞ってから完了時刻と ID でページを区切る。
use super::{InteractionRecord, Result, SessionRepository, SessionSubagents, StorageError};
use chrono::{DateTime, Utc};

const MAX_PAGE: usize = 100;

pub struct InteractionExportPage {
    pub items: Vec<InteractionRecord>,
    pub has_more: bool,
}

impl SessionRepository {
    /// 完了時刻と id の昇順で cursor を排他的に適用する。最大 100 行、scope=None は匿名行。
    pub async fn export_interactions(
        &self,
        cursor: Option<(DateTime<Utc>, i64)>,
        limit: usize,
        scope: Option<&str>,
    ) -> Result<Vec<InteractionRecord>> {
        Ok(self
            .export_page(cursor, limit, scope, SessionSubagents::Include)
            .await?
            .items)
    }

    /// 最大件数を指定したときも次の 1 件の有無を調べる。
    pub async fn export_page(
        &self,
        cursor: Option<(DateTime<Utc>, i64)>,
        limit: usize,
        scope: Option<&str>,
        subagents: SessionSubagents,
    ) -> Result<InteractionExportPage> {
        let limit = limit.min(MAX_PAGE);
        if let Some(pool) = self.pool.postgres() {
            let (time, id) = cursor.map(|(t, i)| (Some(t), i)).unwrap_or((None, 0));
            let mut items = sqlx::query_as(
                "SELECT i.* FROM kotoyose.interactions i
                 WHERE deleted_at IS NULL AND completed_at IS NOT NULL
                   AND api_key_name IS NOT DISTINCT FROM $1
                   AND ($2::timestamptz IS NULL OR (completed_at, id) > ($2, $3))
                   AND ($4 OR NOT is_subagent) AND NOT is_side
                 ORDER BY completed_at, id LIMIT $5",
            )
            .bind(scope)
            .bind(time)
            .bind(id)
            .bind(matches!(subagents, SessionSubagents::Include))
            .bind((limit + 1) as i64)
            .fetch_all(pool)
            .await?;
            let has_more = items.len() > limit;
            items.truncate(limit);
            return Ok(InteractionExportPage { items, has_more });
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let mut rows: Vec<_> = memory
            .interactions
            .iter()
            .filter(|r| {
                r.deleted_at.is_none()
                    && r.api_key_name.as_deref() == scope
                    && r.completed_at
                        .is_some_and(|t| cursor.is_none_or(|c| (t, r.id) > c))
                    && subagents.includes(r)
                    && !super::side::is_side(&r.metadata)
            })
            .collect();
        let key = |r: &&InteractionRecord| (r.completed_at, r.id);
        let has_more = rows.len() > limit;
        if has_more {
            rows.select_nth_unstable_by_key(limit, key);
            rows.truncate(limit);
        }
        rows.sort_unstable_by_key(key);
        Ok(InteractionExportPage {
            items: rows.into_iter().cloned().collect(),
            has_more,
        })
    }
}
