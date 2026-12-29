use super::admin_provider_auth::{probe_api_key, probe_key_list, resolve_secret};
use super::chat::require_admin_csrf;
use super::probe_cache::{self, Lookup};
use crate::{auth::RequireAdmin, error::AppError, state::AppState};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{StatusCode, request::Parts},
};
use futures_util::future::join_all;
use kotoyose_domain::{
    AuthConfig, ConfigV2, Connection, Driver, Isolation, Machine, Place, Placement,
};
use kotoyose_protocol::LoginState;
use kotoyose_runtime::cli_binary;
use serde::{Deserialize, Deserializer, de::Error as _};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};

/// Child の quota と status を順に待つ上限より長くする。
const BACKGROUND_PROBE_TIMEOUT: Duration = Duration::from_secs(120);

pub(crate) fn provider(conn: &Connection) -> &str {
    kotoyose_domain::normalize_provider(conn.provider.as_deref().unwrap_or(match conn.driver {
        Driver::Claude => "claude",
        Driver::Codex => "codex",
        Driver::Openai => "openai",
        Driver::Acp => "acp",
    }))
}

// v2 の省略時 local と明示 local は区別できないため、alias が一意な場合だけ補う。
pub(crate) fn place(config: &ConfigV2, id: &str, conn: &Connection) -> Placement {
    if conn.on != Placement::Local {
        return conn.on.clone();
    }
    let mut places = config
        .aliases
        .values()
        .filter(|a| a.connection == id)
        .map(|a| &a.place);
    match places.next() {
        Some(first) if places.all(|p| p == first) => first.clone(),
        _ => Placement::Local,
    }
}

pub(crate) fn connection_view(config: &ConfigV2, id: &str, conn: &Connection) -> Value {
    let mut view = serde_json::to_value(conn).expect("connection serialization");
    let auth = serde_json::to_value(&conn.auth).expect("auth serialization");
    view.as_object_mut()
        .expect("object")
        .extend(auth.as_object().expect("auth object").clone());
    if matches!(conn.auth, AuthConfig::LocalLlm { .. }) {
        view["kind"] = json!("endpoint");
        view["endpoint"] = auth["base_url"].clone();
    }
    if let Some(secret) = config
        .settings
        .get("migration_v1_subscription_secrets")
        .and_then(|v| v.get(id))
    {
        view["secret"] = json!(secret);
    }
    // auth の `env` (環境変数名) と同名になるので、claude driver の追加 env は別名で出す。
    if !conn.env.is_empty() {
        view["claude_env"] = json!(conn.env);
    }
    view["id"] = json!(id);
    view["provider"] = json!(provider(conn));
    view["profile"] = json!(conn.provider);
    if conn.data_policy == kotoyose_domain::DataPolicy::TrainingAllowed {
        view["data_policy"] = json!("trains");
    }
    view["on"] = json!(place(config, id, conn));
    view["routes"] = json!(
        config
            .aliases
            .iter()
            .filter(|(_, a)| a.connection == id)
            .map(|(id, _)| id)
            .collect::<Vec<_>>()
    );
    view
}

fn home() -> PathBuf {
    kotoyose_runtime::home::user_home().unwrap_or_default()
}
pub(crate) fn expand(path: &str) -> PathBuf {
    path.strip_prefix("~/")
        .map_or_else(|| PathBuf::from(path), |p| home().join(p))
}
async fn nonempty(path: PathBuf) -> bool {
    tokio::fs::metadata(path)
        .await
        .is_ok_and(|m| m.is_file() && m.len() > 0)
}
fn env_set(name: &str) -> bool {
    std::env::var(name).is_ok_and(|s| !s.trim().is_empty())
}

fn managed_grok() -> Vec<PathBuf> {
    let root = kotoyose_runtime::home::state_path("tools/grok");
    let mut paths: Vec<_> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path().join("grok"))
        .filter(|p| p.is_file())
        .collect();
    paths.sort();
    paths
}
pub(crate) fn binary(provider: &str) -> PathBuf {
    let name = match provider {
        "cursor" => "agent",
        "antigravity" => "agy",
        "grok" => match managed_grok().pop() {
            Some(path) => return path,
            None => "grok",
        },
        other => other,
    };
    // Windows では、名前だけでは npm の `.cmd` などを起動できない。
    if cfg!(windows) {
        cli_binary::find(name)
    } else {
        name.into()
    }
}
async fn command(
    bin: &std::path::Path,
    args: &[&str],
    config_env: Option<(&str, &str)>,
    user_home: Option<&str>,
    timeout: Duration,
) -> Option<std::process::Output> {
    let argv = cli_binary::command(bin);
    let mut cmd = tokio::process::Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .args(args)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null());
    if let Some((name, dir)) = config_env {
        cmd.env(name, expand(dir));
    }
    if let Some(dir) = user_home {
        cmd.env("HOME", expand(dir));
    }
    tokio::time::timeout(timeout, cmd.output()).await.ok()?.ok()
}
async fn version(bin: &std::path::Path) -> Option<String> {
    let output = command(bin, &["--version"], None, None, Duration::from_secs(3)).await?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text.chars().take(200).collect())
}
async fn file_subscription(conn: &Connection, bin: &std::path::Path) -> Value {
    let AuthConfig::Subscription {
        config_dir,
        home: user_home,
    } = &conn.auth
    else {
        unreachable!()
    };
    let p = provider(conn);
    if !matches!(p, "claude" | "codex" | "cursor" | "grok" | "antigravity") {
        return json!({"auth":"unknown","cli_version":null,"detail":"No subscription probe for this provider"});
    }
    let (cli_version, authenticated) = tokio::join!(version(bin), async {
        let root = config_dir
            .as_deref()
            .or(user_home.as_deref())
            .map(expand)
            .unwrap_or_else(|| {
                home().join(match p {
                    "claude" => ".claude",
                    "codex" => ".codex",
                    "cursor" => ".cursor",
                    "antigravity" => ".config/agy",
                    "grok" => ".config/grok",
                    _ => ".config",
                })
            });
        let names: &[&str] = match p {
            "claude" => &[".credentials.json"],
            "codex" => &["auth.json"],
            "cursor" => &["auth.json", "credentials.json"],
            "grok" => &["credentials.json", "auth.json"],
            "antigravity" => &[
                "auth.json",
                "credentials.json",
                "state.json",
                "User/globalStorage/state.vscdb",
            ],
            _ => &[],
        };
        let mut authenticated = join_all(names.iter().map(|n| nonempty(root.join(n))))
            .await
            .into_iter()
            .any(|v| v);
        if p == "claude" {
            authenticated |= env_set("CLAUDE_CODE_OAUTH_TOKEN") || env_set("ANTHROPIC_API_KEY");
        }
        if p == "cursor"
            && let Some(output) = command(
                bin,
                &["status", "--format", "json"],
                config_dir.as_deref().map(|dir| ("CURSOR_CONFIG_DIR", dir)),
                user_home.as_deref().or(config_dir.as_deref()),
                Duration::from_secs(12),
            )
            .await
        {
            authenticated = serde_json::from_slice::<Value>(&output.stdout)
                .ok()
                .is_some_and(|v| v["isAuthenticated"] == true);
        }
        if p == "grok"
            && !authenticated
            && let Some(output) = command(
                bin,
                &["models"],
                config_dir.as_deref().map(|dir| ("GROK_HOME", dir)),
                user_home.as_deref().or(config_dir.as_deref()),
                Duration::from_secs(12),
            )
            .await
        {
            let rejected = String::from_utf8_lossy(&output.stdout)
                .to_lowercase()
                .contains("not authenticated")
                || String::from_utf8_lossy(&output.stderr)
                    .to_lowercase()
                    .contains("not authenticated");
            authenticated = output.status.success() && !rejected;
        }
        authenticated
    });
    json!({"auth":if authenticated {"ok"} else {"logged_out"}, "cli_version":cli_version,"quota":[]})
}
/// PATH または指定パスに実行可能なファイルがあるか検査する。実行はしない。
pub(crate) fn binary_available(bin: &std::path::Path) -> bool {
    cli_binary::available(bin)
}

async fn subscription(conn: &Connection, bin: &std::path::Path) -> Value {
    use kotoyose_runtime::quota::{QuotaProbeRequest, probe_quota};
    let AuthConfig::Subscription {
        config_dir,
        home: user_home,
    } = &conn.auth
    else {
        unreachable!()
    };
    let p = provider(conn);
    if p == "cursor" {
        return file_subscription(conn, bin).await;
    }
    if p == "claude" && config_dir.is_none() && user_home.is_none() {
        return json!({"auth": if env_set("CLAUDE_CODE_OAUTH_TOKEN") || env_set("ANTHROPIC_API_KEY") {"ok"} else {"unknown"}, "quota":[], "cli_version":version(bin).await});
    }
    let mut env = std::collections::BTreeMap::new();
    let config = if p == "claude" {
        config_dir.as_deref()
    } else {
        config_dir.as_deref().or(user_home.as_deref())
    }
    .map(expand);
    let user = user_home.as_deref().or(config_dir.as_deref()).map(expand);
    let key = match p {
        "claude" => Some("CLAUDE_CONFIG_DIR"),
        "codex" => Some("CODEX_HOME"),
        "grok" => Some("GROK_HOME"),
        _ => None,
    };
    if let (Some(key), Some(root)) = (key, config.as_ref()) {
        env.insert(key.into(), root.to_string_lossy().into_owned());
    }
    let user = if p == "claude" {
        user_home.as_deref().map(expand)
    } else {
        user
    };
    if let Some(root) = user.filter(|_| matches!(p, "grok" | "antigravity" | "claude")) {
        env.insert("HOME".into(), root.to_string_lossy().into_owned());
    }
    let mut argv = cli_binary::command(bin);
    let req = QuotaProbeRequest {
        provider: p.into(),
        binary: argv.remove(0).into(),
        prefix_args: argv,
        env,
        auth_file: if p == "codex" {
            Some(
                config
                    .unwrap_or_else(|| home().join(".codex"))
                    .join("auth.json"),
            )
        } else {
            None
        },
        fetch_quota: conn.show_quota,
        timeout: Duration::from_secs(if matches!(p, "claude" | "antigravity") {
            35
        } else {
            20
        }),
    };
    let (cli_version, result) = tokio::join!(version(bin), probe_quota(&req));
    if cli_version.is_none()
        && result.auth == "unknown"
        && result.quota.is_empty()
        && result.last_error.as_deref() == Some("Quota probe failed")
        && !binary_available(bin)
    {
        return file_subscription(conn, bin).await;
    }
    let mut result = serde_json::to_value(result).expect("quota result");
    result["cli_version"] = json!(cli_version);
    result
}

fn canonical_auth(value: &Value) -> Value {
    if matches!(value.as_str(), Some("ok" | "expiring" | "expired")) {
        return value.clone();
    }
    match LoginState::deserialize(value).unwrap_or(LoginState::Unknown) {
        LoginState::LoggedIn => json!("ok"),
        state => json!(state),
    }
}

async fn child_probe(state: &AppState, conn: &Connection, name: &str) -> Value {
    let p = provider(conn);
    let profile = conn.provider.as_deref().filter(|profile| *profile != p);
    if conn.show_quota
        && let Some(cmd) = kotoyose_runtime::quota::pinned_quota_command(p)
        && let Ok((kind, mut val)) = state
            .child_hub
            .request_control_typed(
                name,
                "quota",
                json!({"provider":p,"profile":profile,"command":cmd}),
                Duration::from_secs(60),
                Some("quota_cancel"),
            )
            .await
        && kind == "quota_result"
    {
        val["auth"] = canonical_auth(&val["auth"]);
        let mut result = json!({"quota":[]});
        for key in [
            "auth",
            "quota",
            "quota_source",
            "plan",
            "expires_at",
            "last_error",
        ] {
            if let Some(value) = val.get(key) {
                result[key] = value.clone();
            }
        }
        return result;
    }
    let Some(check) = kotoyose_runtime::login::status_check(p) else {
        return json!({"auth":"unknown","quota":[],"last_error":"Unsupported status provider"});
    };
    match state
        .child_hub
        .request_control_typed(
            name,
            "status",
            json!({"provider":p,"profile":profile,"command":check.argv}),
            Duration::from_secs(u64::from(check.timeout_seconds)),
            Some("status_cancel"),
        )
        .await
    {
        Ok((kind, val)) if kind == "status_result" => {
            json!({"auth":canonical_auth(&val["state"]),"quota":[]})
        }
        _ => json!({"auth":"unknown","quota":[],"last_error":"Child status unavailable"}),
    }
}

/// レジストリと現在の接続から、待ち時間なしで Child の状態を組み立てる。
fn child_presence(state: &AppState, name: &str) -> Value {
    let record = state
        .registered_children()
        .into_iter()
        .find(|child| child["name"] == name);
    let online = state.child_hub.names().iter().any(|n| n == name);
    let status = if record.as_ref().is_some_and(|r| r["revoked"] == true) {
        "revoked"
    } else if online {
        "online"
    } else if record
        .as_ref()
        .is_some_and(|r| !r["last_heartbeat"].is_null())
    {
        "disconnected"
    } else {
        "waiting"
    };
    json!({"child":name,"child_state":status,"last_heartbeat":record.map(|r| r["last_heartbeat"].clone())})
}

/// probe の結果がまだない状態。Child の場合は現在の接続状態を含める。
fn unchecked_state(presence: Option<&Value>) -> Value {
    let mut result = json!({"auth":"unknown","cli_version":null,"quota":[]});
    if let Some(presence) = presence.and_then(Value::as_object) {
        result
            .as_object_mut()
            .expect("state object")
            .extend(presence.clone());
    }
    result
}

async fn live_state(state: &AppState, id: &str, conn: &Connection, on: &Placement) -> Value {
    if let Placement::Child(name) = on {
        let presence = child_presence(state, name);
        let mut result = if presence["child_state"] == "online" {
            child_probe(state, conn, name).await
        } else {
            json!({"auth":"unknown","quota":[],"last_error":"Child unreachable"})
        };
        for key in ["child", "child_state", "last_heartbeat"] {
            result[key] = presence[key].clone();
        }
        return result;
    }
    match &conn.auth {
        AuthConfig::Subscription {
            config_dir,
            home: user_home,
        } => {
            if provider(conn) == "claude" && config_dir.is_none() && user_home.is_none() {
                let reference = state
                    .config
                    .read()
                    .await
                    .settings
                    .get("migration_v1_subscription_secrets")
                    .and_then(|v| v.get(id))
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                let token = resolve_secret(state, reference.as_deref(), None).await;
                let configured = token.is_some()
                    || env_set("CLAUDE_CODE_OAUTH_TOKEN")
                    || env_set("ANTHROPIC_API_KEY");
                return json!({"auth": if configured { "ok" } else { "unknown" }, "cli_version": version(&binary(provider(conn))).await, "quota": []});
            }
            subscription(conn, &binary(provider(conn))).await
        }
        AuthConfig::LocalLlm { .. } => json!({"auth":"ok","cli_version":null}),
        // bridge は変換先の接続が状態を持つ。変換先の確認結果を使う。
        AuthConfig::Bridge { .. } => {
            let config = state.config.read().await.clone();
            match kotoyose_domain::resolve::bridge_target(&config, conn) {
                Some((target_id, target)) => {
                    let target_on = place(&config, target_id, target);
                    Box::pin(live_state(state, target_id, target, &target_on)).await
                }
                None => json!({"auth":"unknown","cli_version":null,"quota":[]}),
            }
        }
        AuthConfig::ApiKey {
            secret,
            env,
            base_url,
            ..
        } => {
            // `/models` を持たない相手 (プリセットの `models_endpoint: false`) には、確認の要求を出さない。
            if base_url
                .as_deref()
                .and_then(|url| kotoyose_domain::presets::preset_for(url, conn.driver))
                .is_some_and(|preset| !preset.models_endpoint)
            {
                return json!({"auth":"unknown","cli_version":null,"quota":[]});
            }
            // 設定にないキーの行を捨て、残量の API (OpenRouter) は接続の確認と同じタイミングでキーごとに読む。
            crate::key_usage::prune(state).await;
            let (status, ()) = tokio::join!(
                async {
                    if conn.auth.has_key_list() {
                        return probe_key_list(state, id, conn).await;
                    }
                    let Some(key) = resolve_secret(state, secret.as_deref(), env.as_deref()).await
                    else {
                        return json!({"auth":"unknown","cli_version":null,"quota":[]});
                    };
                    probe_api_key(conn.driver == Driver::Claude, base_url.as_deref(), &key).await
                },
                crate::openrouter_key::refresh(state, id, conn)
            );
            status
        }
    }
}
fn cache_key(state: &AppState, id: &str, conn: &Connection, on: &Placement) -> String {
    let child_online = match on {
        Placement::Child(name) => state.child_hub.names().contains(name),
        _ => false,
    };
    probe_cache::key(id, conn, on, child_online)
}

fn stamp_checked(conn: &Connection, status: &mut Value) {
    if !(matches!(conn.auth, AuthConfig::ApiKey { .. })
        && status["auth"] == "unknown"
        && status["last_error"].is_null())
    {
        status["checked_at"] = json!(chrono::Utc::now().to_rfc3339());
    }
}

async fn probe_status(state: &AppState, id: &str, conn: &Connection, on: &Placement) -> Value {
    let started = std::time::Instant::now();
    let mut status = live_state(state, id, conn, on).await;
    // 確認中に記録された認証失敗は、今回の probe より新しい状態として残す。
    if conn.show_quota
        && status["quota_source"].is_string()
        && status["last_error"].is_null()
        && matches!(status["auth"].as_str(), Some("ok" | "expiring" | "expired"))
    {
        state
            .auth_failures
            .write()
            .await
            .retain(|connection, failed| connection != id || *failed >= started);
    }
    stamp_checked(conn, &mut status);
    status
}

/// 接続の状態を今すぐ読む。残量を画面に出さない設定でも読む。接続が無ければ `None`。
pub(crate) async fn fresh_status(state: &AppState, id: &str) -> Option<Value> {
    let config = state.config.read().await.clone();
    let conn = config.connections.get(id)?;
    let on = place(&config, id, conn);
    if !conn.show_quota {
        let mut conn = conn.clone();
        conn.show_quota = true;
        return Some(probe_status(state, id, &conn, &on).await);
    }
    let ticket = state.provider_cache.read().await.ticket(id);
    let status = probe_status(state, id, conn, &on).await;
    let key = cache_key(state, id, conn, &on);
    state
        .provider_cache
        .write()
        .await
        .store(ticket, id, key, status.clone());
    Some(status)
}

async fn row(
    state: &AppState,
    config: &ConfigV2,
    id: &str,
    conn: &Connection,
    mut status: Value,
    checking: bool,
) -> Value {
    // bridge は変換先の認証失敗・キーの表を使う。
    let (source_id, source) =
        kotoyose_domain::resolve::bridge_target(config, conn).unwrap_or((id, conn));
    if status["auth"] != "logged_out" && state.auth_failures.read().await.contains_key(source_id) {
        status["auth"] = json!("login_required");
    }
    let mut result = connection_view(config, id, conn);
    result["state"] = status;
    if !result["state"]["quota"].is_array() {
        result["state"]["quota"] = json!([]);
    }
    result["state"]["checking"] = json!(checking);
    // Child 上の接続は、モデル一覧の取得状態 (取っていない理由を含む) を付ける。
    if let Some(listing) = state
        .model_listing
        .cli
        .child_status(&state.child_hub, id, conn)
    {
        result["model_list"] = listing;
    }
    // API キー接続は、キーごとの表を付ける。CLI の残量がなければ、次に使われるキーの窓を残量として出す。
    if let Some(keys) = crate::key_table::rows(state, source_id, source).await {
        if conn.show_quota
            && result["state"]["quota"]
                .as_array()
                .is_some_and(|quota| quota.is_empty())
            && let Some(next) = crate::key_table::next_key(&keys)
        {
            let windows = crate::key_table::quota_windows(next);
            if !windows.is_empty() {
                result["state"]["quota"] = json!(windows);
                result["state"]["quota_source"] = json!(next.source);
            }
        }
        result["keys"] = json!(keys);
    }
    result
}

/// 新しいキャッシュがなければ probe の完了を待つ。
async fn view(state: &AppState, config: &ConfigV2, id: &str, conn: &Connection) -> Value {
    let on = place(config, id, conn);
    let key = cache_key(state, id, conn, &on);
    let (ticket, cached) = {
        let cache = state.provider_cache.read().await;
        (cache.ticket(id), cache.lookup(&key))
    };
    let status = if let Lookup::Fresh(status) = cached {
        status
    } else {
        let status = probe_status(state, id, conn, &on).await;
        state
            .provider_cache
            .write()
            .await
            .store(ticket, id, key, status.clone());
        status
    };
    row(state, config, id, conn, status, false).await
}

/// probe を待たずに返す。新しい値がなければ裏で確認を始め、`checking` を立てる。
async fn cached_view(
    state: &Arc<AppState>,
    config: &ConfigV2,
    id: &str,
    conn: &Connection,
) -> Value {
    let on = place(config, id, conn);
    let presence = match &on {
        Placement::Child(name) => Some(child_presence(state, name)),
        _ => None,
    };
    if presence
        .as_ref()
        .is_some_and(|p| p["child_state"] != "online")
    {
        return row(
            state,
            config,
            id,
            conn,
            unchecked_state(presence.as_ref()),
            false,
        )
        .await;
    }
    let key = cache_key(state, id, conn, &on);
    let cached = state.provider_cache.read().await.lookup(&key);
    let (status, checking) = match cached {
        Lookup::Fresh(status) => (status, false),
        Lookup::Stale(status) => (status, true),
        Lookup::Missing => (unchecked_state(presence.as_ref()), true),
    };
    if checking {
        let fallback = unchecked_state(presence.as_ref());
        spawn_probe(state, key, id.to_owned(), conn.clone(), on, fallback).await;
    }
    row(state, config, id, conn, status, checking).await
}

/// 同じキーの確認が動いていなければ開始する。失敗や時間切れもキャッシュに残す。
async fn spawn_probe(
    state: &Arc<AppState>,
    key: String,
    id: String,
    conn: Connection,
    on: Placement,
    mut fallback: Value,
) {
    let ticket = {
        let mut inflight = state.probe_inflight.lock().await;
        let cache = state.provider_cache.read().await;
        // probe は保存してから in-flight を外すため、ここで再確認すれば二重起動しない。
        if matches!(cache.lookup(&key), Lookup::Fresh(_)) || !inflight.insert(key.clone()) {
            return;
        }
        cache.ticket(&id)
    };
    let state = state.clone();
    tokio::spawn(async move {
        // probe を別タスクにして、panic しても in-flight を外せるようにする。
        let probe = tokio::spawn({
            let (state, id, conn) = (state.clone(), id.clone(), conn.clone());
            async move {
                tokio::time::timeout(
                    BACKGROUND_PROBE_TIMEOUT,
                    probe_status(&state, &id, &conn, &on),
                )
                .await
            }
        });
        let status = match probe.await {
            Ok(Ok(status)) => status,
            _ => {
                tracing::warn!(connection = %id, "background provider probe did not complete");
                fallback["last_error"] = json!("Status check failed");
                stamp_checked(&conn, &mut fallback);
                fallback
            }
        };
        state
            .provider_cache
            .write()
            .await
            .store(ticket, &id, key.clone(), status);
        state.probe_inflight.lock().await.remove(&key);
    });
}

async fn probed_rows(state: &AppState) -> Value {
    let config = state.config.read().await.clone();
    let rows = join_all(
        config
            .connections
            .iter()
            .map(|(id, conn)| view(state, &config, id, conn)),
    )
    .await;
    json!({"connections":rows})
}

/// `quota_of` の接続は、残量を Dashboard に出さない設定でも読む。
async fn cached_rows(state: &Arc<AppState>, quota_of: Option<&str>) -> Value {
    let config = state.config.read().await.clone();
    let rows = join_all(config.connections.iter().map(|(id, conn)| {
        let config = &config;
        async move {
            if conn.show_quota || quota_of != Some(id.as_str()) {
                return cached_view(state, config, id, conn).await;
            }
            let mut read = conn.clone();
            read.show_quota = true;
            let mut row = cached_view(state, config, id, &read).await;
            // 変えたのは読み方だけなので、設定の値はそのまま返す。
            row["show_quota"] = json!(false);
            row
        }
    }))
    .await;
    json!({"connections":rows})
}

/// 全接続の状態確認を裏で始める。確認の完了は待たない。
pub async fn warm_provider_cache(state: Arc<AppState>) {
    cached_rows(&state, None).await;
}

fn query_flag<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    match String::deserialize(deserializer)?.as_str() {
        "1" | "true" => Ok(true),
        "0" | "false" => Ok(false),
        _ => Err(D::Error::custom("expected 1, 0, true, or false")),
    }
}

#[derive(Deserialize, Default)]
pub struct ConnectionsQuery {
    /// probe を待たず、キャッシュと確認中の状態を返す。
    #[serde(default, deserialize_with = "query_flag")]
    pub cached: bool,
    /// `cached` のとき、`show_quota` が off でも残量を読む接続 (Chat で選んでいるもの)。
    #[serde(default)]
    pub quota_of: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct RefreshQuery {
    /// 再確認を裏で始め、完了を待たずに返す。
    #[serde(default, rename = "async", deserialize_with = "query_flag")]
    pub async_mode: bool,
}

/// Console 用の配列と状態を返す。成功は 5 分、失敗は 30 秒間再利用する。
/// `cached` では期限切れの値も `checking` 付きで返し、裏で更新する。
pub async fn connections(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Query(query): Query<ConnectionsQuery>,
) -> Json<Value> {
    Json(if query.cached {
        cached_rows(&state, query.quota_of.as_deref()).await
    } else {
        probed_rows(&state).await
    })
}
/// 同梱の API キー接続プリセットと、claude driver の env の許可リストを返す (Admin のみ)。
pub async fn presets(_admin: RequireAdmin) -> Json<Value> {
    Json(json!({
        "presets": kotoyose_domain::api_presets(),
        "claude_env_allowlist": kotoyose_domain::claude_env_allowlist(),
    }))
}
/// Admin + CSRF でキャッシュを無効化し、秘密値を含まない状態を返す。
pub async fn probe(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let config = state.config.read().await.clone();
    let conn = config
        .connections
        .get(&name)
        .ok_or_else(|| AppError::new(StatusCode::NOT_FOUND, "connection not found"))?;
    state.provider_cache.write().await.invalidate(&name);
    // 同じ接続の CLI のモデル一覧も裏で取り直す (待たない)。
    crate::cli_listing::recheck(&state, Some(&name)).await;
    let row = view(&state, &config, &name, conn).await;
    Ok(Json(
        json!({"status":"ok","state":row["state"],"connection":row}),
    ))
}

pub(super) fn parse_connection(mut body: Value) -> Result<Connection, AppError> {
    if body
        .get("claude_env")
        .is_some_and(|v| !v.is_null() && !v.is_object())
    {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "claude_env must be an object",
        ));
    }
    if body.get("on").is_some_and(Value::is_null) {
        body.as_object_mut()
            .expect("on requires an object")
            .remove("on");
    }
    if body.get("driver").is_none() {
        let p = body["profile"]
            .as_str()
            .or(body["provider"].as_str())
            .unwrap_or("")
            .to_owned();
        let driver = match p.as_str() {
            "claude" => "claude",
            "codex" => "codex",
            "anthropic" => "claude",
            "agy" | "agy-cli" | "antigravity" | "antigravity-cli" | "cursor" | "cursor-cli"
            | "grok" | "grok-cli" | "grok-build" => "acp",
            "openai" | "local" | "openai_compat" => "openai",
            _ => {
                return Err(AppError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "unsupported provider",
                ));
            }
        };
        let auth = match body["kind"].as_str() {
            Some("subscription") => {
                json!({"kind":"subscription","config_dir":body["config_dir"],"home":body["home"]})
            }
            Some("api_key") => {
                json!({"kind":"api_key","secret":body["secret"],"env":body["env"],"base_url":body["base_url"],"keys":body["keys"]})
            }
            Some("endpoint" | "local_llm") => {
                json!({"kind":"local_llm","base_url":body.get("base_url").or(body.get("endpoint")).cloned().unwrap_or(Value::Null)})
            }
            _ => {
                return Err(AppError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid connection kind",
                ));
            }
        };
        body = json!({"driver":driver,"provider":p,"auth":auth,"on":body.get("on").cloned().unwrap_or(json!("local")),"data_policy":body.get("data_policy").cloned().unwrap_or(json!("no_training")),"show_quota":body.get("show_quota").cloned().unwrap_or(json!(true)),"artifacts":body.get("artifacts").cloned().unwrap_or(json!(false)),"env":body.get("claude_env").filter(|v| v.is_object()).cloned().unwrap_or(json!({}))});
    }
    serde_json::from_value(body)
        .map_err(|_| AppError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid connection"))
}
/// place が 1 つも無いと、接続を足しても Chat が始められない。この Host で動く接続なら `host` の place も作る。
fn add_first_place(config: &mut ConfigV2, on: &Placement) {
    let isolation = match on {
        Placement::Local => Isolation::Local,
        Placement::Isolated => Isolation::Isolated,
        Placement::Child(_) => return,
    };
    if config.places.is_empty() {
        config.places.insert(
            "host".into(),
            Place {
                on: Machine::Host,
                isolation,
                cwd: None,
                roots: vec!["~".into()],
                description: None,
            },
        );
    }
}

/// `name` の接続を入れた設定。保存はしない。
pub(super) fn with_connection(config: &ConfigV2, name: &str, conn: &Connection) -> ConfigV2 {
    let mut next = config.clone();
    next.connections.insert(name.to_owned(), conn.clone());
    add_first_place(&mut next, &conn.on);
    next
}

/// まだ保存していない接続の状態。残量は読まない。
pub(super) async fn draft_state(
    state: &AppState,
    id: &str,
    conn: &Connection,
    on: &Placement,
) -> Value {
    if let AuthConfig::LocalLlm { base_url, .. } = &conn.auth {
        return endpoint_state(base_url).await;
    }
    let mut conn = conn.clone();
    conn.show_quota = false;
    live_state(state, id, &conn, on).await
}

/// ローカルの LLM が応答するか。返事の内容は問わない。
async fn endpoint_state(base_url: &str) -> Value {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let answered = match super::admin_provider_auth::safe_client() {
        Ok(client) => client.get(url).send().await.is_ok(),
        Err(_) => false,
    };
    if answered {
        json!({"auth":"ok"})
    } else {
        json!({"auth":"unknown","last_error":"API endpoint unreachable"})
    }
}

/// Admin + CSRF で、まだ保存していない接続が使えるかを確かめる。設定は変えない。
pub async fn check_connection(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    parts: Parts,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let conn = parse_connection(body)?;
    let config = state.config.read().await.clone();
    with_connection(&config, &name, &conn).validate()?;
    let on = place(&config, &name, &conn);
    let result = draft_state(&state, &name, &conn, &on).await;
    Ok(Json(
        json!({"auth": result["auth"], "last_error": result["last_error"]}),
    ))
}

/// v2 と Console フォームを受理し、検証・永続化後に表示用接続を返す。
pub async fn put_connection(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    parts: Parts,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let secret_supplied = body.get("secret").is_some();
    let subscription_secret = body
        .get("secret")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    let conn = parse_connection(body)?;
    let config = {
        let mut guard = state.config.write().await;
        if parts.method == axum::http::Method::POST && guard.connections.contains_key(&name) {
            return Err(AppError::new(
                StatusCode::CONFLICT,
                "connection already exists",
            ));
        }
        let mut next = with_connection(&guard, &name, &conn);
        // v2 の認証型にない subscription secret は、移行ツールと同じ参照領域で保持する。
        // 実行時認証の保証には使わず、プローブはファイル・環境変数で判定する。
        let metadata_key = "migration_v1_subscription_secrets";
        if matches!(conn.auth, AuthConfig::Subscription { .. })
            && let Some(secret) = subscription_secret
        {
            let metadata = next
                .settings
                .entry(metadata_key.into())
                .or_insert_with(|| serde_yaml_ng::Value::Mapping(Default::default()));
            let map = metadata.as_mapping_mut().ok_or_else(|| {
                AppError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid subscription secret references",
                )
            })?;
            map.insert(
                serde_yaml_ng::Value::String(name.clone()),
                serde_yaml_ng::Value::String(secret),
            );
        } else if (secret_supplied || !matches!(conn.auth, AuthConfig::Subscription { .. }))
            && let Some(metadata) = next
                .settings
                .get_mut(metadata_key)
                .and_then(serde_yaml_ng::Value::as_mapping_mut)
        {
            metadata.remove(serde_yaml_ng::Value::String(name.clone()));
        }
        *guard = state.commit_config(next).await?;
        guard.clone()
    };
    state.auth_failures.write().await.remove(&name);
    // 状態の確認は CLI を起動するので、保存の応答では待たない。ほかの接続は前の値を出したまま確かめ直す。
    {
        let mut cache = state.provider_cache.write().await;
        cache.invalidate(&name);
        cache.mark_stale();
    }
    Ok(Json(
        json!({"status":"ok","name":name,"connection":cached_view(&state,&config,&name,&config.connections[&name]).await}),
    ))
}

pub(crate) fn catalog() -> Value {
    let mut map = serde_json::Map::new();
    for (id, provider) in [
        ("claude.agent-sdk", "claude"),
        ("codex.app-server", "codex"),
        ("cli.acp", "print_cli"),
        ("cli.print", "print_cli"),
        ("openai", "openai"),
    ] {
        map.insert(
            id.into(),
            json!({"provider":provider,"places":{"local":{},"child":{},"isolated":{}}}),
        );
    }
    json!({"drivers":map})
}
pub(crate) async fn machine_drivers() -> Value {
    let probes = join_all(
        ["claude", "codex", "cursor", "antigravity", "grok"]
            .iter()
            .map(|p| async move {
                let bin = binary(p);
                (bin.clone(), version(&bin).await)
            }),
    )
    .await;
    let mut map = serde_json::Map::new();
    for (id, index) in [
        ("claude.agent-sdk", 0),
        ("codex.app-server", 1),
        ("cli.acp", 2),
        ("cli.print", 2),
    ] {
        let selected = if index == 2 {
            probes[2..]
                .iter()
                .find(|(_, v)| v.is_some())
                .unwrap_or(&probes[2])
        } else {
            &probes[index]
        };
        let installed = selected.1.is_some();
        map.insert(id.into(),json!({"installed":installed,"available":installed,"cli_binary":if installed {Some(selected.0.to_string_lossy())} else {None},"cli_version":selected.1}));
    }
    map.insert(
        "openai".into(),
        json!({"installed":true,"available":true,"cli_version":null}),
    );
    Value::Object(map)
}
/// 管理対象 CLI の導入状態とフォーム用の公開プロファイルを返す。
pub async fn tools(_admin: RequireAdmin) -> Json<Value> {
    let tools = join_all(managed_grok().into_iter().map(|path| async move { let v = version(&path).await; json!({"profile":"grok-build","provider":"grok","version":path.parent().and_then(|p|p.file_name()).map(|n|n.to_string_lossy()),"installed":v.is_some(),"path":path,"binary_version":v}) })).await;
    Json(
        json!({"tools":tools,"connections":{"claude":{"child_login":true,"host_login":true},"codex":{"child_login":true,"host_login":true},"cursor":{"profile":"cursor-cli","child_login":true,"host_login":true},"antigravity":{"profile":"agy-cli","child_login":true,"host_login":true},"grok":{"profile":"grok-build","child_login":true,"host_login":true}}}),
    )
}
/// 秘密設定は参照または表示用ヒントにし、内部の移行情報を除外する。
pub(crate) fn mask_settings(settings: &kotoyose_domain::Settings) -> Value {
    let mut result = json!(settings);
    let map = result.as_object_mut().expect("settings object");
    map.remove("migration_v1_subscription_secrets");
    mask_setting_values(&mut result);

    result
}

/// Admin + CSRF で全接続を再確認する。`async` では直前の値を残して裏で更新する。
pub async fn refresh(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Query(query): Query<RefreshQuery>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    // 全接続の CLI のモデル一覧も裏で取り直す (待たない)。
    crate::cli_listing::recheck(&state, None).await;
    Ok(Json(if query.async_mode {
        state.provider_cache.write().await.mark_stale();
        cached_rows(&state, None).await
    } else {
        state.provider_cache.write().await.clear();
        probed_rows(&state).await
    }))
}

/// Admin + CSRF で provider_order を更新する。文字列の配列と他キーのない本文を要求する。
pub async fn put_settings(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let mut updates: kotoyose_domain::Settings = serde_json::from_value(body)
        .map_err(|_| AppError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid settings"))?;
    let order = updates.remove("provider_order");
    if !updates.is_empty() {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "only provider_order can be updated",
        ));
    }
    let order = order
        .filter(|value| {
            value
                .as_sequence()
                .is_some_and(|items| items.iter().all(|item| item.as_str().is_some()))
        })
        .ok_or_else(|| {
            AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "provider_order must be an array of strings",
            )
        })?;
    let mut guard = state.config.write().await;
    let mut next = guard.clone();
    next.settings.insert("provider_order".into(), order);
    *guard = state.commit_config(next).await?;
    Ok(Json(
        json!({"status":"ok","settings":mask_settings(&guard.settings),"provider_order":guard.settings.get("provider_order")}),
    ))
}

#[cfg(all(test, unix))]
mod tests;

mod masking;
pub(crate) use masking::mask_inline_secrets;
use masking::mask_setting_values;

#[cfg(test)]
mod audit_mask_tests;

#[cfg(test)]
mod status_tests;
