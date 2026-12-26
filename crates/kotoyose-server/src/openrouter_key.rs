//! OpenRouter の `GET /api/v1/key` の読み取り。プリセットの `quota: openrouter_key` に当たる接続で、
//! Providers の再確認 (接続の確認と同じタイミング) のときにキーごとに読み、キーの状態に窓として入れる。
//! URL は接続の `base_url` の origin から組み、`api_models_get` と同じ安全策 (HTTPS のみ・ループバックだけ例外・
//! リダイレクトなし・8 秒) を使う。
use crate::{
    key_usage::{KeyWindow, merge_windows},
    routes::admin_provider_auth::{is_safe_base, resolve_secret, safe_client},
    state::AppState,
};
use kotoyose_domain::{AuthConfig, Connection, QuotaSource};
use serde_json::Value;

/// 1 回の再確認で読むキーの上限 (確認と同じ)。
const MAX_KEYS: usize = 8;
const SOURCE: &str = "openrouter_key";

/// `/api/v1/key` から読んだ窓と無料枠の別。
#[derive(Debug, PartialEq)]
pub(crate) struct OpenrouterKey {
    pub windows: Vec<(String, KeyWindow)>,
    pub is_free_tier: Option<bool>,
}

fn number(value: &Value, name: &str) -> Option<f64> {
    value
        .get(name)?
        .as_f64()
        .filter(|n| n.is_finite() && *n >= 0.0)
}

fn window(remaining: Option<f64>, limit: Option<f64>, used: Option<f64>) -> KeyWindow {
    KeyWindow {
        remaining,
        limit,
        used,
        source: SOURCE.into(),
        ..Default::default()
    }
}

/// 応答 (`{"data": {...}}`) から窓を作る。読めない項目は入れない。
pub(crate) fn parse_key_response(body: &Value) -> OpenrouterKey {
    let data = body.get("data").unwrap_or(body);
    let mut windows = Vec::new();
    let (limit, remaining) = (number(data, "limit"), number(data, "limit_remaining"));
    if limit.is_some() || remaining.is_some() {
        let mut credits = window(remaining, limit, None);
        credits.resets_text = data
            .get("limit_reset")
            .and_then(Value::as_str)
            .map(str::to_owned);
        windows.push(("credits".into(), credits));
    }
    if let Some(used) = number(data, "usage_daily") {
        windows.push(("usage_daily".into(), window(None, None, Some(used))));
    }
    if let Some(free) = data
        .get("free_model_daily_requests")
        .filter(|v| v.is_object())
    {
        let parsed = (
            number(free, "remaining"),
            number(free, "limit"),
            number(free, "used"),
        );
        if parsed != (None, None, None) {
            windows.push((
                "free_requests_day".into(),
                window(parsed.0, parsed.1, parsed.2),
            ));
        }
    }
    OpenrouterKey {
        windows,
        is_free_tier: data.get("is_free_tier").and_then(Value::as_bool),
    }
}

/// `{origin}/api/v1/key` を読む。安全でない base URL、接続できない、成功でない応答は `None`。
pub(crate) async fn fetch_key(base_url: &str, key: &str) -> Option<OpenrouterKey> {
    if !is_safe_base(base_url) {
        return None;
    }
    let origin = reqwest::Url::parse(base_url)
        .ok()?
        .origin()
        .ascii_serialization();
    let response = safe_client()
        .ok()?
        .get(format!("{origin}/api/v1/key"))
        .bearer_auth(key)
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    Some(parse_key_response(&response.json().await.ok()?))
}

/// プリセットが `openrouter_key` を指す接続か (手で書いた接続でもホストが一致すれば当たる)。
pub(crate) fn reads_openrouter_key(connection: &Connection) -> bool {
    matches!(&connection.auth, AuthConfig::ApiKey { base_url: Some(url), .. }
        if kotoyose_domain::presets::preset_for(url, connection.driver)
            .is_some_and(|preset| preset.quota == Some(QuotaSource::OpenrouterKey)))
}

/// プリセットに当たる接続のキーごとに `/api/v1/key` を読み、キーの状態へ入れる。当たらなければ何もしない。
pub(crate) async fn refresh(state: &AppState, id: &str, connection: &Connection) {
    if reads_openrouter_key(connection) {
        read_keys(state, id, connection).await;
    }
}

/// プリセットの判定なしで、接続の全キー (8 本まで) の `/api/v1/key` を読む。
pub(crate) async fn read_keys(state: &AppState, id: &str, connection: &Connection) {
    let AuthConfig::ApiKey {
        base_url: Some(base_url),
        ..
    } = &connection.auth
    else {
        return;
    };
    // キーごとの要求は並べて出し、最悪でも打ち切り 1 回分で終わらせる。
    let reads = futures_util::future::join_all(
        connection
            .auth
            .key_entries()
            .into_iter()
            .take(MAX_KEYS)
            .map(|entry| async move {
                let key =
                    resolve_secret(state, entry.secret.as_deref(), entry.env.as_deref()).await?;
                Some((entry.name, fetch_key(base_url, &key).await?))
            }),
    )
    .await;
    let now = chrono::Utc::now();
    let mut usage = state.key_usage.write().await;
    for (name, read) in reads.into_iter().flatten() {
        merge_windows(
            usage
                .entry(kotoyose_domain::resolve::key_state_id(id, &name))
                .or_default(),
            read.windows,
            SOURCE,
            read.is_free_tier,
            now,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::IntoResponse;
    use serde_json::json;

    #[test]
    fn key_response_becomes_credit_usage_and_free_windows() {
        let read = parse_key_response(&json!({"data":{
            "limit": 5.0, "limit_remaining": 3.2, "limit_reset": "daily",
            "usage_daily": 0.4, "is_free_tier": true,
            "free_model_daily_requests": {"used": 9, "limit": 50, "remaining": 41},
        }}));
        assert_eq!(read.is_free_tier, Some(true));
        let by_name: std::collections::BTreeMap<_, _> = read.windows.into_iter().collect();
        let credits = &by_name["credits"];
        assert_eq!((credits.remaining, credits.limit), (Some(3.2), Some(5.0)));
        assert_eq!(credits.resets_text.as_deref(), Some("daily"));
        assert_eq!(by_name["usage_daily"].used, Some(0.4));
        let free = &by_name["free_requests_day"];
        assert_eq!(
            (free.used, free.limit, free.remaining),
            (Some(9.0), Some(50.0), Some(41.0))
        );
        assert!(by_name.values().all(|w| w.source == SOURCE));
    }

    #[test]
    fn negative_values_are_not_read() {
        let read = parse_key_response(
            &json!({"data":{"limit": -1.0, "limit_remaining": -2.0, "usage_daily": -0.5}}),
        );
        assert!(read.windows.is_empty());
    }

    #[test]
    fn an_unlimited_key_has_no_credits_window() {
        let read = parse_key_response(&json!({"data":{"limit": null, "usage_daily": 1.5}}));
        assert_eq!(read.windows.len(), 1);
        assert_eq!(read.windows[0].0, "usage_daily");
        assert_eq!(read.is_free_tier, None);
    }

    async fn fake_openrouter() -> String {
        use axum::{Router, http::HeaderMap, routing::get};
        let app = Router::new().route(
            "/api/v1/key",
            get(|headers: HeaderMap| async move {
                if headers["authorization"] == "Bearer sk-or-main" {
                    axum::Json(json!({"data":{
                        "limit": 5.0, "limit_remaining": 3.0, "limit_reset": "daily",
                        "usage_daily": 0.5, "is_free_tier": false,
                        "free_model_daily_requests": {"used": 1, "limit": 50, "remaining": 49},
                    }}))
                    .into_response()
                } else {
                    axum::http::StatusCode::UNAUTHORIZED.into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        origin
    }

    #[tokio::test]
    async fn keys_are_read_from_the_origin_and_stored_per_key() {
        let origin = fake_openrouter().await;
        // base_url の path に関わらず、origin の /api/v1/key を読む。
        let base = format!("{origin}/api/v1");
        let read = fetch_key(&base, "sk-or-main").await.unwrap();
        assert_eq!(read.is_free_tier, Some(false));
        assert!(fetch_key(&base, "wrong").await.is_none());

        assert!(
            fetch_key("http://example.com/api/v1", "sk-or-main")
                .await
                .is_none()
        );

        let (good, bad) = ("OPENROUTER_KEY_TEST_MAIN", "OPENROUTER_KEY_TEST_BAD");
        // SAFETY: このテストだけが使う名前。
        unsafe {
            std::env::set_var(good, "sk-or-main");
            std::env::set_var(bad, "wrong");
        }
        let entry = |name: &str, env: &str| kotoyose_domain::ApiKeyEntry {
            name: name.into(),
            secret: Some(format!("env:{env}")),
            env: None,
        };
        let connection = Connection {
            driver: kotoyose_domain::Driver::Openai,
            auth: AuthConfig::ApiKey {
                secret: None,
                env: None,
                base_url: Some(base),
                keys: Some(vec![entry("main", good), entry("bad", bad)]),
            },
            on: kotoyose_domain::Placement::Local,
            provider: Some("openrouter".into()),
            data_policy: Default::default(),
            show_quota: true,
            artifacts: false,
            env: Default::default(),
        };
        let state = AppState::new(
            Default::default(),
            None,
            kotoyose_storage::StoragePool::memory(),
            crate::AdminAuthConfig::new("admin", None),
            None,
        );
        read_keys(&state, "router", &connection).await;
        let usage = state.key_usage.read().await;
        // 読めたキーだけに窓が入り、読めなかったキーには行を作らない。
        assert_eq!(usage.len(), 1);
        let main = &usage["router#main"];
        assert_eq!(main.source.as_deref(), Some("openrouter_key"));
        assert!(main.updated_at.is_some());
        assert_eq!(main.is_free_tier, Some(false));
        assert_eq!(main.windows["credits"].remaining, Some(3.0));
        assert_eq!(main.windows["free_requests_day"].remaining, Some(49.0));
    }

    #[test]
    fn only_connections_on_an_openrouter_key_preset_host_are_read() {
        let on = |url: &str, driver| Connection {
            driver,
            auth: AuthConfig::ApiKey {
                secret: Some("s".into()),
                env: None,
                base_url: Some(url.into()),
                keys: None,
            },
            on: kotoyose_domain::Placement::Local,
            provider: None,
            data_policy: Default::default(),
            show_quota: true,
            artifacts: false,
            env: Default::default(),
        };
        use kotoyose_domain::Driver;
        assert!(reads_openrouter_key(&on(
            "https://openrouter.ai/api/v1",
            Driver::Openai
        )));
        assert!(reads_openrouter_key(&on(
            "https://openrouter.ai/api",
            Driver::Claude
        )));
        assert!(!reads_openrouter_key(&on(
            "https://api.groq.com/openai/v1",
            Driver::Openai
        )));
        assert!(!reads_openrouter_key(&on(
            "http://127.0.0.1:9/api/v1",
            Driver::Openai
        )));
    }
}
