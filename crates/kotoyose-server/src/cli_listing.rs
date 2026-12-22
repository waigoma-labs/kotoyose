//! subscription CLI (codex / claude / cursor / antigravity / grok) が答えるモデル一覧。
//! 起動時・`POST /admin/models/refresh`・provider の再確認 (Check now / Check all) で、
//! 裏で取り直す。catalog の表示は取得済みの結果だけを使い、待たない。
//!
//! 対象は subscription 接続。Host 上の接続は Host が CLI を起動し、`on: child:<名前>` の接続は
//! 接続中で `model-list/1` を持つ Child に制御要求 `model_list` で尋ねる。
//! Child の分は、切れても・未対応でも取得済みの結果を消さない (設定にある限り保持する)。
//! 取れた結果は `ConfigV2::cli_models` に差し込み、`available_models` が同梱カタログと合流する。
//! 失敗しても最後に取れた一覧は捨てず、失敗した間は「未対応」の印を付けない。
//! 失敗の理由にコマンドライン・環境・標準エラーを含めない。

use crate::{
    child_hub::{ChildFeature, ChildHub},
    model_listing::ListError,
    state::AppState,
};
use kotoyose_domain::{
    CliListing, CliListings, CliModel, Connection, Driver, Placement, SeenModel,
    resolve::provider_key,
};
use kotoyose_protocol::{
    MAX_MODEL_LIST_ENTRIES, MODEL_LIST_FEATURE, ModelListErrorKind, ModelListErrorPayload,
    ModelListRequest, ModelListResult, model_list_kinds,
};
use kotoyose_runtime::{
    RuntimeError,
    drivers::cli_models::{CliListFailure, lists_models},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};
// 経過時間はテストで進められるよう tokio の時計を使う。
use tokio::{sync::Semaphore, time::Instant};

const FRESH_SUCCESS: Duration = Duration::from_secs(60 * 60);
const FRESH_FAILURE: Duration = Duration::from_secs(5 * 60);
/// refresh が別の取得の終わりを待つ上限。取得の上限 (20 秒) より少し長い。
const WAIT_FOR_INFLIGHT: Duration = Duration::from_secs(25);
/// Child への `model_list` の待ち時間。Child の CLI の上限 (20 秒) より少し長い。
const CHILD_TIMEOUT: Duration = Duration::from_secs(25);
/// Child の (再) 接続による強制の取り直しを省く間隔。同じ接続でこの間に成功していれば取り直さない。
const RECONNECT_MIN_INTERVAL: Duration = Duration::from_secs(60);
/// Child 1 台あたりの `model_list` の同時要求数。
const MAX_CHILD_REQUESTS: usize = 2;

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
    /// Child 名ごとの同時要求の枠。
    gates: Mutex<HashMap<String, Arc<Semaphore>>>,
}

impl CliListingCache {
    fn child_gate(&self, child: &str) -> Arc<Semaphore> {
        self.gates
            .lock()
            .expect("cli listing")
            .entry(child.to_owned())
            .or_insert_with(|| Arc::new(Semaphore::new(MAX_CHILD_REQUESTS)))
            .clone()
    }

    /// 同じ指紋の結果が、直近の `RECONNECT_MIN_INTERVAL` 以内に成功しているか。
    fn succeeded_recently(&self, name: &str, connection: &Connection) -> bool {
        self.entries
            .lock()
            .expect("cli listing")
            .get(name)
            .is_some_and(|entry| {
                entry.fingerprint == fingerprint(connection)
                    && entry.error.is_none()
                    && entry.fetched_at.is_some()
                    && entry.stored.elapsed() < RECONNECT_MIN_INTERVAL
            })
    }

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
        // Child のポリシーで無効なだけで、まだ何も取れていないなら、失敗とは見せない。
        let quiet = entry.error == Some(ListError::CliUnsupported) && entry.fetched_at.is_none();
        listing.error = entry
            .error
            .filter(|_| !quiet)
            .map(|error| error.message().to_owned());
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

/// 結果を接続に結び付ける指紋。Child 上の接続は、一覧を決める `(on, driver, provider)` だけにする
/// (Child が切れている間に `show_quota` などを編集しても、保持している結果を捨てない)。
fn fingerprint(connection: &Connection) -> String {
    if matches!(connection.on, Placement::Child(_)) {
        return json!([connection.on, connection.driver, connection.provider]).to_string();
    }
    serde_json::to_string(connection).unwrap_or_default()
}

/// 一覧を取りに行く経路。
#[derive(Clone, Debug, PartialEq, Eq)]
enum Via {
    /// Host が CLI を起動する。
    Host,
    /// その名前の Child に `model_list` を尋ねる。
    Child(String),
}

/// 今取りに行く接続。
struct Target {
    name: String,
    connection: Connection,
    via: Via,
}

/// 対象の接続の振り分け。
struct Plan {
    /// 設定にある、一覧を取りうる接続。取得済みの結果はこの間だけ保持する (Child が切れても残す)。
    keep: Vec<(String, Connection)>,
    /// いま取りに行ける接続。Host の分と、接続中で `model-list/1` を持つ Child の分。
    fetch: Vec<Target>,
}

/// Child 上の接続の一覧を、Child に尋ねられる種類か。Host 上なら `lists_models` が通る接続だけ。
fn child_lists(connection: &Connection) -> bool {
    let mut on_host = connection.clone();
    on_host.on = Placement::Local;
    lists_models(&on_host)
}

async fn plan(state: &AppState) -> Plan {
    let enabled = state
        .model_listing
        .cli
        .enabled
        .load(std::sync::atomic::Ordering::Relaxed);
    let config = state.config.read().await;
    let mut plan = Plan {
        keep: Vec::new(),
        fetch: Vec::new(),
    };
    for (name, connection) in &config.connections {
        let via = match &connection.on {
            Placement::Local | Placement::Isolated => {
                let lists = match state.drivers.get(name) {
                    Some(driver) => driver.lists_cli_models(),
                    None => enabled && lists_models(connection),
                };
                if !lists {
                    continue;
                }
                Via::Host
            }
            Placement::Child(child) => {
                if !child_lists(connection) {
                    continue;
                }
                Via::Child(child.clone())
            }
        };
        plan.keep.push((name.clone(), connection.clone()));
        let reachable = match &via {
            Via::Host => true,
            Via::Child(child) => {
                state.child_hub.child_feature(child, MODEL_LIST_FEATURE) == ChildFeature::Supported
            }
        };
        if reachable {
            plan.fetch.push(Target {
                name: name.clone(),
                connection: connection.clone(),
                via,
            });
        }
    }
    plan
}

fn classify(failure: CliListFailure) -> ListError {
    match failure {
        CliListFailure::Unavailable => ListError::CliUnavailable,
        CliListFailure::TimedOut => ListError::CliTimedOut,
        CliListFailure::Failed => ListError::CliFailed,
    }
}

/// Child の `model_list` の終端フレームを、Host の失敗の分類に対応させる。
fn classify_child(kind: &str, payload: Value) -> Result<Vec<CliModel>, ListError> {
    match kind {
        model_list_kinds::LIST_RESULT => {
            let result = serde_json::from_value::<ModelListResult>(payload)
                .map_err(|_| ListError::CliFailed)?;
            // Child も絞るが、Host も同じ上限で受ける。
            let models: Vec<_> = ModelListResult::bounded(result.models)
                .models
                .into_iter()
                .map(|model| CliModel {
                    id: model.id,
                    label: model.label,
                })
                .collect();
            // Host の経路と同じく、空の一覧は失敗として扱う。
            if models.is_empty() {
                return Err(ListError::CliFailed);
            }
            Ok(models)
        }
        model_list_kinds::LIST_ERROR => Err(match serde_json::from_value::<ModelListErrorPayload>(
            payload,
        )
        .map(|error| error.kind)
        {
            Ok(ModelListErrorKind::Unavailable) => ListError::CliUnavailable,
            Ok(ModelListErrorKind::Unsupported) => ListError::CliUnsupported,
            Ok(ModelListErrorKind::Failed) | Err(_) => ListError::CliFailed,
        }),
        _ => Err(ListError::CliFailed),
    }
}

/// Child に一覧を尋ねる。切断・未接続・未対応の Child は結果にしない (`None`)。
async fn fetch_child(
    state: &AppState,
    child: &str,
    connection: &Connection,
) -> Option<Result<Vec<CliModel>, ListError>> {
    // 同じ Child への同時要求は絞る。待っている間は時間切れに数えない。
    let gate = state.model_listing.cli.child_gate(child);
    let _permit = gate.acquire_owned().await.ok()?;
    // 送る直前にも確かめる。`model-list/1` の無い Child には要求を送らない。
    if state.child_hub.child_feature(child, MODEL_LIST_FEATURE) != ChildFeature::Supported {
        return None;
    }
    let request = ModelListRequest {
        driver: match connection.driver {
            Driver::Claude => "claude",
            Driver::Codex => "codex",
            Driver::Acp => "acp",
            Driver::Openai => return None,
        }
        .to_owned(),
        provider: connection.provider.clone().unwrap_or_default(),
    };
    let reply = state
        .child_hub
        .request_control_typed(
            child,
            model_list_kinds::LIST,
            serde_json::to_value(&request).ok()?,
            CHILD_TIMEOUT,
            Some(model_list_kinds::LIST_CANCEL),
        )
        .await;
    match reply {
        Ok((kind, payload)) => Some(classify_child(&kind, payload)),
        Err(RuntimeError::Timeout) => Some(Err(ListError::CliTimedOut)),
        // 要求の途中で切れた Child は、CLI の失敗ではない。結果にせず、次の機会に取り直す。
        Err(RuntimeError::Cancelled | RuntimeError::ChildUnavailable(_)) => None,
        Err(_) => Some(Err(ListError::CliFailed)),
    }
}

/// 取得して結果を保存したら `true`。切断などで結果にならなかったら `false`。
async fn run(state: &AppState, target: &Target) -> bool {
    // 指紋は展開前の接続から作る (`sync` が設定の接続と突き合わせるため)。
    let print = fingerprint(&target.connection);
    let (connection, result) = match &target.via {
        Via::Host => {
            let declarations = state.declarations.read().await.clone();
            let mut connection = target.connection.clone();
            crate::routes::expand_host_auth_paths(&mut connection.auth);
            let result = match state.drivers.get(&target.name) {
                Some(driver) => driver.list_cli_models().await,
                None => {
                    state
                        .runtime
                        .list_cli_models(&connection, &declarations)
                        .await
                }
            };
            (connection, Some(result.map_err(classify)))
        }
        Via::Child(child) => (
            target.connection.clone(),
            fetch_child(state, child, &target.connection).await,
        ),
    };
    let Some(result) = result else {
        return false;
    };
    if let Err(error) = &result {
        tracing::debug!(connection = %target.name, via = ?target.via, kind = ?error, "cli model listing failed");
    }
    store(state, &target.name, print, &connection, result);
    apply(state).await;
    true
}

/// 今の一覧を「一度でも現れたモデル」へ足す。provider あたり `MAX_MODEL_LIST_ENTRIES` を超えたら、
/// 今の一覧にないものを `last_seen` の古い順に間引く (今の一覧にあるものは残す)。
/// 取り直しのたびにモデル ID が変わる CLI でも、メモリと応答が増え続けない。
fn remember(known: &mut BTreeMap<String, SeenModel>, models: &[CliModel], now: &str) {
    for model in models {
        known.insert(
            model.id.clone(),
            SeenModel {
                id: model.id.clone(),
                label: model.label.clone(),
                last_seen: now.to_owned(),
            },
        );
    }
    let Some(excess) = known.len().checked_sub(MAX_MODEL_LIST_ENTRIES) else {
        return;
    };
    let current: HashSet<&str> = models.iter().map(|model| model.id.as_str()).collect();
    let mut old: Vec<_> = known
        .values()
        .filter(|seen| !current.contains(seen.id.as_str()))
        .map(|seen| (seen.last_seen.clone(), seen.id.clone()))
        .collect();
    old.sort();
    for (_, id) in old.into_iter().take(excess) {
        known.remove(&id);
    }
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
            remember(seen.entry(provider.clone()).or_default(), &models, &now);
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

fn spawn_run(state: &Arc<AppState>, target: Target, force: bool) {
    let state = state.clone();
    let requested = Instant::now();
    tokio::spawn(async move {
        // 強制の取り直しは、走っている取得の終わりを待ってから始める。
        let deadline = Instant::now() + WAIT_FOR_INFLIGHT;
        let slot = loop {
            if let Some(slot) = try_acquire(&state, &target.name) {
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
                .get(&target.name)
                .is_some_and(|entry| {
                    entry.fresh() && entry.fingerprint == fingerprint(&target.connection)
                        // 強制でも、要求より後に保存された結果があれば、その結果で足りる。
                        && (!force || entry.stored >= requested)
                });
            if !fresh {
                run(&state, &target).await;
            }
        }
    });
}

/// 起動時と catalog の前に呼ぶ。取得済みを設定へ反映し、無い・古い接続は裏で取り直す (待たない)。
pub(crate) async fn sync(state: &Arc<AppState>) {
    let Plan { keep, fetch } = plan(state).await;
    let mut stale = Vec::new();
    {
        let mut entries = state.model_listing.cli.entries.lock().expect("cli listing");
        // 保持するのは設定にある接続の結果だけ。Child が切れていても消さない。
        entries.retain(|name, entry| {
            keep.iter().any(|(known, connection)| {
                known == name && fingerprint(connection) == entry.fingerprint
            })
        });
        for target in fetch {
            if entries.get(&target.name).is_none_or(|entry| !entry.fresh()) {
                stale.push(target);
            }
        }
    }
    apply(state).await;
    for target in stale {
        spawn_run(state, target, false);
    }
}

/// provider の再確認 (Check now / Check all) に合わせて、対象の接続の一覧を裏で取り直す。
/// `only` が `Some` ならその接続だけ。待たない。
pub(crate) async fn recheck(state: &Arc<AppState>, only: Option<&str>) {
    for target in plan(state).await.fetch {
        if only.is_none_or(|name| name == target.name) {
            spawn_run(state, target, true);
        }
    }
}

/// Child が (再) 接続したとき、その Child の接続の一覧を裏で取り直す。待たない。
/// 再接続はポリシーの保存や Child の更新の後にも起きるので、取得済みでも取り直す。
/// ただし同じ接続が直近 `RECONNECT_MIN_INTERVAL` 以内に成功していれば省く (再接続の繰り返しで叩かない)。
pub(crate) fn child_connected(state: &Arc<AppState>, child: &str) {
    let state = state.clone();
    let child = child.to_owned();
    tokio::spawn(async move {
        for target in plan(&state).await.fetch {
            if target.via == Via::Child(child.clone())
                && !state
                    .model_listing
                    .cli
                    .succeeded_recently(&target.name, &target.connection)
            {
                spawn_run(&state, target, true);
            }
        }
    });
}

/// `POST /admin/models/refresh` から呼ぶ。全接続を今取り直し、完了を待つ。
/// 戻りは provider ごとの model ID と、接続名ごとの失敗理由。
pub(crate) async fn refresh(
    state: &Arc<AppState>,
) -> (
    BTreeMap<String, Vec<String>>,
    serde_json::Map<String, serde_json::Value>,
) {
    let targets = plan(state).await.fetch;
    // 今回この取得が結果を保存した対象。切断などで結果にならなかった対象は報告しない。
    let ran: Vec<bool> = futures_util::future::join_all(targets.iter().map(|target| async move {
        let deadline = Instant::now() + WAIT_FOR_INFLIGHT;
        let slot = loop {
            if let Some(slot) = try_acquire(state, &target.name) {
                break Some(slot);
            }
            if Instant::now() >= deadline {
                break None;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        match slot {
            Some(_slot) => run(state, target).await,
            None => false,
        }
    }))
    .await;
    let mut ids: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut errors = serde_json::Map::new();
    let entries = state.model_listing.cli.entries.lock().expect("cli listing");
    for (Target { name, .. }, ran) in targets.iter().zip(ran) {
        let Some(entry) = entries.get(name) else {
            continue;
        };
        let target = ids.entry(entry.provider.clone()).or_default();
        for model in &entry.models {
            if !target.contains(&model.id) {
                target.push(model.id.clone());
            }
        }
        if let Some(error) = entry.error.filter(|_| ran) {
            errors.insert(name.clone(), error.message().into());
        }
    }
    (ids, errors)
}

impl CliListingCache {
    /// Child 上の接続の取得状態 (Console 用)。一覧を取れない接続や、Host 上の接続は `None`。
    ///
    /// `status`: `fetched` / `failed` / `pending` (接続中で未取得) / `offline` /
    /// `unsupported` (Child アプリが `model-list/1` を持たない) /
    /// `policy_off` (Child のポリシーでその CLI が無効)。
    /// 最後の 3 つは取りに行っていないか、答えが得られていない。取得済みの結果があれば
    /// `count` / `fetched_at` として残る。
    pub(crate) fn child_status(
        &self,
        hub: &ChildHub,
        name: &str,
        connection: &Connection,
    ) -> Option<Value> {
        let Placement::Child(child) = &connection.on else {
            return None;
        };
        if !child_lists(connection) {
            return None;
        }
        let entries = self.entries.lock().expect("cli listing");
        let entry = entries
            .get(name)
            .filter(|entry| entry.fingerprint == fingerprint(connection));
        let status = match hub.child_feature(child, MODEL_LIST_FEATURE) {
            ChildFeature::Offline => "offline",
            ChildFeature::Unsupported => "unsupported",
            ChildFeature::Supported => match entry {
                None => "pending",
                Some(entry) if entry.error == Some(ListError::CliUnsupported) => "policy_off",
                Some(entry) if entry.error.is_some() => "failed",
                Some(_) => "fetched",
            },
        };
        Some(json!({
            "child": child,
            "status": status,
            "count": entry.map_or(0, |entry| entry.models.len()),
            "fetched_at": entry.and_then(|entry| entry.fetched_at.clone()),
            "error": entry.and_then(|entry| entry.error).map(ListError::message),
        }))
    }
}

#[cfg(test)]
#[path = "cli_listing_tests.rs"]
mod child_tests;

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

    fn models(ids: impl IntoIterator<Item = String>) -> Vec<CliModel> {
        ids.into_iter()
            .map(|id| CliModel { id, label: None })
            .collect()
    }

    #[test]
    fn the_seen_models_of_a_provider_are_bounded_and_the_oldest_unlisted_ones_go_first() {
        let mut known = BTreeMap::new();
        // 古い順に、上限ちょうどまで現れた。
        for n in 0..MAX_MODEL_LIST_ENTRIES {
            remember(
                &mut known,
                &models([format!("m{n:04}")]),
                &format!("2026-01-01T00:{:02}:{:02}+00:00", n / 60, n % 60),
            );
        }
        assert_eq!(known.len(), MAX_MODEL_LIST_ENTRIES);
        // 新しいモデルが 3 つ現れた。今の一覧にない最も古い 3 つ (m0000〜m0002) が消える。
        let current = models(["new-a".to_owned(), "new-b".into(), "new-c".into()]);
        remember(&mut known, &current, "2026-02-01T00:00:00+00:00");
        assert_eq!(known.len(), MAX_MODEL_LIST_ENTRIES);
        for gone in ["m0000", "m0001", "m0002"] {
            assert!(!known.contains_key(gone), "{gone}");
        }
        assert!(known.contains_key("m0003"));
        for id in ["new-a", "new-b", "new-c"] {
            assert!(known.contains_key(id), "{id}");
        }
        // 今の一覧にあるものは、いちばん古くても残る。
        let mut known = BTreeMap::new();
        remember(
            &mut known,
            &models(["old".to_owned()]),
            "2026-01-01T00:00:00+00:00",
        );
        for n in 0..MAX_MODEL_LIST_ENTRIES {
            remember(
                &mut known,
                &models(["old".to_owned(), format!("n{n:04}")]),
                &format!("2026-03-01T00:{:02}:{:02}+00:00", n / 60, n % 60),
            );
        }
        assert_eq!(known.len(), MAX_MODEL_LIST_ENTRIES);
        assert!(known.contains_key("old"));
        assert!(!known.contains_key("n0000"), "the oldest unlisted one went");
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
