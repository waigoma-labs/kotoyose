use super::{InteractionRecord, SessionRepository};
use crate::error::{Result, StorageError};
use chrono::{DateTime, Utc};
use kotoyose_domain::turn_metrics::{TurnMetrics, compute};
use serde_json::Value;
use sqlx::{Row, postgres::PgRow};

const METRIC_EVENT_KINDS: &[&str] = &["text_delta", "thinking_delta", "tool_call", "usage"];

// SQL の各列を直接読む。履歴本文を JSON に変換してから再度解析する必要はない。
impl sqlx::FromRow<'_, PgRow> for InteractionRecord {
    fn from_row(row: &PgRow) -> std::result::Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            request_id: row.try_get("request_id")?,
            conversation_key: row.try_get("conversation_key")?,
            claude_session_id: row.try_get("claude_session_id")?,
            runtime_session_id: row.try_get("runtime_session_id")?,
            runtime_turn_ref: row.try_get("runtime_turn_ref")?,
            provider: row.try_get("provider")?,
            model: row.try_get("model")?,
            source: row.try_get("source")?,
            api_key_name: row.try_get("api_key_name")?,
            received_at: row.try_get("received_at")?,
            completed_at: row.try_get("completed_at")?,
            deleted_at: row.try_get("deleted_at")?,
            duration_ms: row.try_get("duration_ms")?,
            metrics: available_metrics(TurnMetrics::new(
                row.try_get("ttft_ms")?,
                row.try_get("gen_ms")?,
                row.try_get("gen_tokens")?,
                row.try_get("gen_tokens_estimated")?,
            )),
            prompt: row.try_get("prompt")?,
            response: row.try_get("response")?,
            prompt_chars: row.try_get("prompt_chars")?,
            response_chars: row.try_get("response_chars")?,
            tokens_in: row.try_get("tokens_in")?,
            tokens_out: row.try_get("tokens_out")?,
            tokens_source: row.try_get("tokens_source")?,
            streamed: row.try_get("streamed")?,
            session_event: row.try_get("session_event")?,
            status: row.try_get("status")?,
            error_message: row.try_get("error_message")?,
            metadata: row.try_get("metadata")?,
        })
    }
}

fn available_metrics(metrics: TurnMetrics) -> Option<TurnMetrics> {
    (metrics.ttft_ms.is_some() || metrics.gen_ms.is_some() || metrics.tokens.is_some())
        .then_some(metrics)
}

type MetricEventRow = (DateTime<Utc>, DateTime<Utc>, Option<Value>);

impl SessionRepository {
    pub(super) async fn completed_metrics(&self, id: i64) -> Option<TurnMetrics> {
        match self.read_metrics(id).await {
            Ok(metrics) => metrics,
            Err(error) => {
                tracing::warn!(interaction_id = id, %error, "could not compute turn metrics");
                None
            }
        }
    }

    async fn read_metrics(&self, id: i64) -> Result<Option<TurnMetrics>> {
        let rows: Vec<MetricEventRow> = if let Some(pool) = self.pool.postgres() {
            sqlx::query_as(
                "SELECT i.received_at, e.ts, e.payload
                 FROM kotoyose.interactions i
                 JOIN kotoyose.interaction_events e ON e.interaction_id = i.id
                 WHERE i.id = $1 AND e.kind = ANY($2)
                 ORDER BY e.seq",
            )
            .bind(id)
            .bind(METRIC_EVENT_KINDS)
            .fetch_all(pool)
            .await?
        } else {
            let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
            let Some(record) = memory.interaction(id) else {
                return Ok(None);
            };
            memory
                .events_for(id)
                .filter(|event| METRIC_EVENT_KINDS.contains(&event.kind.as_str()))
                .map(|event| (record.received_at, event.ts, event.payload.clone()))
                .collect()
        };
        let events = rows
            .into_iter()
            .filter_map(|(received_at, ts, payload)| {
                let offset = (ts - received_at).num_microseconds()?;
                Some(serde_json::from_value(payload?).map(|event| (offset, event)))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(available_metrics(compute(events)))
    }
}
