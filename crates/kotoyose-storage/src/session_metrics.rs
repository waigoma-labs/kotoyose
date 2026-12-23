use super::{InteractionRecord, SessionRepository};
use crate::error::{Result, StorageError};
use chrono::{DateTime, Utc};
use kotoyose_domain::{
    RateSource, TurnEvent,
    turn_metrics::{TurnMetrics, compute},
    turn_summary::{SUMMARY_EVENT_KINDS, TurnSummary, summarize},
};
use serde::Deserialize;
use serde_json::Value;
use sqlx::{Row, postgres::PgRow};

const METRIC_EVENT_KINDS: &[&str] = &["text_delta", "thinking_delta", "tool_call", "usage"];
/// 指標と要約の両方に必要なイベントを 1 回で読むための和集合。
const COMPLETION_EVENT_KINDS: &[&str] = METRIC_EVENT_KINDS;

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
                row.try_get::<Option<&str>, _>("gen_source")?
                    .and_then(RateSource::parse),
            )),
            turn_summary: parse_summary(row.try_get("turn_summary")?),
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

/// 形式が合わない値は未計算として扱い、行の読み出し自体は失敗させない。
fn parse_summary(value: Option<Value>) -> Option<TurnSummary> {
    value.and_then(|value| serde_json::from_value(value).ok())
}

/// 会話詳細の選択と合計に要る列だけを読む (`SELECT` は `LIGHT_COLUMNS`)。
/// 本文は `response` を読まず、`prompt` はタイトル用に先頭だけにする。
pub(super) fn light_from_row(row: &PgRow) -> std::result::Result<InteractionRecord, sqlx::Error> {
    Ok(InteractionRecord {
        id: row.try_get("id")?,
        conversation_key: row.try_get("conversation_key")?,
        claude_session_id: row.try_get("claude_session_id")?,
        runtime_session_id: row.try_get("runtime_session_id")?,
        provider: row.try_get("provider")?,
        model: row.try_get("model")?,
        source: row.try_get("source")?,
        api_key_name: row.try_get("api_key_name")?,
        received_at: row.try_get("received_at")?,
        deleted_at: row.try_get("deleted_at")?,
        tokens_in: row.try_get("tokens_in")?,
        tokens_out: row.try_get("tokens_out")?,
        status: row.try_get("status")?,
        turn_summary: parse_summary(row.try_get("turn_summary")?),
        prompt: row.try_get("prompt")?,
        metadata: row.try_get("metadata")?,
        ..Default::default()
    })
}

/// 軽い読み出しの列。`select_rows` / `summarize_rows` / 合計がこの行を読む。ここに無い列を、それらの関数から
/// 参照してはいけない (参照するなら、この一覧と `light_from_row` に足す)。タイトルの「最初の空でない行」に足りる長さだけ prompt を読む。
pub(super) const LIGHT_COLUMNS: &str = "id, conversation_key, claude_session_id, runtime_session_id, provider, model, source, api_key_name, received_at, deleted_at, tokens_in, tokens_out, status, turn_summary, metadata, LEFT(prompt, 4000) AS prompt";

fn available_metrics(metrics: TurnMetrics) -> Option<TurnMetrics> {
    (metrics.ttft_ms.is_some() || metrics.gen_ms.is_some() || metrics.tokens.is_some())
        .then_some(metrics)
}

/// 終了時に保存する指標と要約。読み込みに失敗した側は None のまま保存し、要約は後で埋め戻す。
#[derive(Default)]
pub(super) struct CompletedTurn {
    pub metrics: Option<TurnMetrics>,
    pub summary: Option<TurnSummary>,
}

type EventRead = (DateTime<Utc>, String, Option<Value>);
type TurnHeader = (DateTime<Utc>, Option<i32>, Option<i32>, Value);

struct TurnRead {
    received_at: DateTime<Utc>,
    tokens_in: Option<i32>,
    tokens_out: Option<i32>,
    metadata: Value,
    events: Vec<EventRead>,
}

impl TurnRead {
    fn metrics(&self) -> Result<Option<TurnMetrics>> {
        let events = self
            .events
            .iter()
            .filter(|(_, kind, _)| METRIC_EVENT_KINDS.contains(&kind.as_str()))
            .filter_map(|(ts, _, payload)| {
                let offset = (*ts - self.received_at).num_microseconds()?;
                Some(TurnEvent::deserialize(payload.as_ref()?).map(|event| (offset, event)))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(available_metrics(compute(events)))
    }

    /// `tokens` は保存しようとしている値。None なら行にある値を使う。
    fn summary(&self, tokens: Option<(Option<i32>, Option<i32>)>) -> TurnSummary {
        let (tokens_in, tokens_out) = tokens.unwrap_or((self.tokens_in, self.tokens_out));
        summarize(
            tokens_in,
            tokens_out,
            &self.metadata,
            self.events
                .iter()
                .map(|(_, kind, payload)| (kind.as_str(), payload.as_ref())),
        )
    }
}

impl SessionRepository {
    /// 終了する 1 件の指標と要約を、同じイベント読み込みから求める。
    /// `want_metrics` が false の経路 (`record_completed` など) では指標を計算せず、要約だけを返す。
    pub(super) async fn completed_turn(
        &self,
        id: i64,
        tokens: Option<(Option<i32>, Option<i32>)>,
        want_metrics: bool,
    ) -> CompletedTurn {
        let kinds = if want_metrics {
            COMPLETION_EVENT_KINDS
        } else {
            SUMMARY_EVENT_KINDS
        };
        let read = match self.read_turn(id, kinds).await {
            Ok(Some(read)) => read,
            Ok(None) => return CompletedTurn::default(),
            Err(error) => {
                tracing::warn!(interaction_id = id, %error, "could not read turn events");
                return CompletedTurn::default();
            }
        };
        let metrics = if want_metrics {
            read.metrics().unwrap_or_else(|error| {
                tracing::warn!(interaction_id = id, %error, "could not compute turn metrics");
                None
            })
        } else {
            None
        };
        CompletedTurn {
            metrics,
            summary: Some(read.summary(tokens)),
        }
    }

    async fn read_turn(&self, id: i64, kinds: &[&str]) -> Result<Option<TurnRead>> {
        if let Some(pool) = self.pool.postgres() {
            let row: Option<TurnHeader> = sqlx::query_as(
                "SELECT received_at, tokens_in, tokens_out, metadata
                 FROM kotoyose.interactions WHERE id = $1",
            )
            .bind(id)
            .fetch_optional(pool)
            .await?;
            let Some((received_at, tokens_in, tokens_out, metadata)) = row else {
                return Ok(None);
            };
            let events = sqlx::query_as(
                "SELECT ts, kind, payload FROM kotoyose.interaction_events
                 WHERE interaction_id = $1 AND kind = ANY($2) ORDER BY seq",
            )
            .bind(id)
            .bind(kinds)
            .fetch_all(pool)
            .await?;
            return Ok(Some(TurnRead {
                received_at,
                tokens_in,
                tokens_out,
                metadata,
                events,
            }));
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let Some(record) = memory.interaction(id) else {
            return Ok(None);
        };
        Ok(Some(TurnRead {
            received_at: record.received_at,
            tokens_in: record.tokens_in,
            tokens_out: record.tokens_out,
            metadata: record.metadata.clone(),
            events: memory
                .events_for(id)
                .filter(|event| kinds.contains(&event.kind.as_str()))
                .map(|event| (event.ts, event.kind.clone(), event.payload.clone()))
                .collect(),
        }))
    }
}
