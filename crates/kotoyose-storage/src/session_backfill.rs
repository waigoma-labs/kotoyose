//! 終了状態で `turn_summary` が無い (または古い) 行の、読み出し時の埋め戻し。
use super::{
    InteractionRecord, SessionRepository,
    session_metrics::{LIGHT_COLUMNS, light_from_row},
};
use crate::error::{Result, StorageError};
use crate::nul::scrub_nul_json_mut;
use kotoyose_domain::turn_summary::{SUMMARY_EVENT_KINDS, SUMMARY_VERSION, TurnSummary, summarize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

/// 1 回の SQL で読む・書く行数の上限。
const BACKFILL_CHUNK: usize = 500;

type EventsById = HashMap<i64, Vec<(String, Option<Value>)>>;
/// 会話ごとの同時実行の印。clone 間で共有する。
pub(super) type Gates = Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>;

/// 合計に入れるのは終了状態のターンだけ。進行中のターンは画面側がライブ値で足す。
pub fn counts_in_totals(row: &InteractionRecord) -> bool {
    row.status != "in_progress"
}

/// 終了状態で、要約が無いか、今の版より古い行。読み出し時に計算し直す。
pub(super) fn needs_summary(row: &InteractionRecord) -> bool {
    counts_in_totals(row)
        && row
            .turn_summary
            .as_ref()
            .is_none_or(|summary| summary.v < SUMMARY_VERSION)
}

/// `needs_summary` の SQL 版。PostgreSQL は `OR` の評価順を保証しないので `CASE` で分ける
/// (`v` が数値でない値で `::numeric` を評価させない)。
fn needs_summary_sql(column: &str, version: &str) -> String {
    format!(
        "CASE WHEN {column} IS NULL THEN true
              WHEN jsonb_typeof({column} -> 'v') = 'number' THEN ({column} ->> 'v')::numeric < {version}
              ELSE true END"
    )
}

/// 会話ごとの埋め戻しを 1 本にまとめる。リクエストが途中で捨てられても、drop で登録を消す。
struct Flight {
    gates: Gates,
    key: String,
    gate: Arc<tokio::sync::Mutex<()>>,
    held: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl Flight {
    fn enter(gates: &Gates, key: &str) -> Self {
        let gate = gates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(key.to_owned())
            .or_default()
            .clone();
        Self {
            gates: gates.clone(),
            key: key.to_owned(),
            gate,
            held: None,
        }
    }

    /// 先に走っている 1 本が終わるまで待つ。
    async fn acquire(&mut self) {
        self.held = Some(self.gate.clone().lock_owned().await);
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        self.held.take();
        let mut gates = self.gates.lock().unwrap_or_else(|e| e.into_inner());
        // 数えるのは map と自分だけ。待っている呼び出しが居れば、その呼び出しが後で消す。
        if Arc::strong_count(&self.gate) <= 2 {
            gates.remove(&self.key);
        }
    }
}

impl SessionRepository {
    /// PostgreSQL 用の事前パス。会話の中で埋め戻しが要る行だけを読み、計算して書き戻す。
    /// 詳細を読むスナップショットの前に済ませるので、返した要約は読み出しの行へ重ねて使う
    /// (書き戻しに失敗した行も、計算できた値は使える)。
    pub(super) async fn backfill_conversation(&self, key: &str) -> HashMap<i64, TurnSummary> {
        let Some(pool) = self.pool.postgres() else {
            return HashMap::new();
        };
        let query = format!(
            "SELECT {LIGHT_COLUMNS} FROM kotoyose.interactions
             WHERE conversation_key = $1 AND deleted_at IS NULL AND status <> 'in_progress'
               AND {}",
            needs_summary_sql("turn_summary", "$2")
        );
        let read = sqlx::query(&query)
            .bind(key)
            .bind(i32::try_from(SUMMARY_VERSION).unwrap_or(i32::MAX))
            .fetch_all(pool)
            .await;
        let mut rows = match read.map_err(crate::StorageError::from).and_then(|rows| {
            rows.iter()
                .map(|row| light_from_row(row).map_err(Into::into))
                .collect::<Result<Vec<InteractionRecord>>>()
        }) {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(%error, "could not list turns that need a summary");
                return HashMap::new();
            }
        };
        self.backfill_summaries(key, &mut rows).await;
        rows.into_iter()
            .filter_map(|row| row.turn_summary.map(|summary| (row.id, summary)))
            .filter(|(_, summary)| summary.v >= SUMMARY_VERSION)
            .collect()
    }

    /// 会話ごとに 1 本だけ走らせる。後から来た呼び出しは先の完了を待ち、書き戻された値を読み直して使う。
    pub(super) async fn backfill_summaries(&self, key: &str, rows: &mut [InteractionRecord]) {
        if !rows.iter().any(needs_summary) {
            return;
        }
        let mut flight = Flight::enter(&self.backfill_gates, key);
        flight.acquire().await;
        self.backfill_locked(rows).await;
    }

    async fn backfill_locked(&self, rows: &mut [InteractionRecord]) {
        // 先に走った 1 本が書き戻していれば、その値を使う。
        let waiting: Vec<i64> = rows
            .iter()
            .filter(|row| needs_summary(row))
            .map(|row| row.id)
            .collect();
        for chunk in waiting.chunks(BACKFILL_CHUNK) {
            match self.read_current_summaries(chunk).await {
                Ok(mut current) => {
                    for row in rows.iter_mut().filter(|row| chunk.contains(&row.id)) {
                        if let Some(summary) = current.remove(&row.id) {
                            row.turn_summary = Some(summary);
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "could not re-read turn summaries before backfill");
                }
            }
        }
        let missing: HashSet<i64> = rows
            .iter()
            .filter(|row| needs_summary(row))
            .map(|row| row.id)
            .collect();
        let ids: Vec<i64> = rows
            .iter()
            .map(|row| row.id)
            .filter(|id| missing.contains(id))
            .collect();
        for chunk in ids.chunks(BACKFILL_CHUNK) {
            let events = match self.read_summary_events(chunk).await {
                Ok(events) => events,
                Err(error) => {
                    // 読めなかった行は未知のまま残す (steps を 0 にしない)。
                    tracing::warn!(count = chunk.len(), %error, "could not read events to backfill turn summaries");
                    continue;
                }
            };
            let mut computed: Vec<(i64, TurnSummary)> = Vec::with_capacity(chunk.len());
            for row in rows.iter_mut().filter(|row| chunk.contains(&row.id)) {
                let summary = summarize(
                    row.tokens_in,
                    row.tokens_out,
                    &row.metadata,
                    events
                        .get(&row.id)
                        .into_iter()
                        .flatten()
                        .map(|(kind, payload)| (kind.as_str(), payload.as_ref())),
                );
                row.turn_summary = Some(summary.clone());
                computed.push((row.id, summary));
            }
            if let Err(error) = self.write_summaries(&computed).await {
                tracing::warn!(count = computed.len(), %error, "could not save backfilled turn summaries");
            }
        }
    }

    /// 今の版の要約を持つ行だけを返す。
    async fn read_current_summaries(&self, ids: &[i64]) -> Result<HashMap<i64, TurnSummary>> {
        let mut found = HashMap::new();
        if let Some(pool) = self.pool.postgres() {
            let rows: Vec<(i64, Option<Value>)> = sqlx::query_as(
                "SELECT id, turn_summary FROM kotoyose.interactions WHERE id = ANY($1)",
            )
            .bind(ids)
            .fetch_all(pool)
            .await?;
            for (id, value) in rows {
                if let Some(summary) = value
                    .and_then(|value| serde_json::from_value::<TurnSummary>(value).ok())
                    .filter(|summary| summary.v >= SUMMARY_VERSION)
                {
                    found.insert(id, summary);
                }
            }
            return Ok(found);
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        for &id in ids {
            if let Some(summary) = memory
                .interaction(id)
                .and_then(|row| row.turn_summary.clone())
                .filter(|summary| summary.v >= SUMMARY_VERSION)
            {
                found.insert(id, summary);
            }
        }
        Ok(found)
    }

    /// tool_call は件数だけ要るので、PostgreSQL では payload を読まない。
    async fn read_summary_events(&self, ids: &[i64]) -> Result<EventsById> {
        let mut by_id = EventsById::new();
        if let Some(pool) = self.pool.postgres() {
            let rows: Vec<(i64, String, Option<Value>)> = sqlx::query_as(
                "SELECT interaction_id, kind,
                        CASE WHEN kind = 'tool_call' THEN NULL ELSE payload END
                 FROM kotoyose.interaction_events
                 WHERE interaction_id = ANY($1) AND kind = ANY($2)
                 ORDER BY interaction_id, seq",
            )
            .bind(ids)
            .bind(SUMMARY_EVENT_KINDS)
            .fetch_all(pool)
            .await?;
            for (id, kind, payload) in rows {
                by_id.entry(id).or_default().push((kind, payload));
            }
            return Ok(by_id);
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        for &id in ids {
            let events: Vec<_> = memory
                .events_for(id)
                .filter(|event| SUMMARY_EVENT_KINDS.contains(&event.kind.as_str()))
                .map(|event| (event.kind.clone(), event.payload.clone()))
                .collect();
            by_id.insert(id, events);
        }
        Ok(by_id)
    }

    /// 今の版の要約がある行は上書きしない (完了処理が先に保存した値を優先する)。
    async fn write_summaries(&self, computed: &[(i64, TurnSummary)]) -> Result<()> {
        if let Some(pool) = self.pool.postgres() {
            let mut items: Vec<Value> = computed
                .iter()
                .map(|(id, summary)| Ok(json!({"id": id, "s": serde_json::to_value(summary)?})))
                .collect::<Result<_>>()?;
            items.iter_mut().for_each(scrub_nul_json_mut);
            let write = format!(
                "UPDATE kotoyose.interactions i SET turn_summary = v.s
                 FROM jsonb_to_recordset($1::jsonb) AS v(id bigint, s jsonb)
                 WHERE i.id = v.id AND i.status <> 'in_progress' AND {}",
                needs_summary_sql("i.turn_summary", "$2")
            );
            sqlx::query(&write)
                .bind(Value::Array(items))
                .bind(i32::try_from(SUMMARY_VERSION).unwrap_or(i32::MAX))
                .execute(pool)
                .await?;
            return Ok(());
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        for (id, summary) in computed {
            if let Some(row) = memory.interaction_mut(*id).filter(|row| needs_summary(row)) {
                row.turn_summary = Some(summary.clone());
            }
        }
        Ok(())
    }
}
