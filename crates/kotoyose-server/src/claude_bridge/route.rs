//! `POST /v1/bridge/anthropic/v1/messages` と `.../count_tokens`。Claude Code の要求を変換先へ流す。
use super::{
    BridgeGrant,
    caller::BridgeCaller,
    keys::{KeyPick, cooldown_name, pick_key},
    sse::{STALL_LIMIT, sse_response},
};
use crate::{
    routes::{cooldown, record_rejected},
    state::AppState,
};
use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use kotoyose_domain::{
    AuthConfig, Connection, ModelRef,
    resolve::{key_cooldown_key, key_wide_cooldown_key, provider_key},
};
use kotoyose_runtime::{
    anthropic_bridge::{
        count::estimate_input_tokens,
        errors::{UpstreamFailure, anthropic_error, error_body},
        request::to_openai_request,
        response::to_anthropic_message,
        stream::StreamTranslator,
    },
    drivers::openai_http::{UpstreamError, send_chat},
    redact::redact,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

/// 受け付ける本文の上限。axum 側の上限はこれより 1 バイト大きく、超過を JSON で返せるようにする。
pub(crate) const MAX_BODY: usize = 32 * 1024 * 1024;
const MAX_MESSAGE: usize = 200;
/// 変換先の応答ヘッダーを待つ上限。
const HEADER_WAIT: Duration = Duration::from_secs(120);
const DEFAULT_RATE_REST: u64 = 60;
const DEFAULT_CREDITS_REST: u64 = 3600;

/// Anthropic 形式のエラー応答。
pub(super) fn error_response(
    status: StatusCode,
    kind: &str,
    message: &str,
    retry_after: Option<u64>,
) -> Response {
    let message: String = message.chars().take(MAX_MESSAGE).collect();
    let mut response = (status, Json(error_body(kind, &message))).into_response();
    if let Some(seconds) = retry_after {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, seconds.into());
    }
    response
}

/// Claude Code の自動再試行を止める。bridge 自身が尽きたと判断した応答に付ける。
/// Claude Code は `x-should-retry` を見る (2.1.347 に文字列あり。実機での挙動は未確認)。
fn no_retry(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert("x-should-retry", header::HeaderValue::from_static("false"));
    response
}

/// 本文を大きさ確認の上で JSON にする。
fn parse(body: &Bytes) -> Result<Value, Box<Response>> {
    if body.len() > MAX_BODY {
        return Err(Box::new(error_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request_too_large",
            "request body is too large",
            None,
        )));
    }
    serde_json::from_slice(body).map_err(|_| {
        Box::new(error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "request body must be JSON",
            None,
        ))
    })
}

pub(crate) async fn count_tokens(
    State(_state): State<Arc<AppState>>,
    BridgeCaller(_grant): BridgeCaller,
    body: Bytes,
) -> Response {
    match parse(&body) {
        Ok(value) => Json(json!({"input_tokens": estimate_input_tokens(&value)})).into_response(),
        Err(response) => *response,
    }
}

pub(crate) async fn messages(
    State(state): State<Arc<AppState>>,
    BridgeCaller(grant): BridgeCaller,
    body: Bytes,
) -> Response {
    let value = match parse(&body) {
        Ok(value) => value,
        Err(response) => return *response,
    };
    drop(body);
    let stream = value["stream"] == true;
    let mut request = match to_openai_request(&value, &grant.model) {
        Ok(request) => request,
        Err(error) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                &error.0,
                None,
            );
        }
    };
    drop(value);
    if !stream {
        request["stream"] = json!(false);
    }
    let Some(connection) = state
        .config
        .read()
        .await
        .connections
        .get(&grant.upstream)
        .cloned()
    else {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "api_error",
            "bridge target is missing",
            None,
        );
    };
    forward(&state, &grant, &connection, &request, stream).await
}

/// 変換先の接続と、そこで使うキーの扱い。
struct Target<'a> {
    name: &'a str,
    base_url: &'a str,
    model_ref: String,
    /// API キー接続か (local_llm はキー無しで呼ぶ)。
    keyed: bool,
}

async fn forward(
    state: &Arc<AppState>,
    grant: &BridgeGrant,
    connection: &Connection,
    request: &Value,
    stream: bool,
) -> Response {
    let (base_url, keyed) = match &connection.auth {
        AuthConfig::ApiKey { base_url, .. } => (
            base_url.as_deref().unwrap_or("https://api.openai.com/v1"),
            true,
        ),
        AuthConfig::LocalLlm { base_url } => (base_url.as_str(), false),
        _ => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "api_error",
                "bridge target must be an API key or local connection",
                None,
            );
        }
    };
    let target = Target {
        name: &grant.upstream,
        base_url,
        model_ref: ModelRef {
            provider: provider_key(connection).to_owned(),
            model: grant.model.clone(),
        }
        .canonical()
        .to_string(),
        keyed,
    };
    // 1 本の接続の env の値も、出力に出さない対象に入れる。
    let mut secrets: Vec<String> = Vec::new();
    if let AuthConfig::ApiKey {
        env: Some(env),
        keys: None,
        ..
    } = &connection.auth
        && let Ok(value) = std::env::var(env)
    {
        secrets.push(value);
    }
    let mut tried: Vec<String> = Vec::new();
    let mut rejected: Option<u16> = None;
    loop {
        let (name, value) = if target.keyed {
            match pick_key(state, target.name, connection, &target.model_ref, &tried).await {
                KeyPick::Key { name, value } => (Some(name), Some(value)),
                other => return exhausted(&other, rejected),
            }
        } else {
            (None, None)
        };
        let key = name
            .as_deref()
            .and_then(|name| cooldown_name(connection, name));
        if let Some(name) = &name {
            tried.push(name.clone());
        }
        let mut redacted = secrets.clone();
        redacted.extend(value.clone());
        let sink = crate::key_usage::key_sink(state, connection, target.name, key.as_deref());
        let deadline = tokio::time::Instant::now() + HEADER_WAIT;
        let sent = send_chat(
            client(),
            target.base_url,
            value.as_deref(),
            request,
            sink.as_ref(),
            deadline,
        )
        .await;
        let error = match sent {
            Ok(response) => {
                if target.keyed {
                    clear_rejected(state, target.name, key.as_deref()).await;
                }
                return respond(response, grant, stream, redacted).await;
            }
            Err(error) => error,
        };
        let UpstreamError::Status {
            status,
            reason,
            retry_after_secs,
        } = error
        else {
            return transport_failure(&error);
        };
        tracing::debug!(status, connection = target.name, "bridge upstream failure");
        // まだ何も返していないので、キーを替えてやり直せる。
        if target.keyed {
            match status {
                429 => {
                    let id = key_cooldown_key(&target.model_ref, target.name, key.as_deref());
                    cooldown(
                        state,
                        &id,
                        "HTTP 429",
                        retry_after_secs.unwrap_or(DEFAULT_RATE_REST).max(1),
                    )
                    .await;
                    continue;
                }
                402 => {
                    let id = key_wide_cooldown_key(target.name, key.as_deref());
                    cooldown(
                        state,
                        &id,
                        "HTTP 402",
                        retry_after_secs.unwrap_or(DEFAULT_CREDITS_REST).max(1),
                    )
                    .await;
                    continue;
                }
                401 | 403 => {
                    record_rejected(state, target.name, key.as_deref()).await;
                    rejected = Some(status);
                    continue;
                }
                _ => {}
            }
        }
        if matches!(status, 404 | 410) {
            state
                .model_listing
                .unavailable
                .mark(&target.model_ref, status, reason.clone());
            crate::model_unavailable::apply(state).await;
        }
        let (code, kind, message) = anthropic_error(&UpstreamFailure { status, reason });
        let message = redact(&message, &redacted);
        return error_response(
            StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            kind,
            &message,
            None,
        );
    }
}

/// 使えるキーが尽きたときの応答。休み > 今回受けた 401/403 > 値なし。
/// いずれも bridge が尽きたと判断したので、Claude Code の再試行は止める。
fn exhausted(pick: &KeyPick, rejected: Option<u16>) -> Response {
    if let KeyPick::Resting { until, credits } = pick {
        let seconds = (*until - chrono::Utc::now()).num_seconds().max(0) as u64 + 1;
        // 残高切れは chat 層が credits_exhausted と分類できる文言にする。
        let message = if *credits {
            "payment required: all keys are out of credits"
        } else {
            "all keys are rate limited"
        };
        return no_retry(error_response(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limit_error",
            message,
            Some(seconds),
        ));
    }
    match (rejected, pick) {
        (Some(403), _) => no_retry(error_response(
            StatusCode::FORBIDDEN,
            "permission_error",
            "permission denied",
            None,
        )),
        (Some(_), _) => no_retry(error_response(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "authentication failed",
            None,
        )),
        (None, KeyPick::NoValue) => no_retry(error_response(
            StatusCode::UNAUTHORIZED,
            "authentication_error",
            "no key value",
            None,
        )),
        _ => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "api_error",
            "no usable key",
            None,
        ),
    }
}

/// 成功したキーの拒否の印を消す (chat_execution の Done と同じ)。
/// 複数キーはそのキーだけ、1 本の接続は印と provider のキャッシュを消す。
async fn clear_rejected(state: &Arc<AppState>, target: &str, key: Option<&str>) {
    if let Some(key) = key {
        crate::key_usage::set_status(state, target, key, crate::key_usage::KeyStatus::Ok).await;
        return;
    }
    let cleared = state.auth_failures.write().await.remove(target).is_some();
    if cleared {
        state.provider_cache.write().await.invalidate(target);
    }
}

fn transport_failure(error: &UpstreamError) -> Response {
    let (status, message) = match error {
        UpstreamError::Timeout => (StatusCode::GATEWAY_TIMEOUT, "upstream timed out"),
        _ => (StatusCode::BAD_GATEWAY, "upstream connection failed"),
    };
    error_response(status, "api_error", message, None)
}

/// 変換先の成功応答を Anthropic の形で返す。
async fn respond(
    response: reqwest::Response,
    grant: &BridgeGrant,
    stream: bool,
    secrets: Vec<String>,
) -> Response {
    if stream {
        let id = format!("msg_{}", uuid::Uuid::new_v4().simple());
        return sse_response(
            response,
            StreamTranslator::new(id, grant.model.clone(), secrets),
        );
    }
    let value = match tokio::time::timeout(STALL_LIMIT, response.json::<Value>()).await {
        Ok(Ok(value)) => value,
        _ => {
            return error_response(
                StatusCode::BAD_GATEWAY,
                "api_error",
                "invalid upstream response",
                None,
            );
        }
    };
    // 200 でも choices が無ければ、空の応答にせず失敗として返す。
    if value["choices"][0].is_null() {
        let message = match &value["error"] {
            Value::Null => "upstream returned no choices".to_owned(),
            error => {
                let text = error["message"]
                    .as_str()
                    .map_or_else(|| error.to_string(), str::to_owned);
                redact(&text, &secrets)
            }
        };
        return error_response(StatusCode::BAD_GATEWAY, "api_error", &message, None);
    }
    Json(to_anthropic_message(&value, &grant.model)).into_response()
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(reqwest::Client::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AdminAuthConfig;
    use kotoyose_domain::ConfigV2;
    use kotoyose_storage::StoragePool;

    /// 1 本の接続は、成功で接続単位の拒否の印を消す。
    #[tokio::test]
    async fn success_clears_the_connection_mark_of_a_single_key() {
        let state = AppState::new(
            ConfigV2::from_yaml_str("version: 2\n").unwrap(),
            None,
            StoragePool::memory(),
            AdminAuthConfig::new("admin", None),
            None,
        );
        crate::routes::record_rejected(&state, "nv", None).await;
        assert!(state.auth_failures.read().await.contains_key("nv"));
        clear_rejected(&state, "nv", None).await;
        assert!(!state.auth_failures.read().await.contains_key("nv"));
    }
}
