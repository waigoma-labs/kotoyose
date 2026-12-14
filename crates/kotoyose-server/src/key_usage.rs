//! API キーごとの実行時の状態 (メモリのみ。Host の再起動で消える)。
//! 鍵は `{connection}#{key}` (`kotoyose_domain::resolve::key_state_id`)。1 本だけの接続は、名前 `default`
//! (`DEFAULT_KEY_NAME`) のキーとして同じ形で持つ (`keys` の接続の `KEY_NAME` の記録とは別で、記録は複数キーのときだけ)。
//! cooldown は `AppState::pool_state` が持つので、ここでは二重に持たない。
//! 持つのは設定に書かれたキーの行だけ (sink と確認の書き込み先が設定済みのキーに限られる) で、行が増え続けない。
use crate::state::AppState;
use chrono::{DateTime, Utc};
use kotoyose_runtime::{RateLimitSink, RateLimitSnapshot};
use std::{collections::BTreeMap, collections::HashMap, sync::Arc};
use tokio::sync::RwLock;

/// キーの状態。`Rejected` は 401/403 で拒否されたキーで、そのキーでの成功か再確認で消える。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyStatus {
    #[default]
    Unknown,
    Ok,
    Rejected,
}

/// 残量の窓 1 件。名前は `requests_day` / `tokens_minute` / `requests` / `credits` / `free_requests_day` / `usage_daily` など。
#[derive(Debug, Default, Clone, PartialEq, serde::Serialize)]
pub struct KeyWindow {
    pub remaining: Option<f64>,
    pub limit: Option<f64>,
    /// 使った量 (残りが分からない窓、`usage_daily` など)。
    pub used: Option<f64>,
    pub resets_at: Option<DateTime<Utc>>,
    /// 日時でない回復の目安 (OpenRouter の `limit_reset`: `daily` など)。
    pub resets_text: Option<String>,
    /// 値の出どころ (`headers` / `openrouter_key`)。
    pub source: String,
}

/// 1 本のキーの状態。
#[derive(Debug, Default, Clone)]
pub struct KeyUsage {
    pub status: KeyStatus,
    /// 窓の名前順 (表示の並びを安定させる)。同じ名前の窓は新しい値で置き換える。
    pub windows: BTreeMap<String, KeyWindow>,
    pub updated_at: Option<DateTime<Utc>>,
    /// 最後に窓を更新した出どころ。
    pub source: Option<String>,
    /// OpenRouter の無料枠のキーか (`/api/v1/key`)。
    pub is_free_tier: Option<bool>,
}

pub(crate) type KeyUsageMap = Arc<RwLock<HashMap<String, KeyUsage>>>;

/// キーの状態を書き換える。行がなければ作る。
pub(crate) async fn set_status(state: &AppState, connection: &str, key: &str, status: KeyStatus) {
    let id = kotoyose_domain::resolve::key_state_id(connection, key);
    state.key_usage.write().await.entry(id).or_default().status = status;
}

/// 窓を入れ、`updated_at` と `source` を更新する。`is_free_tier` は渡されたときだけ更新する。
pub(crate) fn merge_windows(
    usage: &mut KeyUsage,
    windows: impl IntoIterator<Item = (String, KeyWindow)>,
    source: &str,
    is_free_tier: Option<bool>,
    now: DateTime<Utc>,
) {
    usage.windows.extend(windows);
    usage.updated_at = Some(now);
    usage.source = Some(source.to_owned());
    if is_free_tier.is_some() {
        usage.is_free_tier = is_free_tier;
    }
}

/// Groq の窓は、requests が 1 日、tokens が 1 分の上限。プリセットが Groq の接続だけ期間を名前に入れる。
fn window_name(name: &str, groq: bool) -> String {
    match (groq, name) {
        (true, "requests") => "requests_day".into(),
        (true, "tokens") => "tokens_minute".into(),
        _ => name.into(),
    }
}

/// 受け取った時刻 `now` より新しい更新がすでにあれば、古い snapshot は捨てる (競合した書き込みの追い越し防止)。
fn apply_snapshot(
    map: &mut HashMap<String, KeyUsage>,
    id: &str,
    snapshot: RateLimitSnapshot,
    groq: bool,
    now: DateTime<Utc>,
) {
    if map
        .get(id)
        .and_then(|usage| usage.updated_at)
        .is_some_and(|updated| updated > now)
    {
        return;
    }
    let windows = snapshot.windows.into_iter().map(|window| {
        (
            window_name(&window.name, groq),
            KeyWindow {
                remaining: window.remaining,
                limit: window.limit,
                resets_at: window.resets_at,
                source: snapshot.source.clone(),
                ..Default::default()
            },
        )
    });
    merge_windows(
        map.entry(id.to_owned()).or_default(),
        windows,
        &snapshot.source,
        None,
        now,
    );
}

/// 実行するキーに結び付けた sink。driver が応答ヘッダーを受け取った時点で呼ぶ。
struct KeySink {
    usage: KeyUsageMap,
    id: String,
    /// 接続が Groq のプリセットに当たるか (窓の名前に期間を入れる)。
    groq: bool,
}

impl RateLimitSink for KeySink {
    fn record(&self, snapshot: RateLimitSnapshot) {
        let now = Utc::now();
        // 書き込みは短く await をまたがないので、通常は即座に取れる。取れないときだけ裏で書く。
        if let Ok(mut map) = self.usage.try_write() {
            apply_snapshot(&mut map, &self.id, snapshot, self.groq, now);
        } else {
            let (usage, id, groq) = (self.usage.clone(), self.id.clone(), self.groq);
            tokio::spawn(async move {
                apply_snapshot(&mut *usage.write().await, &id, snapshot, groq, now);
            });
        }
    }
}

/// API キー接続の実行に渡す sink。`key` は `keys` を持つ接続のキー名で、1 本の接続 (`None`) は `default`。
/// API キー以外の接続、またはキーを持たない接続は `None`。
pub(crate) fn key_sink(
    state: &AppState,
    connection: &kotoyose_domain::Connection,
    connection_id: &str,
    key: Option<&str>,
) -> Option<Arc<dyn RateLimitSink>> {
    if connection.auth.key_entries().is_empty() {
        return None;
    }
    let key = key.unwrap_or(kotoyose_domain::DEFAULT_KEY_NAME);
    Some(Arc::new(KeySink {
        usage: state.key_usage.clone(),
        id: kotoyose_domain::resolve::key_state_id(connection_id, key),
        groq: matches!(&connection.auth, kotoyose_domain::AuthConfig::ApiKey { base_url: Some(url), .. }
            if kotoyose_domain::presets::preset_for(url, connection.driver)
                .is_some_and(|preset| preset.id == "groq")),
    }))
}

/// 設定にないキー (削除・改名した接続やキー) の行を捨てる。再確認のたびに呼び、行が溜まらないようにする。
pub(crate) async fn prune(state: &AppState) {
    let config = state.config.read().await;
    let configured: std::collections::HashSet<String> = config
        .connections
        .iter()
        .flat_map(|(id, connection)| {
            connection
                .auth
                .key_entries()
                .into_iter()
                .map(move |entry| kotoyose_domain::resolve::key_state_id(id, &entry.name))
        })
        .collect();
    drop(config);
    state
        .key_usage
        .write()
        .await
        .retain(|id, _| configured.contains(id));
}

#[cfg(test)]
mod tests {
    use super::*;
    use kotoyose_runtime::RateLimitWindow;

    fn snapshot(name: &str, remaining: f64) -> RateLimitSnapshot {
        RateLimitSnapshot {
            windows: vec![RateLimitWindow {
                name: name.into(),
                remaining: Some(remaining),
                limit: Some(100.0),
                resets_at: None,
            }],
            source: "headers".into(),
        }
    }

    #[test]
    fn snapshots_replace_windows_of_the_same_name_and_keep_the_others() {
        let mut map = HashMap::new();
        let now = Utc::now();
        apply_snapshot(&mut map, "c#k", snapshot("requests_day", 90.0), false, now);
        apply_snapshot(&mut map, "c#k", snapshot("tokens_minute", 5.0), false, now);
        apply_snapshot(&mut map, "c#k", snapshot("requests_day", 80.0), false, now);
        let usage = &map["c#k"];
        assert_eq!(usage.windows["requests_day"].remaining, Some(80.0));
        assert_eq!(usage.windows["tokens_minute"].remaining, Some(5.0));
        assert_eq!(usage.source.as_deref(), Some("headers"));
        assert_eq!(usage.updated_at, Some(now));
        assert_eq!(map.len(), 1);
    }

    #[test]
    fn an_older_snapshot_does_not_overwrite_a_newer_one() {
        let mut map = HashMap::new();
        let now = Utc::now();
        apply_snapshot(&mut map, "c#k", snapshot("requests", 10.0), false, now);
        let earlier = now - chrono::Duration::seconds(5);
        apply_snapshot(&mut map, "c#k", snapshot("requests", 99.0), false, earlier);
        assert_eq!(map["c#k"].windows["requests"].remaining, Some(10.0));
        assert_eq!(map["c#k"].updated_at, Some(now));
    }

    #[test]
    fn groq_connections_name_the_period_and_others_keep_generic_names() {
        let mut map = HashMap::new();
        let now = Utc::now();
        apply_snapshot(&mut map, "g#k", snapshot("requests", 1.0), true, now);
        apply_snapshot(&mut map, "g#k", snapshot("tokens", 1.0), true, now);
        apply_snapshot(&mut map, "o#k", snapshot("requests", 1.0), false, now);
        let names = |id: &str| map[id].windows.keys().cloned().collect::<Vec<_>>();
        assert_eq!(names("g#k"), ["requests_day", "tokens_minute"]);
        assert_eq!(names("o#k"), ["requests"]);
    }

    #[tokio::test]
    async fn rows_for_keys_no_longer_configured_are_pruned() {
        let mut config = kotoyose_domain::ConfigV2::default();
        config.connections.insert(
            "kept".into(),
            serde_json::from_value(serde_json::json!({
                "driver":"openai","provider":"groq","auth":{"kind":"api_key","secret":"s"}
            }))
            .unwrap(),
        );
        let state = AppState::new(
            config,
            None,
            kotoyose_storage::StoragePool::memory(),
            crate::AdminAuthConfig::new("admin", None),
            None,
        );
        for id in ["kept#default", "kept#old", "gone#main"] {
            state
                .key_usage
                .write()
                .await
                .insert(id.into(), KeyUsage::default());
        }
        prune(&state).await;
        let ids: Vec<_> = state.key_usage.read().await.keys().cloned().collect();
        assert_eq!(ids, ["kept#default"]);
    }
}
