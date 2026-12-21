use crate::state::AppState;
use serde_json::{Value, json};
use std::time::Duration;

pub(crate) async fn resolve_secret(
    state: &AppState,
    reference: Option<&str>,
    env: Option<&str>,
) -> Option<String> {
    let stored = if let Some(reference) = reference {
        if let Some(name) = reference.strip_prefix("env:") {
            std::env::var(name).ok()
        } else if let Some(store) = state.secrets.read().await.as_ref() {
            store
                .get_async(reference.strip_prefix("secret:").unwrap_or(reference))
                .await
                .ok()
                .flatten()
        } else {
            None
        }
    } else {
        None
    };
    stored.filter(|v| !v.is_empty()).or_else(|| {
        env.and_then(|e| std::env::var(e).ok())
            .filter(|v| !v.is_empty())
    })
}

/// API キー接続への要求が出せなかった理由。鍵を含めない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApiRequestError {
    /// HTTPS でない非 loopback の base URL。
    InsecureBase,
    /// 接続できない、タイムアウト、または URL を組めない。
    Unreachable,
}

/// HTTPS の base URL、またはループバックの http だけを許す。
pub(crate) fn is_safe_base(base: &str) -> bool {
    reqwest::Url::parse(base).is_ok_and(|url| {
        url.scheme() == "https"
            || (url.scheme() == "http"
                && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost")))
    })
}

/// リダイレクトしない・8 秒で打ち切る、API キー接続の要求用のクライアント。
pub(crate) fn safe_client() -> Result<reqwest::Client, ApiRequestError> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|_| ApiRequestError::Unreachable)
}

/// `GET {base}/v1/models?{query}` (`anthropic`: claude driver) または `GET {base}/models` (openai 互換) を送る。
/// URL の組み立て・ヘッダー・HTTPS 強制 (loopback のみ http 可)・リダイレクト無効・8 秒の上限を
/// probe と一覧取得で共有する。`query` は anthropic の要求にだけ付く。
pub(crate) async fn api_models_get(
    anthropic: bool,
    base_url: Option<&str>,
    key: &str,
    query: &[(&str, &str)],
) -> Result<reqwest::Response, ApiRequestError> {
    if let Some(base) = base_url
        && !is_safe_base(base)
    {
        return Err(ApiRequestError::InsecureBase);
    }
    let anthropic = anthropic
        || base_url
            .and_then(|url| reqwest::Url::parse(url).ok())
            .is_some_and(|url| url.host_str() == Some("api.anthropic.com"));
    let base = base_url
        .unwrap_or(if anthropic {
            "https://api.anthropic.com"
        } else {
            "https://api.openai.com/v1"
        })
        .trim_end_matches('/');
    let mut url = reqwest::Url::parse(&if anthropic {
        format!("{base}/v1/models")
    } else {
        format!("{base}/models")
    })
    .map_err(|_| ApiRequestError::Unreachable)?;
    if anthropic && !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    let request = safe_client()?.get(url);
    let request = if anthropic && base_url.is_none() {
        request
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01")
    } else {
        let request = request.bearer_auth(key);
        if anthropic {
            request.header("anthropic-version", "2023-06-01")
        } else {
            request
        }
    };
    request
        .send()
        .await
        .map_err(|_| ApiRequestError::Unreachable)
}

pub(super) async fn probe_api_key(anthropic: bool, base_url: Option<&str>, key: &str) -> Value {
    let mut result_view = json!({"auth":"unknown","cli_version":null,"quota":[]});
    match api_models_get(anthropic, base_url, key, &[("limit", "1")]).await {
        Err(ApiRequestError::InsecureBase) => {
            return json!({"auth":"unknown","cli_version":null,"quota":[],"last_error":"API base URL requires HTTPS unless loopback"});
        }
        Ok(response) if response.status().is_success() => result_view["auth"] = json!("ok"),
        Ok(response) if matches!(response.status().as_u16(), 401 | 403) => {
            result_view["auth"] = json!("logged_out");
            result_view["last_error"] = json!("API key rejected");
        }
        _ => result_view["last_error"] = json!("API endpoint unreachable"),
    }
    result_view
}

/// Secret の参照 (`env:NAME` / `secret:NAME` / 名前) から値を読む。
async fn read_secret_reference(
    state: &AppState,
    reference: &str,
) -> Result<Option<String>, crate::error::AppError> {
    use crate::error::AppError;
    use axum::http::StatusCode;
    if let Some(name) = reference.strip_prefix("env:") {
        return Ok(std::env::var(name).ok());
    }
    Ok(state
        .secrets
        .read()
        .await
        .as_ref()
        .ok_or_else(|| AppError::new(StatusCode::SERVICE_UNAVAILABLE, "secret store unavailable"))?
        .get_async(reference.strip_prefix("secret:").unwrap_or(reference))
        .await?)
}

/// `keys` を持つ接続の、選んだ 1 本の値。`key` が `None` なら先頭。値がなければ `None`。
async fn key_entry_secret(
    state: &AppState,
    connection: &kotoyose_domain::Connection,
    key: Option<&str>,
) -> Result<Option<String>, crate::error::AppError> {
    let entries = connection.auth.key_entries();
    let Some(entry) = (match key {
        Some(name) => entries.iter().find(|entry| entry.name == name),
        None => entries.first(),
    }) else {
        return Ok(None);
    };
    let value = match (&entry.secret, &entry.env) {
        (Some(reference), _) => read_secret_reference(state, reference).await?,
        (None, Some(env)) => std::env::var(env).ok(),
        (None, None) => None,
    };
    Ok(value.filter(|value| !value.is_empty()))
}

/// 全接続の `keys[].env` (と `env:` 参照) の値。Store の外にあるキーが出力に漏れないよう伏せ字の対象にする。
fn key_list_env_values(config: &kotoyose_domain::ConfigV2) -> Vec<String> {
    config
        .connections
        .values()
        .filter(|connection| connection.auth.has_key_list())
        .flat_map(|connection| connection.auth.key_entries())
        .filter_map(|entry| {
            let name = entry
                .env
                .or_else(|| entry.secret?.strip_prefix("env:").map(str::to_owned))?;
            std::env::var(name).ok()
        })
        .filter(|value| !value.is_empty())
        .collect()
}

/// 1 回の再確認で確かめるキーの上限。
const MAX_PROBED_KEYS: usize = 8;

/// `keys` を持つ接続をキーごとに確かめ、結果をキーの状態へ入れる。接続の結果は、1 本でも通れば ok、
/// 全部拒否なら logged_out、それ以外は unknown。通ったキーの `rejected` はここで消える。
pub(super) async fn probe_key_list(
    state: &AppState,
    id: &str,
    connection: &kotoyose_domain::Connection,
) -> Value {
    use crate::key_usage::{KeyStatus, set_status};
    let kotoyose_domain::AuthConfig::ApiKey { base_url, .. } = &connection.auth else {
        return json!({"auth":"unknown","cli_version":null,"quota":[]});
    };
    let anthropic = connection.driver == kotoyose_domain::Driver::Claude;
    let mut verdicts = Vec::new();
    for entry in connection
        .auth
        .key_entries()
        .into_iter()
        .take(MAX_PROBED_KEYS)
    {
        let Some(key) = resolve_secret(state, entry.secret.as_deref(), entry.env.as_deref()).await
        else {
            verdicts.push(json!({"auth":"unknown"}));
            continue;
        };
        let result = probe_api_key(anthropic, base_url.as_deref(), &key).await;
        match result["auth"].as_str() {
            Some("ok") => set_status(state, id, &entry.name, KeyStatus::Ok).await,
            Some("logged_out") => set_status(state, id, &entry.name, KeyStatus::Rejected).await,
            _ => {}
        }
        verdicts.push(result);
    }
    let auth_is = |wanted: &str| verdicts.iter().any(|verdict| verdict["auth"] == wanted);
    let mut result = if auth_is("ok") {
        json!({"auth":"ok","cli_version":null,"quota":[]})
    } else if !verdicts.is_empty()
        && verdicts
            .iter()
            .all(|verdict| verdict["auth"] == "logged_out")
    {
        json!({"auth":"logged_out","cli_version":null,"quota":[],"last_error":"API key rejected"})
    } else {
        json!({"auth":"unknown","cli_version":null,"quota":[]})
    };
    if result["auth"] != "logged_out"
        && let Some(error) = verdicts
            .iter()
            .find_map(|verdict| verdict.get("last_error"))
    {
        result["last_error"] = error.clone();
    }
    result
}

// 実行用の認証値と出力マスク対象を同じスナップショットから解決する。
// `keys` を持つ接続は、接続全体ではなく `key` で選んだ 1 本の値を返す。
pub(crate) async fn execution_secrets(
    state: &AppState,
    config: &kotoyose_domain::ConfigV2,
    connection: &kotoyose_domain::Connection,
    connection_id: &str,
    key: Option<&str>,
) -> Result<(Option<String>, Vec<String>), crate::error::AppError> {
    use crate::error::AppError;
    use axum::http::StatusCode;
    let resolved_secret = match &connection.auth {
        kotoyose_domain::AuthConfig::ApiKey { .. } if connection.auth.has_key_list() => {
            key_entry_secret(state, connection, key).await?
        }
        kotoyose_domain::AuthConfig::ApiKey {
            secret: Some(key), ..
        } if key.starts_with("env:") => std::env::var(key.trim_start_matches("env:")).ok(),
        kotoyose_domain::AuthConfig::ApiKey {
            secret: Some(key), ..
        } => {
            state
                .secrets
                .read()
                .await
                .as_ref()
                .ok_or_else(|| {
                    AppError::new(StatusCode::SERVICE_UNAVAILABLE, "secret store unavailable")
                })?
                .get_async(key.strip_prefix("secret:").unwrap_or(key))
                .await?
        }
        kotoyose_domain::AuthConfig::Subscription {
            config_dir: None,
            home: None,
        } if super::admin_providers::provider(connection) == "claude" => {
            let reference = config
                .settings
                .get("migration_v1_subscription_secrets")
                .and_then(|m| m.get(connection_id))
                .and_then(|v| v.as_str());
            if let Some(reference) = reference {
                if let Some(env) = reference.strip_prefix("env:") {
                    std::env::var(env).ok()
                } else if let Some(store) = state.secrets.read().await.as_ref() {
                    store
                        .get_async(reference.strip_prefix("secret:").unwrap_or(reference))
                        .await?
                } else {
                    None
                }
            } else {
                None
            }
        }
        _ => None,
    };
    let mut output_secrets: Vec<String> = resolved_secret.iter().cloned().collect();
    output_secrets.extend(key_list_env_values(config));
    if let kotoyose_domain::AuthConfig::ApiKey { env: Some(env), .. } = &connection.auth
        && let Ok(value) = std::env::var(env)
    {
        output_secrets.push(value);
    }
    output_secrets.extend(stored_secret_values(state).await?);
    output_secrets.extend(ambient_secret_values());
    Ok((resolved_secret, output_secrets))
}

/// Secret store の復号できる全値。出力に出さない対象 (`execution_secrets` と 1 回呼び出しが共通で使う)。
pub(crate) async fn stored_secret_values(
    state: &AppState,
) -> Result<Vec<String>, crate::error::AppError> {
    let mut values = Vec::new();
    if let Some(store) = state.secrets.read().await.as_ref() {
        for metadata in store.list_metadata_async().await? {
            if metadata.decryptable
                && let Some(value) = store.get_async(&metadata.name).await.ok().flatten()
            {
                values.push(value);
            }
        }
    }
    Ok(values)
}

/// Host のプロセスの環境変数にある、既知の provider の鍵。
fn ambient_secret_values() -> Vec<String> {
    [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "OPENAI_API_KEY",
        "XAI_API_KEY",
        "GROK_API_KEY",
    ]
    .into_iter()
    .filter_map(|key| std::env::var(key).ok())
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, extract::Request, http::StatusCode};

    #[tokio::test]
    async fn probes_use_provider_headers_paths_and_status_codes() {
        // 先頭は claude driver (Anthropic 互換) かどうか。provider の名前では決めない。
        for (anthropic, path, status, expected) in [
            (true, "/v1/models?limit=1", 200, "ok"),
            (true, "/v1/models?limit=1", 401, "logged_out"),
            (false, "/v1/models", 403, "logged_out"),
            (false, "/v1/models", 204, "ok"),
            (false, "/v1/models", 503, "unknown"),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                axum::serve(
                    listener,
                    Router::new().fallback(move |req: Request| async move {
                        assert_eq!(req.method(), "GET");
                        assert_eq!(req.uri().to_string(), path);
                        if anthropic {
                            assert_eq!(req.headers()["authorization"], "Bearer fixture-key");
                            assert!(!req.headers().contains_key("x-api-key"));
                            assert_eq!(req.headers()["anthropic-version"], "2023-06-01");
                        } else {
                            assert_eq!(req.headers()["authorization"], "Bearer fixture-key");
                        }
                        StatusCode::from_u16(status).unwrap()
                    }),
                )
                .await
                .unwrap();
            });
            let base = if anthropic {
                base
            } else {
                format!("{base}/v1")
            };
            let result = probe_api_key(anthropic, Some(&base), "fixture-key").await;
            server.abort();
            assert_eq!(result["auth"], expected);
            if expected == "logged_out" {
                assert_eq!(result["last_error"], "API key rejected");
            }
            assert!(!result.to_string().contains("fixture-key"));
        }
    }

    #[tokio::test]
    async fn insecure_remote_and_invalid_base_urls_are_rejected() {
        for base in [
            "http://example.com",
            "ftp://localhost",
            "not a URL",
            "http://localhost.evil.test",
            "http://127.0.0.2",
        ] {
            let result = probe_api_key(true, Some(base), "fixture-key").await;
            assert_eq!(result["auth"], "unknown");
            assert_eq!(
                result["last_error"],
                "API base URL requires HTTPS unless loopback"
            );
            assert!(!result.to_string().contains("fixture-key"));
        }
    }

    #[tokio::test]
    async fn unreachable_endpoint_is_unknown_and_does_not_expose_key() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let result = probe_api_key(true, Some(&base), "fixture-key").await;
        assert_eq!(result["auth"], "unknown");
        assert_eq!(result["last_error"], "API endpoint unreachable");
    }
}
