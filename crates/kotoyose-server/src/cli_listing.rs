//! subscription CLI (codex / claude / cursor / antigravity / grok) が答えるモデル一覧。
//! 起動時・`POST /admin/models/refresh`・provider の再確認 (Check now / Check all) で、
//! 裏で取り直す。catalog の表示は取得済みの結果だけを使い、待たない。
//!
//! 対象は Host 上の subscription 接続だけ。Child に置いた接続は Host のプロセスではないため
//! 取りに行かない (Child のモデル一覧は同梱カタログのまま)。
//! 取れた結果は `ConfigV2::cli_models` に差し込み、`available_models` が同梱カタログと合流する。
//! 失敗しても最後に取れた一覧は捨てず、失敗した間は「未対応」の印を付けない。
//! 失敗の理由にコマンドライン・環境・標準エラーを含めない。

use crate::{model_listing::ListError, state::AppState};
use kotoyose_domain::{
    CliListing, CliListings, CliModel, Connection, SeenModel, resolve::provider_key,
};
use kotoyose_runtime::drivers::cli_models::{CliListFailure, lists_models};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const FRESH_SUCCESS: Duration = Duration::from_secs(60 * 60);
const FRESH_FAILURE: Duration = Duration::from_secs(5 * 60);
/// refresh が別の取得の終わりを待つ上限。取得の上限 (20 秒) より少し長い。
const WAIT_FOR_INFLIGHT: Duration = Duration::from_secs(25);

struct Entry {
    fingerprint: String,
    stored: Instant,
    provider: String,
    /// 最後に取れた一覧。後の失敗では消さない。
    models: Vec<CliModel>,
    fetched_at: Option<String>,
    /// 直近の試行の結果。
    error: Option<ListError>,
}

impl Entry {
    fn fresh(&self) -> bool {
        let ttl = if self.error.is_none() {
            FRESH_SUCCESS
        } else {
            FRESH_FAILURE
        };
        self.stored.elapsed() < ttl
    }
}

/// 接続名ごとの取得結果と、provider ごとに一度でも現れたモデル。
#[derive(Default)]
pub(crate) struct CliListingCache {
    entries: Mutex<HashMap<String, Entry>>,
    inflight: Mutex<HashSet<String>>,
    /// 起動時の `enable` までは、実際の CLI を起動しない (テストが実機のアカウントを叩かないため)。
    enabled: std::sync::atomic::AtomicBool,
    /// provider → model ID → 最後に見えた時刻。メモリ上だけで、再起動で消える。
    seen: Mutex<BTreeMap<String, BTreeMap<String, SeenModel>>>,
}

impl CliListingCache {
    /// 実際の CLI の一覧取得を許可する。サーバの起動時に 1 度呼ぶ。
    pub(crate) fn enable(&self) {
        self.enabled
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// provider ごとの取得結果。複数の接続は和集合にし、1 つでも直近が成功なら「取れている」。
    pub(crate) fn snapshot(&self) -> CliListings {
        let entries = self.entries.lock().expect("cli listing");
        let seen = self.seen.lock().expect("cli listing");
        let mut names: Vec<_> = entries.keys().collect();
        names.sort();
        let mut out = CliListings::new();
        for name in names {
            let entry = &entries[name];
            let listing = out.entry(entry.provider.clone()).or_default();
            absorb(listing, entry);
        }
        for (provider, listing) in &mut out {
            listing.seen = seen
                .get(provider)
                .map(|known| known.values().cloned().collect())
                .unwrap_or_default();
            listing.seen.sort_by(|a, b| a.id.cmp(&b.id));
        }
        out
    }
}

/// 1 接続分を provider の取得結果へ足す。直近が成功した接続があれば、その一覧だけを現在とする。
fn absorb(listing: &mut CliListing, entry: &Entry) {
    let succeeded = entry.error.is_none() && entry.fetched_at.is_some();
    let had_success = listing.error.is_none() && listing.fetched_at.is_some();
    match (had_success, succeeded) {
        (true, false) => return,
        (false, true) => {
            listing.current.clear();
            listing.error = None;
        }
        _ => {}
    }
    for model in &entry.models {
        if !listing.current.iter().any(|known| known.id == model.id) {
            listing.current.push(model.clone());
        }
    }
    if entry.fetched_at > listing.fetched_at {
        listing.fetched_at = entry.fetched_at.clone();
    }
    if !succeeded && !had_success {
        listing.error = entry.error.map(|error| error.message().to_owned());
    }
}

/// 探索中の印。panic や中断でも外れる。
struct Slot {
    state: Arc<AppState>,
    name: String,
}

fn try_acquire(state: &Arc<AppState>, name: &str) -> Option<Slot> {
    state
        .model_listing
        .cli
        .inflight
        .lock()
        .expect("cli listing")
        .insert(name.to_owned())
        .then(|| Slot {
            state: state.clone(),
            name: name.to_owned(),
        })
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Ok(mut inflight) = self.state.model_listing.cli.inflight.lock() {
            inflight.remove(&self.name);
        }
    }
}

fn fingerprint(connection: &Connection) -> String {
    serde_json::to_string(connection).unwrap_or_default()
}

async fn listable(state: &AppState) -> Vec<(String, Connection)> {
    let enabled = state
        .model_listing
        .cli
        .enabled
        .load(std::sync::atomic::Ordering::Relaxed);
    state
        .config
        .read()
        .await
        .connections
        .iter()
        // Child 上の接続は Host のプロセスではないので、どの経路でも対象にしない。
        .filter(|(_, connection)| {
            matches!(
                connection.on,
                kotoyose_domain::Placement::Local | kotoyose_domain::Placement::Isolated
            )
        })
        .filter(|(name, connection)| match state.drivers.get(*name) {
            Some(driver) => driver.lists_cli_models(),
            None => enabled && lists_models(connection),
        })
        .map(|(name, connection)| (name.clone(), connection.clone()))
        .collect()
}

fn classify(failure: CliListFailure) -> ListError {
    match failure {
        CliListFailure::Unavailable => ListError::CliUnavailable,
        CliListFailure::TimedOut => ListError::CliTimedOut,
        CliListFailure::Failed => ListError::CliFailed,
    }
}

async fn run(state: &AppState, name: &str, connection: &Connection) {
    let declarations = state.declarations.read().await.clone();
    // 指紋は展開前の接続から作る (`sync` が設定の接続と突き合わせるため)。
    let print = fingerprint(connection);
    let mut connection = connection.clone();
    crate::routes::expand_host_auth_paths(&mut connection.auth);
    let result = match state.drivers.get(name) {
        Some(driver) => driver.list_cli_models().await,
        None => {
            state
                .runtime
                .list_cli_models(&connection, &declarations)
                .await
        }
    };
    if let Err(failure) = &result {
        tracing::debug!(connection = %name, kind = ?failure, "cli model listing failed");
    }
    store(state, name, print, &connection, result.map_err(classify));
    apply(state).await;
}

fn store(
    state: &AppState,
    name: &str,
    print: String,
    connection: &Connection,
    result: Result<Vec<CliModel>, ListError>,
) {
    let cache = &state.model_listing.cli;
    let provider = provider_key(connection).to_owned();
    let now = chrono::Utc::now().to_rfc3339();
    let mut entries = cache.entries.lock().expect("cli listing");
    // 失敗しても、同じ接続で取れていた一覧は捨てない。
    let kept = entries.get(name).filter(|old| old.fingerprint == print);
    let entry = match result {
        Ok(models) => {
            let mut seen = cache.seen.lock().expect("cli listing");
            let known = seen.entry(provider.clone()).or_default();
            for model in &models {
                known.insert(
                    model.id.clone(),
                    SeenModel {
                        id: model.id.clone(),
                        label: model.label.clone(),
                        last_seen: now.clone(),
                    },
                );
            }
            Entry {
                fingerprint: print,
                stored: Instant::now(),
                provider,
                models,
                fetched_at: Some(now),
                error: None,
            }
        }
        Err(error) => Entry {
            fingerprint: print,
            stored: Instant::now(),
            provider,
            models: kept.map(|old| old.models.clone()).unwrap_or_default(),
            fetched_at: kept.and_then(|old| old.fetched_at.clone()),
            error: Some(error),
        },
    };
    entries.insert(name.to_owned(), entry);
}

/// 取得結果を設定へ差し込む。変わらないときは書かない。
pub(crate) async fn apply(state: &AppState) {
    let snapshot = state.model_listing.cli.snapshot();
    let mut config = state.config.write().await;
    if config.cli_models != snapshot {
        config.cli_models = snapshot;
    }
}

fn spawn_run(state: &Arc<AppState>, name: String, connection: Connection, force: bool) {
    let state = state.clone();
    let requested = Instant::now();
    tokio::spawn(async move {
        // 強制の取り直しは、走っている取得の終わりを待ってから始める。
        let deadline = Instant::now() + WAIT_FOR_INFLIGHT;
        let slot = loop {
            if let Some(slot) = try_acquire(&state, &name) {
                break Some(slot);
            }
            if !force || Instant::now() >= deadline {
                break None;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        if let Some(_slot) = slot {
            // 待っている間に別の取得が終わっていたら、取り直さない。
            let fresh = state
                .model_listing
                .cli
                .entries
                .lock()
                .expect("cli listing")
                .get(&name)
                .is_some_and(|entry| {
                    entry.fresh() && entry.fingerprint == fingerprint(&connection)
                        // 強制でも、要求より後に保存された結果があれば、その結果で足りる。
                        && (!force || entry.stored >= requested)
                });
            if !fresh {
                run(&state, &name, &connection).await;
            }
        }
    });
}

/// 起動時と catalog の前に呼ぶ。取得済みを設定へ反映し、無い・古い接続は裏で取り直す (待たない)。
pub(crate) async fn sync(state: &Arc<AppState>) {
    let connections = listable(state).await;
    let mut stale = Vec::new();
    {
        let mut entries = state.model_listing.cli.entries.lock().expect("cli listing");
        entries.retain(|name, entry| {
            connections.iter().any(|(known, connection)| {
                known == name && fingerprint(connection) == entry.fingerprint
            })
        });
        for (name, connection) in connections {
            if entries.get(&name).is_none_or(|entry| !entry.fresh()) {
                stale.push((name, connection));
            }
        }
    }
    apply(state).await;
    for (name, connection) in stale {
        spawn_run(state, name, connection, false);
    }
}

/// provider の再確認 (Check now / Check all) に合わせて、対象の接続の一覧を裏で取り直す。
/// `only` が `Some` ならその接続だけ。待たない。
pub(crate) async fn recheck(state: &Arc<AppState>, only: Option<&str>) {
    for (name, connection) in listable(state).await {
        if only.is_none_or(|target| target == name) {
            spawn_run(state, name, connection, true);
        }
    }
}

/// `POST /admin/models/refresh` から呼ぶ。全接続を今取り直し、完了を待つ。
/// 戻りは provider ごとの model ID と、接続名ごとの失敗理由。
pub(crate) async fn refresh(
    state: &Arc<AppState>,
) -> (
    BTreeMap<String, Vec<String>>,
    serde_json::Map<String, serde_json::Value>,
) {
    let connections = listable(state).await;
    futures_util::future::join_all(connections.iter().map(|(name, connection)| async move {
        let deadline = Instant::now() + WAIT_FOR_INFLIGHT;
        let slot = loop {
            if let Some(slot) = try_acquire(state, name) {
                break Some(slot);
            }
            if Instant::now() >= deadline {
                break None;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        if let Some(_slot) = slot {
            run(state, name, connection).await;
        }
    }))
    .await;
    let mut ids: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut errors = serde_json::Map::new();
    let entries = state.model_listing.cli.entries.lock().expect("cli listing");
    for (name, _) in &connections {
        match entries.get(name) {
            Some(entry) => {
                let target = ids.entry(entry.provider.clone()).or_default();
                for model in &entry.models {
                    if !target.contains(&model.id) {
                        target.push(model.id.clone());
                    }
                }
                if let Some(error) = entry.error {
                    errors.insert(name.clone(), error.message().into());
                }
            }
            None => {
                errors.insert(name.clone(), ListError::CliFailed.message().into());
            }
        }
    }
    (ids, errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(models: &[&str], fetched_at: Option<&str>, error: Option<ListError>) -> Entry {
        Entry {
            fingerprint: String::new(),
            stored: Instant::now(),
            provider: "codex".into(),
            models: models
                .iter()
                .map(|id| CliModel {
                    id: (*id).into(),
                    label: None,
                })
                .collect(),
            fetched_at: fetched_at.map(str::to_owned),
            error,
        }
    }

    fn snapshot(entries: Vec<(&str, Entry)>) -> CliListing {
        let cache = CliListingCache::default();
        cache.entries.lock().unwrap().extend(
            entries
                .into_iter()
                .map(|(name, entry)| (name.to_owned(), entry)),
        );
        cache.snapshot().remove("codex").unwrap()
    }

    #[test]
    fn connections_of_one_provider_union_their_lists() {
        let listing = snapshot(vec![
            ("a", entry(&["m1"], Some("t1"), None)),
            ("b", entry(&["m2"], Some("t2"), None)),
        ]);
        assert!(listing.authoritative());
        assert_eq!(listing.current.len(), 2);
        assert_eq!(listing.fetched_at.as_deref(), Some("t2"));
    }

    #[test]
    fn a_failed_connection_does_not_withdraw_what_another_one_reported() {
        let listing = snapshot(vec![
            ("a", entry(&["m1"], Some("t1"), None)),
            (
                "b",
                entry(&["old"], Some("t0"), Some(ListError::CliTimedOut)),
            ),
        ]);
        assert!(listing.authoritative());
        assert_eq!(
            listing
                .current
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["m1"]
        );
    }

    #[test]
    fn when_every_connection_failed_the_last_good_list_stays_but_is_not_authoritative() {
        let listing = snapshot(vec![(
            "a",
            entry(&["m1"], Some("t1"), Some(ListError::CliFailed)),
        )]);
        assert!(!listing.authoritative());
        assert_eq!(listing.current.len(), 1);
        assert_eq!(
            listing.error.as_deref(),
            Some("CLI did not report its models")
        );
    }
}
