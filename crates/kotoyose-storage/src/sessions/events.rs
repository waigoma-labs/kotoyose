use super::{InteractionEventRow, Result, SessionRepository};
use crate::nul::{scrub_nul_json_opt, scrub_nul_opt, scrub_nul_string};
use crate::sql::{scalar, sql, values_list};

impl InteractionEventRow {
    /// 書く前に NUL を置き換える。道具の出力 (`summary` と `payload`) に混ざりうる。
    fn scrub_nul(&mut self) {
        scrub_nul_string(&mut self.kind);
        scrub_nul_opt(&mut self.tool_name);
        scrub_nul_opt(&mut self.summary);
        scrub_nul_json_opt(&mut self.payload);
    }
}

impl SessionRepository {
    /// 同じターンのイベントを一括保存する。成功時はバッファの容量を残して空にする。
    pub async fn append_events(&self, id: i64, rows: &mut Vec<InteractionEventRow>) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        rows.iter_mut().for_each(InteractionEventRow::scrub_nul);

        for chunk in rows.chunks(1000) {
            let mut insert = sql(format!(
                "INSERT INTO kotoyose.interaction_events(interaction_id,seq,ts,kind,tool_name,summary,payload)
                 VALUES {}",
                values_list(chunk.len(), 7)
            ));
            for row in chunk {
                insert = insert
                    .bind(id)
                    .bind(row.seq)
                    .bind(row.ts)
                    .bind(&row.kind)
                    .bind(&row.tool_name)
                    .bind(&row.summary)
                    .bind(row.payload.as_ref());
            }
            insert.execute(self.pool.db()).await?;
        }
        rows.clear();

        Ok(())
    }

    pub async fn append_event(&self, mut event: InteractionEventRow) -> Result<i64> {
        event.scrub_nul();

        scalar("INSERT INTO kotoyose.interaction_events(interaction_id,seq,ts,kind,tool_name,summary,payload) VALUES($1,$2,$3,$4,$5,$6,$7) RETURNING id").bind(event.interaction_id).bind(event.seq).bind(event.ts).bind(event.kind).bind(event.tool_name).bind(event.summary).bind(event.payload).one(self.pool.db()).await
    }

    /// 管理画面の差分取得。存在しないターンと、新着イベントがないターンを区別する。
    pub async fn visible_events_after(
        &self,
        id: i64,
        after: i64,
    ) -> Result<Option<Vec<InteractionEventRow>>> {
        let rows: Vec<InteractionEventRow> = sql("SELECT e.* FROM kotoyose.interaction_events e
                 JOIN kotoyose.interactions i ON i.id = e.interaction_id
                 WHERE i.id = $1 AND i.deleted_at IS NULL AND e.seq > $2::bigint
                 ORDER BY e.seq")
        .bind(id)
        .bind(after)
        .all(self.pool.db())
        .await?;
        if rows.is_empty() {
            let visible: bool = scalar(
                    "SELECT EXISTS(SELECT 1 FROM kotoyose.interactions WHERE id=$1 AND deleted_at IS NULL)"
                ).bind(id).one(self.pool.db()).await?;
            if !visible {
                return Ok(None);
            }
        }
        Ok(Some(rows))
    }

    pub async fn list_events(&self, id: i64) -> Result<Vec<InteractionEventRow>> {
        sql("SELECT * FROM kotoyose.interaction_events WHERE interaction_id=$1 ORDER BY seq")
            .bind(id)
            .all(self.pool.db())
            .await
    }
}
