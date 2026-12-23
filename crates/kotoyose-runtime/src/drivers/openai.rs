use super::openai_http::{UpstreamError, send_chat};
use crate::{AgentDriver, RuntimeError, TurnRequest, TurnStream};
use async_trait::async_trait;
use futures_util::StreamExt;
use kotoyose_domain::{AuthConfig, RateSource, TurnEvent};
use serde_json::{Value, json};
use tokio::time::Instant;

/// OpenAI 互換 Chat Completions SSE 接続。
pub struct OpenAiDriver {
    auth: AuthConfig,
    client: reqwest::Client,
}
impl OpenAiDriver {
    /// 認証方式と既定の実行コマンドを設定する。秘密の解決は turn 入力を優先する。
    pub fn new(auth: AuthConfig) -> Self {
        Self {
            auth,
            client: reqwest::Client::new(),
        }
    }
}
#[async_trait]
impl AgentDriver for OpenAiDriver {
    async fn run_turn(&self, req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        // 途中指示 (steer) には対応しない。送り手はキューへ戻す。
        if let Some(steer) = &req.steer {
            steer.decide(crate::Steerable::No(crate::NotSteerable::Unsupported));
        }
        let (base, key) = match &self.auth {
            AuthConfig::ApiKey { base_url, env, .. } => (
                base_url.as_deref().unwrap_or("https://api.openai.com/v1"),
                req.resolved_secret
                    .clone()
                    .or_else(|| env.as_ref().and_then(|e| std::env::var(e).ok())),
            ),
            AuthConfig::LocalLlm { base_url } => (base_url.as_str(), None),
            _ => return Err(RuntimeError::AuthenticationFailed),
        };
        if matches!(self.auth, AuthConfig::ApiKey { .. }) && key.is_none() {
            return Err(RuntimeError::AuthenticationFailed);
        }
        let mut messages = serde_json::to_value(&req.messages)?;
        if let Some(system) = req.system_prompt {
            messages
                .as_array_mut()
                .expect("messages array")
                .insert(0, json!({"role":"system","content":system}));
        }
        let mut body = json!({"model":req.model,"messages":messages,"stream":true,"stream_options":{"include_usage":true}});
        if let Some(effort) = req.reasoning_effort {
            body["reasoning_effort"] = json!(effort);
        }
        let limit = move || RuntimeError::ExecutionLimit {
            limit_seconds: req.timeout_seconds,
        };
        let deadline =
            tokio::time::Instant::now() + std::time::Duration::from_secs(req.timeout_seconds);
        let response = send_chat(
            &self.client,
            base,
            key.as_deref(),
            &body,
            req.rate_limits.as_ref(),
            deadline,
        )
        .await
        .map_err(|error| match error {
            // 応答ヘッダーを待つ間の期限切れは turn の実行期限として扱う。
            UpstreamError::Timeout => limit(),
            other => other.into(),
        })?;
        Ok(Box::pin(async_stream::stream! {
            let mut chunks = response.bytes_stream();
            let mut buffer = Vec::new();
            let mut finish = "stop".to_owned();
            let mut done = false;
            let mut rate = StreamRate::default();
            let mut reported = None;
            loop {
                let chunk = match tokio::time::timeout_at(deadline, chunks.next()).await {
                    Ok(Some(chunk)) => chunk,
                    Ok(None) => break,
                    Err(_) => { yield limit().event(); return; }
                };
                let bytes = match chunk {
                    Ok(bytes) => bytes,
                    Err(error) => { yield http_error(error).event(); return; }
                };
                buffer.extend_from_slice(&bytes);
                if buffer.len() > 4 * 1024 * 1024 {
                    yield RuntimeError::ProtocolError("SSE line too large".into()).event();
                    return;
                }
                while let Some(pos) = buffer.iter().position(|b| *b == b'\n') {
                    let line: Vec<_> = buffer.drain(..=pos).collect();
                    let line = match std::str::from_utf8(&line) {
                        Ok(line) => line.trim_end_matches(['\r', '\n']),
                        Err(_) => {
                            yield RuntimeError::ProtocolError("invalid SSE UTF-8".into()).event();
                            return;
                        }
                    };
                    let Some(data) = line.strip_prefix("data:") else { continue; };
                    let data = data.trim_start();
                    if data == "[DONE]" { done = true; break; }
                    let value: Value = match serde_json::from_str(data) {
                        Ok(value) => value,
                        Err(_) => {
                            yield RuntimeError::ProtocolError("invalid SSE JSON".into()).event();
                            return;
                        }
                    };
                    if value.get("error").is_some() {
                        yield RuntimeError::classify_provider(&value["error"]).event();
                        return;
                    }
                    let timings_changed = rate.server_timing(&value);
                    if let Some(choices) = value["choices"].as_array() {
                        for choice in choices {
                            let delta = &choice["delta"];
                            // サーバーによって名前が違う。両方を送るサーバーでは二重に出さない。
                            let reasoning = ["reasoning_content", "reasoning"]
                                .into_iter()
                                .find_map(|key| delta[key].as_str().filter(|text| !text.is_empty()));
                            let text = delta["content"].as_str();
                            rate.delta(
                                reasoning.is_some(),
                                text.is_some_and(|text| !text.is_empty())
                                    || delta["tool_calls"].as_array().is_some_and(|calls| !calls.is_empty()),
                            );
                            if let Some(text) = reasoning {
                                yield TurnEvent::ThinkingDelta { text: text.into() };
                            }
                            if let Some(text) = text {
                                yield TurnEvent::TextDelta { text: text.into(), block: None };
                            }
                            if let Some(reason) = choice["finish_reason"].as_str() {
                                finish = reason.into();
                            }
                        }
                    }
                    if value["usage"].is_object() {
                        let mut usage = super::usage(&value["usage"]);
                        if let TurnEvent::Usage { input_includes_cache, .. } = &mut usage {
                            *input_includes_cache = true;
                        }
                        reported = Some(usage.clone());
                        rate.apply(&mut usage, &value["usage"]);
                        yield usage;
                    } else if timings_changed && let Some(mut usage) = reported.clone() {
                        // `timings` が usage より後に届いたときは、`Usage` を出し直す (受け手は最後を採る)。
                        rate.apply(&mut usage, &Value::Null);
                        yield usage;
                    }
                }
                if done { break; }
            }
            if done {
                yield TurnEvent::Done { runtime_session_id: None, finish_reason: finish };
            } else {
                yield RuntimeError::ProtocolError("missing SSE completion".into()).event();
            }
        }))
    }
}
/// 生成速度の材料。差分が届いた区間と、サーバーが報告した生成時間。
#[derive(Default)]
struct StreamRate {
    span: Option<(Instant, Instant)>,
    reasoned: bool,
    /// usage が、推論に使ったトークンがあると言っている。
    hidden_reasoning: bool,
    /// サーバーが報告した生成時間と、その間のトークン数 (分かるとき)。
    server: Option<(u64, Option<u64>)>,
}

impl StreamRate {
    fn delta(&mut self, reasoning: bool, output: bool) {
        if reasoning || output {
            let now = Instant::now();
            self.span.get_or_insert((now, now)).1 = now;
            self.reasoned |= reasoning;
        }
    }

    /// llama.cpp の `timings` と vLLM の `metrics` を読む。値が変わったら true。
    fn server_timing(&mut self, chunk: &Value) -> bool {
        let timings = &chunk["timings"];
        let next = [
            (&timings["predicted_ms"], timings["predicted_n"].as_u64()),
            (&chunk["metrics"]["generation_time_ms"], None),
        ]
        .into_iter()
        .find_map(|(ms, tokens)| {
            let ms = ms.as_f64().filter(|ms| *ms > 0.0)?;
            Some((ms.round() as u64, tokens))
        });
        next.is_some() && std::mem::replace(&mut self.server, next) != next
    }

    fn apply(&mut self, event: &mut TurnEvent, usage: &Value) {
        self.hidden_reasoning |= usage["completion_tokens_details"]["reasoning_tokens"]
            .as_u64()
            .is_some_and(|tokens| tokens > 0);
        let measured = self.span.filter(|_| {
            // 推論が流れてこないのに推論のトークンがあると、区間がトークン数より短く、速すぎる値になる。
            self.reasoned || !self.hidden_reasoning
        });
        let timing = match (self.server, measured) {
            (Some((ms, tokens)), _) => Some((ms, tokens, RateSource::Server)),
            (None, Some((first, last))) => Some((
                u64::try_from(last.duration_since(first).as_millis()).unwrap_or(u64::MAX),
                None,
                RateSource::Measured,
            )),
            (None, None) => None,
        };
        if let (
            Some((ms, tokens, source)),
            TurnEvent::Usage {
                generation_ms,
                generation_tokens,
                rate_source,
                ..
            },
        ) = (timing, event)
        {
            *generation_ms = Some(ms);
            *generation_tokens = tokens;
            *rate_source = Some(source);
        }
    }
}

fn http_error(error: reqwest::Error) -> RuntimeError {
    if error.is_timeout() {
        RuntimeError::Timeout
    } else {
        RuntimeError::ProviderError("HTTP transport failed".into())
    }
}
