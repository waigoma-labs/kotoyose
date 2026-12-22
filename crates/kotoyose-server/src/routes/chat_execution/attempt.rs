//! 1 候補の起動、最初のイベントの確認、利用制限や認証結果の記録。
use super::{
    Candidate, CandidateFailure, ExecutionContext, PreparedCandidate, Selection,
    candidate_model_ref,
};
use crate::{
    delegation::Grant,
    error::AppError,
    routes::{
        chat_candidates::{preflight, preflight_deadline},
        chat_guard::guarded_cancellable_stream,
        chat_prepare::RewindHistory,
        chat_start::start_candidate,
        chat_window::fill_context_window,
    },
    state::AppState,
};
use axum::http::StatusCode;
use futures_util::StreamExt;
use kotoyose_domain::{TurnEvent, resolve::context_window_for};
use kotoyose_runtime::{RuntimeError, TurnStream};
use std::sync::Arc;

/// キーの上限による失敗。次のキーでやり直せる。
#[derive(Clone, Copy)]
enum Limit {
    /// モデル別の上限 (429)。
    Rate(Option<u64>),
    /// 残高切れ (402)。キー全体。
    Credits(Option<u64>),
}

impl Limit {
    fn of_error(error: &RuntimeError) -> Option<Self> {
        match error {
            RuntimeError::RateLimited {
                retry_after_secs, ..
            } => Some(Self::Rate(*retry_after_secs)),
            RuntimeError::CreditsExhausted { retry_after_secs } => {
                Some(Self::Credits(*retry_after_secs))
            }
            _ => None,
        }
    }

    /// 最初のイベントの Error は retry_after を持たない。
    fn of_code(code: &str) -> Option<Self> {
        match code {
            "rate_limited" => Some(Self::Rate(None)),
            "credits_exhausted" => Some(Self::Credits(None)),
            _ => None,
        }
    }
}

/// 残高切れのキーを休ませる既定の秒数。
const DEFAULT_CREDITS_REST_SECONDS: u64 = 3600;

/// 候補が選ばれずに終わったとき、その候補向けの grant を失効させる。
struct UnusedGrant(Option<(Arc<AppState>, Arc<Grant>)>);

impl UnusedGrant {
    fn keep(mut self) {
        self.0 = None;
    }
}

impl Drop for UnusedGrant {
    fn drop(&mut self) {
        if let Some((state, grant)) = self.0.take() {
            state.delegation.revoke(&grant.token);
        }
    }
}

pub(super) enum Attempt {
    Carry,
    /// 次の候補 (または同じ alias の次のキー) でやり直す。`by_key` はキーの上限が理由のとき。
    Retry {
        failure: CandidateFailure,
        by_key: bool,
    },
    Selected(TurnStream),
}

impl Candidate {
    pub(super) async fn try_start(
        &self,
        execution: &ExecutionContext,
        mut prepared: PreparedCandidate,
        selection: Selection,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<Attempt, CandidateFailure> {
        let native_rewind = prepared.request.fork_from.is_some()
            || (execution.body.rewind.is_some()
                && prepared.rewind_history == RewindHistory::Included);
        let state = &execution.state;
        let timeout = std::time::Duration::from_secs(prepared.request.timeout_seconds);
        let secrets = std::mem::take(&mut prepared.output_secrets);
        let steer = prepared.request.steer.clone();
        // 札は起動に失敗すれば drop で失効し、成功すれば出力ストリームと一緒に生きる。
        let bridge_lease = prepared.bridge_lease.take();
        // 起動に失敗した (または別の候補へ移る) 候補の grant は、親 turn を待たずに失効させる。
        let unused_grant = UnusedGrant(prepared.grant.clone().map(|grant| (state.clone(), grant)));
        let cooldown_seconds = execution
            .combo
            .as_ref()
            .map_or(30, |run| run.cooldown_seconds);
        let connection = execution.config.aliases[&self.name].connection.clone();
        let mut stream = match start_candidate(execution, &self.name, prepared).await {
            Ok(stream) => {
                let alias = &execution.config.aliases[&self.name];
                let window = context_window_for(&execution.config, &alias.connection, &alias.model);
                let stream = fill_context_window(
                    guarded_cancellable_stream(stream, secrets, cancel, steer),
                    window,
                );
                track_connection(stream, state.clone(), connection.clone(), self.key.clone())
            }
            Err(error) => {
                if matches!(error, RuntimeError::AuthenticationFailed) {
                    record_rejected(state, &connection, self.key.as_deref()).await;
                }
                // 404 / 410 は model 側の問題。選択肢から外すため記録する (次の候補への retry は従来どおり)。
                if let RuntimeError::ModelUnavailable { status, reason } = &error
                    && let Some(model_ref) = candidate_model_ref(execution, &self.name)
                {
                    state
                        .model_listing
                        .unavailable
                        .mark(&model_ref, *status, reason.clone());
                    crate::model_unavailable::apply(state).await;
                }
                let message = kotoyose_runtime::redact::redact(&error.to_string(), &secrets);
                if native_rewind && !matches!(error, RuntimeError::Cancelled) {
                    tracing::warn!(%message, "native rewind start failed; carrying kept turns");
                    return Ok(Attempt::Carry);
                }
                let status = match error {
                    RuntimeError::ChildUnavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
                    _ => StatusCode::BAD_GATEWAY,
                };
                let failure = CandidateFailure {
                    http: AppError::new(status, &message),
                    event: Some(Box::new(error.event_with_message(message.clone()))),
                };
                let limit = Limit::of_error(&error);
                if let Some(limit) = limit {
                    self.rest(state, limit, &message, cooldown_seconds).await;
                }
                // combo は、やり直せる失敗なら次の候補へ。キーが残っていれば、alias でも上限のときだけ次のキーへ。
                let by_key = limit.is_some() && self.more_keys;
                if (selection == Selection::Pool && retryable_start_error(&error)) || by_key {
                    return Ok(Attempt::Retry { failure, by_key });
                }
                return Err(failure);
            }
        };
        let (buffered, first) =
            preflight(&mut stream, preflight_deadline(timeout), selection).await?;
        if native_rewind
            && buffered
                .iter()
                .all(|event| matches!(event, TurnEvent::Usage { .. } | TurnEvent::Warning { .. }))
            && match &first {
                None => true,
                Some(TurnEvent::Error { code, .. }) => code != crate::turns::CANCELLED_CODE,
                _ => false,
            }
        {
            let message = match &first {
                Some(TurnEvent::Error { message, .. }) => message.as_str(),
                _ => "stream ended before output",
            };
            tracing::warn!(%message, "native rewind start failed; carrying kept turns");
            return Ok(Attempt::Carry);
        }
        if let Some(TurnEvent::Error {
            message,
            retryable: true,
            code,
        }) = &first
            && !matches!(
                code.as_str(),
                "capacity_exhausted" | "child_unavailable" | "authentication_failed"
            )
        {
            let limit = Limit::of_code(code);
            if let Some(limit) = limit {
                // 最初のイベントの Error は retry_after を持たないので、combo の cooldown_seconds を使う。
                self.rest(state, limit, message, cooldown_seconds).await;
            }
            let by_key = limit.is_some() && self.more_keys;
            if selection == Selection::Pool || by_key {
                return Ok(Attempt::Retry {
                    failure: CandidateFailure {
                        http: AppError::new(StatusCode::SERVICE_UNAVAILABLE, message),
                        event: first.map(Box::new),
                    },
                    by_key,
                });
            }
        }
        if first.is_none() || matches!(&first, Some(TurnEvent::Error { .. })) {
            execution.handoff_attempt.cleanup().await;
        }
        if let Some(key) = &self.cooldown_key {
            state
                .pool_state
                .write()
                .await
                .entry(key.clone())
                .or_default()
                .last_used = Some(chrono::Utc::now());
        }
        unused_grant.keep();
        let selected = futures_util::stream::iter(buffered.into_iter().chain(first)).chain(stream);
        Ok(Attempt::Selected(Box::pin(async_stream::stream! {
            let _lease = bridge_lease;
            futures_util::pin_mut!(selected);
            while let Some(event) = selected.next().await {
                yield event;
            }
        })))
    }
}

/// 接続情報をストリームが 1 組だけ保持し、各 delta では複製しない。
fn track_connection(
    mut stream: TurnStream,
    state: Arc<AppState>,
    connection: String,
    key: Option<String>,
) -> TurnStream {
    Box::pin(async_stream::stream! {
        while let Some(event) = stream.next().await {
            match (&event, key.as_deref()) {
                (TurnEvent::Error { code, .. }, key) if code == "authentication_failed" => {
                    record_rejected(&state, &connection, key).await;
                }
                (TurnEvent::Done { .. }, Some(key)) => {
                    crate::key_usage::set_status(&state, &connection, key, crate::key_usage::KeyStatus::Ok).await;
                }
                (TurnEvent::Done { .. }, None) => {
                    let cleared = state.auth_failures.write().await.remove(&connection).is_some();
                    if cleared {
                        state.provider_cache.write().await.invalidate(&connection);
                    }
                }
                _ => {}
            }
            yield event;
        }
    })
}

impl Candidate {
    /// キーの上限に当たった候補を休ませる。429 はモデル別、402 はキー全体の鍵。
    async fn rest(&self, state: &AppState, limit: Limit, message: &str, default_seconds: u64) {
        let (key, seconds) = match limit {
            Limit::Rate(after) => (&self.cooldown_key, after.unwrap_or(default_seconds)),
            Limit::Credits(after) => (
                &self.credits_key,
                after.unwrap_or(DEFAULT_CREDITS_REST_SECONDS),
            ),
        };
        if let Some(key) = key {
            cooldown(state, key, message, seconds).await;
        }
    }
}

/// 認証の失敗の記録先。`keys` を持つ接続はキー単位、1 本の接続は接続単位 (`auth_failures`)。
pub(crate) async fn record_rejected(state: &AppState, connection: &str, key: Option<&str>) {
    match key {
        Some(key) => {
            crate::key_usage::set_status(
                state,
                connection,
                key,
                crate::key_usage::KeyStatus::Rejected,
            )
            .await;
        }
        None => {
            state
                .auth_failures
                .write()
                .await
                .insert(connection.to_owned(), std::time::Instant::now());
        }
    }
}

fn retryable_start_error(error: &RuntimeError) -> bool {
    !matches!(
        error,
        RuntimeError::AuthenticationFailed
            | RuntimeError::CapacityExhausted
            | RuntimeError::ChildUnavailable(_)
            | RuntimeError::Cancelled
    )
}

pub(crate) async fn cooldown(state: &AppState, key: &str, message: &str, seconds: u64) {
    let mut states = state.pool_state.write().await;
    // 期限切れの cooldown は外し、1 日以上使われていない候補の行は捨てる。
    let now = chrono::Utc::now();
    for entry in states.values_mut() {
        if entry.cooldown_until.is_some_and(|until| until <= now) {
            entry.cooldown_until = None;
            entry.last_error = None;
        }
    }
    states.retain(|_, entry| {
        entry.cooldown_until.is_some()
            || entry
                .last_used
                .is_some_and(|used| now - used < chrono::Duration::days(1))
    });
    let entry = states.entry(key.into()).or_default();
    entry.cooldown_until = Some(
        chrono::Duration::try_seconds(i64::try_from(seconds).unwrap_or(i64::MAX))
            .and_then(|duration| chrono::Utc::now().checked_add_signed(duration))
            .unwrap_or(chrono::DateTime::<chrono::Utc>::MAX_UTC),
    );
    entry.last_error = Some(message.into());
}
