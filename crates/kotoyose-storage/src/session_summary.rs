use super::{
    InteractionRecord, SessionRepository, SessionSelection, SessionSummary,
    session_backfill::{counts_in_totals, needs_summary},
    session_groups::{READ_ROWS, read_light_rows, read_rows, select_rows},
};
use crate::error::Result;
use kotoyose_domain::turn_summary::{SessionTotals, TotalsRow, TurnSummary, compute_totals};
use std::collections::HashMap;

/// 会話の一部だけを返すための指定。`limit` が None なら全件 (従来どおり)。
#[derive(Clone, Copy, Debug, Default)]
pub struct DetailPageRequest {
    pub limit: Option<usize>,
    /// このターンより前 (並べ替え済みの配列で手前) だけを返す。
    pub before: Option<i64>,
}

/// 選択条件に合うターンのうち 1 ページ分と、全体の件数・合計。
#[derive(Debug)]
pub struct SessionDetailPage {
    pub summary: SessionSummary,
    /// 古い順。
    pub turns: Vec<InteractionRecord>,
    pub has_older: bool,
    /// 次に `before` へ渡す値。返したターンのうち最も古い id。`has_older` が false なら None。
    pub older_cursor: Option<i64>,
    pub turn_total: usize,
    pub totals: SessionTotals,
    /// `has_older` のときだけ、会話の最初のターンの記録そのまま。
    pub first_turn: Option<InteractionRecord>,
}

#[derive(Debug)]
pub enum DetailPage {
    /// 選択条件に合うターンが無い。
    Empty,
    /// `before` が選択条件に合うターンの中に無い。
    UnknownCursor,
    Page(Box<SessionDetailPage>),
}

impl SessionRepository {
    /// 返す `turns` / `in_totals` / `totals` / `first_turn` / cursor は、1 つの時点の読み出しから作る。
    ///
    /// PostgreSQL では、先に埋め戻しを済ませてから、`REPEATABLE READ` の 1 トランザクションで読む。
    /// ページが会話の全行に収まるなら全列を 1 回だけ読み、そうでなければ本文を読まない軽い行で選択と合計を
    /// 求め、全列は返すページ (と `first_turn`) の分だけを同じスナップショットで読む。
    pub async fn session_detail_page(
        &self,
        key: &str,
        selection: SessionSelection<'_>,
        request: DetailPageRequest,
    ) -> Result<DetailPage> {
        let mut snapshot = None;
        let (mut rows, rows_are_full) = if let Some(pool) = self.pool.postgres() {
            let computed = self.backfill_conversation(key).await;
            let mut tx = pool.begin().await?;
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
                .execute(&mut *tx)
                .await?;
            let in_conversation: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM kotoyose.interactions WHERE conversation_key=$1 AND deleted_at IS NULL",
            )
            .bind(key)
            .fetch_one(&mut *tx)
            .await?;
            // 選択は会話の行の部分集合なので、`limit` が行数以上ならページは全行を含む。
            let everything = request.before.is_none()
                && request
                    .limit
                    .is_none_or(|limit| i64::try_from(limit).is_ok_and(|n| n >= in_conversation));
            let mut rows = if everything {
                select_rows(read_rows(&mut *tx, READ_ROWS, key).await?, key, &selection)
            } else {
                select_rows(read_light_rows(&mut *tx, key).await?, key, &selection)
            };
            for row in rows.iter_mut().filter(|row| needs_summary(row)) {
                if let Some(summary) = computed.get(&row.id) {
                    row.turn_summary = Some(summary.clone());
                }
            }
            snapshot = Some(tx);
            (rows, everything)
        } else {
            let mut rows = self.selected_rows(key, &selection).await?;
            self.backfill_summaries(key, &mut rows).await;
            (rows, true)
        };
        let end = match request.before {
            Some(before) => match rows.iter().position(|row| row.id == before) {
                Some(position) => position,
                None => return Ok(DetailPage::UnknownCursor),
            },
            None => rows.len(),
        };
        if rows.is_empty() {
            return Ok(DetailPage::Empty);
        }
        let summary = self.selection_summary(&rows, &selection).await?;
        let totals = compute_totals(rows.iter().filter(|row| counts_in_totals(row)).map(|row| {
            match &row.turn_summary {
                Some(summary) => TotalsRow::known(summary),
                None => TotalsRow::unknown(row.tokens_in, row.tokens_out),
            }
        }));
        let turn_total = rows.len();
        let start = request.limit.map_or(0, |limit| end.saturating_sub(limit));
        let has_older = start > 0;
        let older_cursor = has_older.then(|| rows[start].id);
        let first_id = has_older.then(|| rows[0].id);
        let page_ids: Vec<i64> = rows[start..end].iter().map(|row| row.id).collect();
        let mut picked: Vec<InteractionRecord> = rows.drain(start..end).collect();
        let mut first_turn = first_id.map(|_| rows.swap_remove(0));
        if let (false, Some(mut tx)) = (rows_are_full, snapshot) {
            // 軽い行の要約 (埋め戻し済み) を、全列の行へ載せ直す。
            let mut summaries: HashMap<i64, Option<TurnSummary>> = picked
                .iter()
                .chain(first_turn.iter())
                .map(|row| (row.id, row.turn_summary.clone()))
                .collect();
            let ids: Vec<i64> = page_ids.iter().copied().chain(first_id).collect();
            let mut full: Vec<InteractionRecord> = sqlx::query_as(
                "SELECT i.* FROM kotoyose.interactions i
                 WHERE id = ANY($1) AND deleted_at IS NULL ORDER BY received_at, id",
            )
            .bind(&ids)
            .fetch_all(&mut *tx)
            .await?;
            for row in &mut full {
                row.turn_summary = summaries.remove(&row.id).flatten();
            }
            first_turn = first_id.and_then(|id| {
                full.iter()
                    .position(|row| row.id == id)
                    .map(|at| full.remove(at))
            });
            picked = full;
        }
        Ok(DetailPage::Page(Box::new(SessionDetailPage {
            summary,
            turns: picked,
            has_older,
            older_cursor,
            turn_total,
            totals,
            first_turn,
        })))
    }
}
