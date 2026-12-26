use super::SessionRepository;
use super::session_metrics::CompletedTurn;
use crate::error::{Result, StorageError};
use crate::nul::{scrub_nul, scrub_nul_serialized};
use crate::sql::{scalar, sql};
use chrono::{DateTime, Utc};
use kotoyose_domain::{turn_metrics::TurnMetrics, turn_summary::TurnSummary};

/// 再起動時に未終了の interaction へ記録する理由。
pub const RESTART_REASON: &str = "server restarted during turn";
/// 利用者が止めた turn の `error_message`。`status` は `failed` で残り、未読には数えない
/// (再起動で打ち切られた `RESTART_REASON` は、対応が要るので数える)。
pub const CANCELLED_REASON: &str = "turn cancelled";

#[derive(Clone, Copy)]
enum FailureScope {
    ById,
    InProgress,
}

/// CLI が完了時に返した再開 ID とターン位置。
#[derive(Default)]
pub struct RuntimeCompletion<'a> {
    pub session_id: Option<&'a str>,
    pub turn_ref: Option<&'a str>,
}

impl SessionRepository {
    pub async fn record_completed(
        &self,
        id: i64,
        response: &str,
        tokens_in: Option<i32>,
        tokens_out: Option<i32>,
    ) -> Result<bool> {
        self.record_completed_with_runtime(id, response, tokens_in, tokens_out, None)
            .await
    }

    pub async fn record_completed_with_runtime(
        &self,
        id: i64,
        response: &str,
        tokens_in: Option<i32>,
        tokens_out: Option<i32>,
        runtime_session_id: Option<&str>,
    ) -> Result<bool> {
        // 指標は計算しないが、要約はどの完了経路でも保存する。
        let done = self
            .completed_turn(id, Some((tokens_in, tokens_out)), false)
            .await;
        self.save_completion(
            id,
            response,
            tokens_in,
            tokens_out,
            RuntimeCompletion {
                session_id: runtime_session_id,
                turn_ref: None,
            },
            &CompletedTurn {
                metrics: None,
                summary: done.summary,
            },
        )
        .await
    }

    /// ライブターンの終了を記録し、保存した指標を返す。
    pub async fn record_live_completion(
        &self,
        id: i64,
        response: &str,
        tokens_in: Option<i32>,
        tokens_out: Option<i32>,
        runtime_session_id: Option<&str>,
    ) -> Result<Option<TurnMetrics>> {
        self.record_live_completion_with_reference(
            id,
            response,
            tokens_in,
            tokens_out,
            RuntimeCompletion {
                session_id: runtime_session_id,
                turn_ref: None,
            },
        )
        .await
    }

    /// CLI のセッション ID とターン参照を完了行にまとめて保存する。
    pub async fn record_live_completion_with_reference(
        &self,
        id: i64,
        response: &str,
        tokens_in: Option<i32>,
        tokens_out: Option<i32>,
        runtime: RuntimeCompletion<'_>,
    ) -> Result<Option<TurnMetrics>> {
        let done = self
            .completed_turn(id, Some((tokens_in, tokens_out)), true)
            .await;
        let saved = self
            .save_completion(id, response, tokens_in, tokens_out, runtime, &done)
            .await?;
        Ok(done.metrics.filter(|_| saved))
    }

    async fn save_completion(
        &self,
        id: i64,
        response: &str,
        tokens_in: Option<i32>,
        tokens_out: Option<i32>,
        RuntimeCompletion {
            session_id: runtime_session_id,
            turn_ref: runtime_turn_ref,
        }: RuntimeCompletion<'_>,
        done: &CompletedTurn,
    ) -> Result<bool> {
        let response = &*scrub_nul(response);
        let runtime_session_id = runtime_session_id.map(scrub_nul);
        let runtime_session_id = runtime_session_id.as_deref();
        let runtime_turn_ref = runtime_turn_ref.map(scrub_nul);
        let runtime_turn_ref = runtime_turn_ref.as_deref();
        let (metrics, summary) = (done.metrics.as_ref(), done.summary.as_ref());
        let chars: i32 = response
            .chars()
            .count()
            .try_into()
            .map_err(|_| StorageError::Invalid("response too long"))?;
        let finished_at = Utc::now();

        let updated = sql(format!(
            "UPDATE kotoyose.interactions
             SET status='completed', response=$2, response_chars=$3, tokens_in=$4, tokens_out=$5,
                 runtime_session_id=COALESCE($6,runtime_session_id), completed_at=$7,
                 duration_ms={}, ttft_ms=$8, gen_ms=$9, gen_tokens=$10, gen_tokens_estimated=$11,
                 runtime_turn_ref=COALESCE($12,runtime_turn_ref), turn_summary=$13, gen_source=$14
             WHERE id=$1",
            self.pool.dialect().elapsed_ms("received_at", "$7")
        ))
        .bind(id)
        .bind(response)
        .bind(chars)
        .bind(tokens_in)
        .bind(tokens_out)
        .bind(runtime_session_id)
        .bind(finished_at)
        .bind(metrics.and_then(|m| m.ttft_ms))
        .bind(metrics.and_then(|m| m.gen_ms))
        .bind(metrics.and_then(|m| m.tokens))
        .bind(metrics.and_then(|m| m.estimated))
        .bind(runtime_turn_ref)
        .bind(summary.map(scrub_nul_serialized).transpose()?)
        .bind(
            metrics
                .and_then(|m| m.gen_source)
                .map(|source| source.as_str()),
        )
        .execute(self.pool.db())
        .await?;
        Ok(updated > 0)
    }

    pub async fn record_failed(&self, id: i64, message: &str) -> Result<bool> {
        let done = self.completed_turn(id, None, true).await;
        self.save_failure(
            id,
            message,
            Utc::now(),
            done.metrics.as_ref(),
            done.summary.as_ref(),
            FailureScope::ById,
        )
        .await
    }

    /// ライブターンの失敗を呼び出し側が取得した終端時刻で記録する。
    pub async fn record_failed_at(
        &self,
        id: i64,
        message: &str,
        finished_at: DateTime<Utc>,
    ) -> Result<Option<TurnMetrics>> {
        let done = self.completed_turn(id, None, true).await;
        let saved = self
            .save_failure(
                id,
                message,
                finished_at,
                done.metrics.as_ref(),
                done.summary.as_ref(),
                FailureScope::ById,
            )
            .await?;
        Ok(done.metrics.filter(|_| saved))
    }

    async fn save_failure(
        &self,
        id: i64,
        message: &str,
        finished_at: DateTime<Utc>,
        metrics: Option<&TurnMetrics>,
        summary: Option<&TurnSummary>,
        scope: FailureScope,
    ) -> Result<bool> {
        let message = &*scrub_nul(message);

        let predicate = match scope {
            FailureScope::ById => "id=$1",
            FailureScope::InProgress => "id=$1 AND status='in_progress'",
        };
        let query = format!(
                "UPDATE kotoyose.interactions SET status='failed',error_message=$2,completed_at=$3,
                 ttft_ms=$4,gen_ms=$5,gen_tokens=$6,gen_tokens_estimated=$7,turn_summary=$8,gen_source=$9 WHERE {predicate}"
            );
        return Ok(sql(&query)
            .bind(id)
            .bind(message)
            .bind(finished_at)
            .bind(metrics.and_then(|m| m.ttft_ms))
            .bind(metrics.and_then(|m| m.gen_ms))
            .bind(metrics.and_then(|m| m.tokens))
            .bind(metrics.and_then(|m| m.estimated))
            .bind(summary.map(scrub_nul_serialized).transpose()?)
            .bind(
                metrics
                    .and_then(|m| m.gen_source)
                    .map(|source| source.as_str()),
            )
            .execute(self.pool.db())
            .await?
            > 0);
    }

    /// `started_before` より前に受け付けた処理中の履歴を失敗にし、更新件数を返す。
    pub async fn fail_stale_in_progress(
        &self,
        started_before: DateTime<Utc>,
        reason: &str,
    ) -> Result<u64> {
        let ids: Vec<i64> = {
            scalar(
                "SELECT id FROM kotoyose.interactions WHERE status='in_progress' AND received_at < $1"
            )
            .bind(started_before)
            .all(self.pool.db())
            .await?
        };
        let now = Utc::now();
        let mut count = 0;
        for id in ids {
            // 失敗にする前に印を付ける (途中で落ちても、次の起動が同じ行を処理し直す)。
            if reason == RESTART_REASON {
                self.mark_stopped_by_restart(id).await?;
            }
            let done = self.completed_turn(id, None, true).await;
            count += u64::from(
                self.save_failure(
                    id,
                    reason,
                    now,
                    done.metrics.as_ref(),
                    done.summary.as_ref(),
                    FailureScope::InProgress,
                )
                .await?,
            );
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InteractionRecord, StoragePool};
    use serde_json::json;

    /// 要約の `context_breakdown` に NUL が入っても、完了・失敗のどちらもどの保存先でも保存できる。
    /// (PostgreSQL 側は KOTOYOSE_TEST_DATABASE_URL に明示した使い捨て DB だけ。)
    #[tokio::test]
    async fn a_summary_with_nul_is_stored_scrubbed_on_both_backends() {
        let mut pools = vec![StoragePool::memory()];
        if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
            pools.push(StoragePool::connect(Some(&url)).await.unwrap());
        }
        for pool in pools {
            let repo = SessionRepository::new(pool);
            let summary = TurnSummary {
                context_breakdown: Some(json!({"k\u{0}": ["v\u{0}"]})),
                ..Default::default()
            };
            let done = CompletedTurn {
                metrics: None,
                summary: Some(summary),
            };
            let expected = Some(json!({"k\u{2400}": ["v\u{2400}"]}));
            for fail in [false, true] {
                let id = repo
                    .record_received(InteractionRecord {
                        model: "model".into(),
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                if fail {
                    repo.save_failure(
                        id,
                        "failed",
                        Utc::now(),
                        None,
                        done.summary.as_ref(),
                        FailureScope::ById,
                    )
                    .await
                    .unwrap();
                } else {
                    repo.save_completion(id, "ok", None, None, RuntimeCompletion::default(), &done)
                        .await
                        .unwrap();
                }
                let stored = repo.find_by_id(id).await.unwrap().unwrap();
                assert_eq!(
                    stored.turn_summary.and_then(|s| s.context_breakdown),
                    expected
                );
            }
        }
    }
}
