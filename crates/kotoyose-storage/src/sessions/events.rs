use super::{InteractionEventRow, Memory, Result, SessionRepository, StorageError};
use crate::nul::{scrub_nul_json_opt, scrub_nul_opt, scrub_nul_string};
use std::collections::HashSet;

impl InteractionEventRow {
    /// 書く前に NUL を置き換える。道具の出力 (`summary` と `payload`) に混ざりうる。
    fn scrub_nul(&mut self) {
        scrub_nul_string(&mut self.kind);
        scrub_nul_opt(&mut self.tool_name);
        scrub_nul_opt(&mut self.summary);
        scrub_nul_json_opt(&mut self.payload);
    }
}

impl Memory {
    pub(super) fn events_for(&self, id: i64) -> impl Iterator<Item = &InteractionEventRow> {
        self.events
            .range((id, i32::MIN)..=(id, i32::MAX))
            .map(|(_, row)| row)
    }

    fn check_events(&self, id: i64, rows: &[InteractionEventRow]) -> Result<()> {
        let mut seen = HashSet::new();
        if self.interaction(id).is_none()
            || rows.iter().any(|r| {
                self.events.contains_key(&(id, r.seq)) || (rows.len() > 1 && !seen.insert(r.seq))
            })
        {
            return Err(StorageError::Invalid(
                "invalid event reference or duplicate sequence",
            ));
        }
        Ok(())
    }

    fn insert_event(&mut self, mut row: InteractionEventRow) -> i64 {
        self.next_event += 1;
        row.id = self.next_event;
        self.events.insert((row.interaction_id, row.seq), row);
        self.next_event
    }
}

impl SessionRepository {
    /// 同じターンのイベントを一括保存する。成功時はバッファの容量を残して空にする。
    pub async fn append_events(&self, id: i64, rows: &mut Vec<InteractionEventRow>) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        rows.iter_mut().for_each(InteractionEventRow::scrub_nul);
        if let Some(pool) = self.pool.postgres() {
            for chunk in rows.chunks(1000) {
                let mut query = sqlx::QueryBuilder::new(
                    "INSERT INTO kotoyose.interaction_events(interaction_id,seq,ts,kind,tool_name,summary,payload) ",
                );
                query.push_values(chunk.iter(), |mut values, row| {
                    values
                        .push_bind(id)
                        .push_bind(row.seq)
                        .push_bind(row.ts)
                        .push_bind(&row.kind)
                        .push_bind(&row.tool_name)
                        .push_bind(&row.summary)
                        .push_bind(&row.payload);
                });
                query.build().execute(pool).await?;
            }
            rows.clear();
        } else {
            let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
            memory.check_events(id, rows)?;
            for row in rows.drain(..) {
                memory.insert_event(InteractionEventRow {
                    interaction_id: id,
                    ..row
                });
            }
        }
        Ok(())
    }

    pub async fn append_event(&self, mut event: InteractionEventRow) -> Result<i64> {
        event.scrub_nul();
        if let Some(pool) = self.pool.postgres() {
            Ok(sqlx::query_scalar("INSERT INTO kotoyose.interaction_events(interaction_id,seq,ts,kind,tool_name,summary,payload) VALUES($1,$2,$3,$4,$5,$6,$7) RETURNING id").bind(event.interaction_id).bind(event.seq).bind(event.ts).bind(event.kind).bind(event.tool_name).bind(event.summary).bind(event.payload).fetch_one(pool).await?)
        } else {
            let id = event.interaction_id;
            let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
            memory.check_events(id, std::slice::from_ref(&event))?;
            Ok(memory.insert_event(event))
        }
    }

    /// 管理画面の差分取得。存在しないターンと、新着イベントがないターンを区別する。
    pub async fn visible_events_after(
        &self,
        id: i64,
        after: i64,
    ) -> Result<Option<Vec<InteractionEventRow>>> {
        if let Some(pool) = self.pool.postgres() {
            let rows: Vec<InteractionEventRow> = sqlx::query_as(
                "SELECT e.* FROM kotoyose.interaction_events e
                 JOIN kotoyose.interactions i ON i.id = e.interaction_id
                 WHERE i.id = $1 AND i.deleted_at IS NULL AND e.seq > $2::bigint
                 ORDER BY e.seq",
            )
            .bind(id)
            .bind(after)
            .fetch_all(pool)
            .await?;
            if rows.is_empty() {
                let visible: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM kotoyose.interactions WHERE id=$1 AND deleted_at IS NULL)"
                ).bind(id).fetch_one(pool).await?;
                if !visible {
                    return Ok(None);
                }
            }
            return Ok(Some(rows));
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        if memory
            .interaction(id)
            .is_none_or(|row| row.deleted_at.is_some())
        {
            return Ok(None);
        }
        if after >= i64::from(i32::MAX) {
            return Ok(Some(Vec::new()));
        }
        let start = (after + 1).max(i64::from(i32::MIN)) as i32;
        let rows = memory
            .events
            .range((id, start)..=(id, i32::MAX))
            .map(|(_, row)| row.clone())
            .collect();
        Ok(Some(rows))
    }

    pub async fn list_events(&self, id: i64) -> Result<Vec<InteractionEventRow>> {
        if let Some(pool) = self.pool.postgres() {
            Ok(sqlx::query_as(
                "SELECT * FROM kotoyose.interaction_events WHERE interaction_id=$1 ORDER BY seq",
            )
            .bind(id)
            .fetch_all(pool)
            .await?)
        } else {
            let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
            Ok(memory.events_for(id).cloned().collect())
        }
    }
}
