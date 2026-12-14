//! 管理 API の接続の応答に出す `keys` の表と、次に使われるキーの窓の `QuotaResult` への変換。
//! 状態は `key_usage` (状態・窓)、`pool_state` (cooldown)、`auth_failures` (1 本の接続の拒否) から表示のときに組み立て、二重に持たない。
use crate::{
    key_usage::{KeyStatus, KeyUsage, KeyWindow},
    state::{AppState, PoolRuntimeState},
};
use chrono::{DateTime, Utc};
use kotoyose_domain::{Connection, resolve};
use kotoyose_protocol::QuotaWindow;
use serde::Serialize;
use std::collections::HashMap;

/// 有効な cooldown 1 件。`model` は対象のモデル、キー全体 (残高切れ) は `*`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct KeyCooldown {
    pub model: String,
    pub until: DateTime<Utc>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct NamedWindow {
    pub name: String,
    #[serde(flatten)]
    pub window: KeyWindow,
}

/// 接続の応答の `keys` の 1 行。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct KeyRow {
    pub name: String,
    pub status: KeyStatus,
    pub cooldowns: Vec<KeyCooldown>,
    pub windows: Vec<NamedWindow>,
    pub updated_at: Option<DateTime<Utc>>,
    pub source: Option<String>,
    pub is_free_tier: Option<bool>,
}

impl KeyRow {
    fn resting(&self) -> bool {
        self.cooldowns.iter().any(|c| c.model == "*")
    }
}

/// `keys` を持つ接続は `{conn}#{key}|…`、1 本の接続は `{conn}|…` の鍵から、有効な cooldown を引く。
fn cooldowns(
    pools: &HashMap<String, PoolRuntimeState>,
    scope: &str,
    now: DateTime<Utc>,
) -> Vec<KeyCooldown> {
    let prefix = format!("{scope}|");
    let mut found: Vec<_> = pools
        .iter()
        .filter_map(|(key, state)| {
            let model = key.strip_prefix(&prefix)?;
            let until = state.cooldown_until.filter(|until| *until > now)?;
            Some(KeyCooldown {
                model: model.to_owned(),
                until,
                reason: state.last_error.clone(),
            })
        })
        .collect();
    found.sort_by(|a, b| a.model.cmp(&b.model));
    found
}

/// 接続のキーの表を組み立てる。API キー接続以外は `None`。
pub(crate) fn build_rows(
    connection: &Connection,
    id: &str,
    usage: &HashMap<String, KeyUsage>,
    pools: &HashMap<String, PoolRuntimeState>,
    single_key_rejected: bool,
    now: DateTime<Utc>,
) -> Option<Vec<KeyRow>> {
    let entries = connection.auth.key_entries();
    if entries.is_empty() {
        return None;
    }
    let multi = connection.auth.has_key_list();
    Some(
        entries
            .into_iter()
            .map(|entry| {
                let state_id = resolve::key_state_id(id, &entry.name);
                let known = usage.get(&state_id).cloned().unwrap_or_default();
                let scope = if multi { state_id } else { id.to_owned() };
                let status = if !multi && single_key_rejected {
                    KeyStatus::Rejected
                } else {
                    known.status
                };
                KeyRow {
                    name: entry.name,
                    status,
                    cooldowns: cooldowns(pools, &scope, now),
                    // 回復時刻を過ぎた窓は古い値なので、報告なしとして出さない。
                    windows: known
                        .windows
                        .into_iter()
                        .filter(|(_, window)| window.resets_at.is_none_or(|at| at > now))
                        .map(|(name, window)| NamedWindow { name, window })
                        .collect(),
                    updated_at: known.updated_at,
                    source: known.source,
                    is_free_tier: known.is_free_tier,
                }
            })
            .collect(),
    )
}

/// 接続のキーの表を、現在の状態から作る。
pub(crate) async fn rows(
    state: &AppState,
    id: &str,
    connection: &Connection,
) -> Option<Vec<KeyRow>> {
    let rejected = state.auth_failures.read().await.contains_key(id);
    let usage = state.key_usage.read().await;
    let pools = state.pool_state.read().await;
    build_rows(connection, id, &usage, &pools, rejected, Utc::now())
}

/// 次に使われるキー。並べた順で、拒否されていない・キー全体の cooldown がないもの。全部だめなら先頭。
pub(crate) fn next_key(rows: &[KeyRow]) -> Option<&KeyRow> {
    rows.iter()
        .find(|row| row.status != KeyStatus::Rejected && !row.resting())
        .or_else(|| rows.first())
}

fn label(name: &str) -> Option<&'static str> {
    Some(match name {
        "requests_day" => "Requests / day",
        "requests" => "Requests",
        "tokens" => "Tokens",
        "tokens_minute" => "Tokens / minute",
        "credits" => "Credits",
        "free_requests_day" => "Free requests / day",
        _ => return None,
    })
}

/// 窓を `QuotaResult` の窓へ変換する。`used_percent` = 1 − 残り / 上限 (百分率)。
/// 上限と、残りか使用量のどちらかがない窓 (`usage_daily` など) は出さない。名前順で並ぶ。
pub(crate) fn quota_windows(row: &KeyRow) -> Vec<QuotaWindow> {
    let windows = row
        .windows
        .iter()
        .filter_map(|NamedWindow { name, window }| {
            let limit = window.limit.filter(|limit| *limit > 0.0)?;
            let ratio = match (window.remaining, window.used) {
                (Some(remaining), _) => 1.0 - remaining / limit,
                (None, Some(used)) => used / limit,
                (None, None) => return None,
            };
            Some(QuotaWindow {
                window: name.clone(),
                used_percent: ratio * 100.0,
                label: label(name).map(str::to_owned),
                resets_at: window.resets_at.map(|at| at.to_rfc3339()),
                resets_text: window.resets_text.clone(),
                source: Some(window.source.clone()),
            })
        })
        .collect();
    kotoyose_runtime::quota::normalize_quota_windows(windows, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kotoyose_domain::{ApiKeyEntry, AuthConfig, Driver};

    fn connection(keys: Option<Vec<&str>>) -> Connection {
        let mut connection: Connection = serde_json::from_value(serde_json::json!({
            "driver":"openai","provider":"groq",
            "auth":{"kind":"api_key","secret":"one"}
        }))
        .unwrap();
        if let Some(names) = keys {
            connection.auth = AuthConfig::ApiKey {
                secret: None,
                env: None,
                base_url: None,
                keys: Some(
                    names
                        .into_iter()
                        .map(|name| ApiKeyEntry {
                            name: name.into(),
                            secret: Some(format!("s-{name}")),
                            env: None,
                        })
                        .collect(),
                ),
            };
        }
        assert_eq!(connection.driver, Driver::Openai);
        connection
    }

    fn window(remaining: f64, limit: f64) -> KeyWindow {
        KeyWindow {
            remaining: Some(remaining),
            limit: Some(limit),
            source: "headers".into(),
            ..Default::default()
        }
    }

    fn rest(until: DateTime<Utc>, error: &str) -> PoolRuntimeState {
        PoolRuntimeState {
            cooldown_until: Some(until),
            last_error: Some(error.into()),
            last_used: None,
        }
    }

    #[test]
    fn rows_list_each_key_with_status_cooldowns_and_windows() {
        let now = Utc::now();
        let later = now + chrono::Duration::seconds(60);
        let connection = connection(Some(vec!["main", "sub"]));
        let usage = HashMap::from([(
            "r#main".to_owned(),
            KeyUsage {
                status: KeyStatus::Ok,
                windows: [("requests_day".to_owned(), window(10.0, 40.0))].into(),
                updated_at: Some(now),
                source: Some("headers".into()),
                is_free_tier: None,
            },
        )]);
        let pools = HashMap::from([
            ("r#main|m1".to_owned(), rest(later, "HTTP 429")),
            ("r#main|*".to_owned(), rest(later, "credits")),
            (
                "r#sub|m1".to_owned(),
                rest(now - chrono::Duration::seconds(1), "old"),
            ),
            ("r#mainx|m1".to_owned(), rest(later, "other key")),
        ]);
        let rows = build_rows(&connection, "r", &usage, &pools, false, now).unwrap();
        assert_eq!(rows.len(), 2);
        let main = &rows[0];
        assert_eq!(main.name, "main");
        assert_eq!(main.status, KeyStatus::Ok);
        let models: Vec<_> = main.cooldowns.iter().map(|c| c.model.as_str()).collect();
        assert_eq!(models, ["*", "m1"]);
        assert_eq!(main.windows[0].name, "requests_day");
        assert_eq!(main.updated_at, Some(now));
        // 期限切れの cooldown は出さない。状態の行がないキーは unknown。
        assert!(rows[1].cooldowns.is_empty());
        assert_eq!(rows[1].status, KeyStatus::Unknown);
    }

    #[test]
    fn a_single_key_connection_is_the_default_key_with_unsuffixed_cooldowns() {
        let now = Utc::now();
        let pools = HashMap::from([(
            "r|m1".to_owned(),
            rest(now + chrono::Duration::seconds(5), "429"),
        )]);
        let usage = HashMap::from([(
            "r#default".to_owned(),
            KeyUsage {
                windows: [("tokens_minute".to_owned(), window(1.0, 2.0))].into(),
                ..Default::default()
            },
        )]);
        let rows = build_rows(&connection(None), "r", &usage, &pools, true, now).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "default");
        assert_eq!(rows[0].status, KeyStatus::Rejected);
        assert_eq!(rows[0].cooldowns[0].model, "m1");
        assert_eq!(rows[0].windows.len(), 1);
    }

    #[test]
    fn local_connections_have_no_keys_table() {
        let connection: Connection = serde_json::from_value(serde_json::json!({
            "driver":"openai","provider":"local","auth":{"kind":"local_llm","base_url":"http://127.0.0.1:1/v1"}
        }))
        .unwrap();
        let none = HashMap::new();
        assert!(build_rows(&connection, "l", &HashMap::new(), &none, false, Utc::now()).is_none());
    }

    #[test]
    fn the_next_key_skips_rejected_and_resting_keys() {
        let now = Utc::now();
        let connection = connection(Some(vec!["a", "b", "c"]));
        let usage = HashMap::from([(
            "r#a".to_owned(),
            KeyUsage {
                status: KeyStatus::Rejected,
                ..Default::default()
            },
        )]);
        let pools = HashMap::from([(
            "r#b|*".to_owned(),
            rest(now + chrono::Duration::seconds(9), "credits"),
        )]);
        let rows = build_rows(&connection, "r", &usage, &pools, false, now).unwrap();
        assert_eq!(next_key(&rows).unwrap().name, "c");
        // 全部使えないときは先頭。
        let rows = build_rows(&connection, "r", &usage, &HashMap::new(), false, now).unwrap();
        assert_eq!(next_key(&rows).unwrap().name, "b");
        let all_rejected = HashMap::from(["a", "b", "c"].map(|k| {
            (
                format!("r#{k}"),
                KeyUsage {
                    status: KeyStatus::Rejected,
                    ..Default::default()
                },
            )
        }));
        let rows =
            build_rows(&connection, "r", &all_rejected, &HashMap::new(), false, now).unwrap();
        assert_eq!(next_key(&rows).unwrap().name, "a");
    }

    #[test]
    fn windows_become_quota_windows_with_used_percent_in_a_stable_order() {
        let mut free = window(41.0, 50.0);
        free.source = "openrouter_key".into();
        let row = KeyRow {
            name: "main".into(),
            status: KeyStatus::Ok,
            cooldowns: vec![],
            windows: vec![
                NamedWindow {
                    name: "free_requests_day".into(),
                    window: free,
                },
                NamedWindow {
                    name: "requests_day".into(),
                    window: window(750.0, 1000.0),
                },
                // 上限のない窓、使用量だけの窓は出さない。
                NamedWindow {
                    name: "usage_daily".into(),
                    window: KeyWindow {
                        used: Some(2.0),
                        source: "x".into(),
                        ..Default::default()
                    },
                },
                NamedWindow {
                    name: "credits".into(),
                    window: KeyWindow {
                        remaining: Some(1.0),
                        source: "x".into(),
                        ..Default::default()
                    },
                },
            ],
            updated_at: None,
            source: None,
            is_free_tier: None,
        };
        let quota = quota_windows(&row);
        let names: Vec<_> = quota.iter().map(|w| w.window.as_str()).collect();
        assert_eq!(names, ["free_requests_day", "requests_day"]);
        assert_eq!(quota[0].used_percent, 18.0);
        assert_eq!(quota[1].used_percent, 25.0);
        assert_eq!(quota[1].label.as_deref(), Some("Requests / day"));
        assert_eq!(quota[0].source.as_deref(), Some("openrouter_key"));
    }

    #[test]
    fn windows_past_their_reset_time_are_not_reported() {
        let now = Utc::now();
        let mut expired = window(1.0, 10.0);
        expired.resets_at = Some(now - chrono::Duration::seconds(1));
        let mut live = window(5.0, 10.0);
        live.resets_at = Some(now + chrono::Duration::seconds(30));
        let usage = HashMap::from([(
            "r#default".to_owned(),
            KeyUsage {
                windows: [
                    ("requests".to_owned(), expired),
                    ("tokens".to_owned(), live),
                ]
                .into(),
                ..Default::default()
            },
        )]);
        let rows = build_rows(&connection(None), "r", &usage, &HashMap::new(), false, now).unwrap();
        let names: Vec<_> = rows[0].windows.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, ["tokens"]);
    }
}
