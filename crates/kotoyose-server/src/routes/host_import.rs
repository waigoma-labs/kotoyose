//! この Host 自身のセッションファイルの取り込み (`/admin/imports/*`)。
//! 重複除外・秘匿・自分の実行の除外・変更検知をパス指定と一括収集で共有する。
use super::{admin_crud, chat::require_admin_csrf};
use crate::{auth::RequireAdmin, error::AppError, state::AppState};
use axum::{
    Json,
    extract::State,
    http::{StatusCode, request::Parts},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use kotoyose_storage::importer::{
    self,
    cursor_editor::{self, ComposerUnit, Platform},
    discover::{HOST_VISITED_LIMIT, SOURCES, SessionFile, discover_files, parse, source_names},
    launcher::{self, Origin},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, atomic::AtomicBool},
    time::{Duration, Instant},
};

const DEFAULT_MAX_FILES: usize = 100;
const MAX_FILES_CAP: usize = 500;
/// フォルダ指定の取り込みで読むファイル数の上限。
const FOLDER_MAX_FILES: usize = 2000;

/// child 1 台分の取り込み済み指紋 (短い hash → (mtime ns, size, 記録した時刻 ns))。
type ChildFingerprints = HashMap<String, (u64, u64, u128)>;

/// 取り込み済みファイルの (更新時刻 ns, サイズ)。
type Fingerprint = (u128, u64);

/// 処理済みファイルの記録。`since` は処理時に適用した下限で、None は全期間。
struct Seen {
    fingerprint: Fingerprint,
    since: Option<DateTime<Utc>>,
}

/// Host の取り込み状態。プロセスの間だけ保持する (重複除外が正しさを担保する)。
#[derive(Default)]
pub struct HostImports {
    seen: Mutex<HashMap<(String, PathBuf), Seen>>,
    /// 取り込みは同時に 1 本だけ。guard はリクエストが切れても取り込みが終わるまで保持する。
    running: Arc<tokio::sync::Mutex<()>>,
    /// 自分の実行かどうかの結果を、ページをまたいで短時間だけ使い回す。
    own: Mutex<HashMap<String, Instant>>,
    unreadable: Mutex<std::collections::HashSet<(String, PathBuf)>>,
    /// child ごとの取り込み済み指紋 (短い hash → [mtime ns, size])。収集のたびに child へ送り、
    /// 取り込みが成功した batch だけを記録する。
    child_seen: Mutex<HashMap<String, ChildFingerprints>>,
    /// `import_home` を symlink 解決した値 (初回の取り込みで 1 度だけ決める)。
    canonical_home: OnceLock<PathBuf>,
}

/// child へ送る既知指紋の上限 (1 件約 60 byte。frame の上限 1 MiB に収める)。
const CHILD_KNOWN_MAX: usize = 8000;

/// 先頭 16 文字 (`sha256:` を除く)。child も同じ短い形を受け付ける。
fn short_hash(hash: &str) -> String {
    let hash = hash.strip_prefix("sha256:").unwrap_or(hash);
    hash.get(..16).unwrap_or(hash).to_owned()
}

const OWN_CACHE_TTL: Duration = Duration::from_secs(120);
const OWN_CACHE_MAX: usize = 20_000;

impl HostImports {
    /// 同じファイルを、要求以上の範囲で処理済みか。狭い範囲で処理した記録は、広い範囲の要求を満たさない。
    fn covers(
        &self,
        source: &str,
        path: &Path,
        fingerprint: Fingerprint,
        since: Option<DateTime<Utc>>,
    ) -> bool {
        let seen = self.seen.lock().expect("import fingerprints");
        seen.get(&(source.to_owned(), path.to_owned()))
            .is_some_and(|s| {
                s.fingerprint == fingerprint
                    && match (s.since, since) {
                        (None, _) => true,
                        (Some(_), None) => false,
                        (Some(done), Some(wanted)) => wanted >= done,
                    }
            })
    }

    /// child の `known_files` に渡す表。
    pub(crate) fn child_known(&self, child: &str) -> Value {
        let seen = self.child_seen.lock().expect("child fingerprints");
        // 上限を超えるときは、最近記録した分を送る。
        let mut entries: Vec<_> = seen.get(child).into_iter().flatten().collect();
        entries.sort_by_key(|(_, (_, _, at))| std::cmp::Reverse(*at));
        let map: serde_json::Map<String, Value> = entries
            .into_iter()
            .take(CHILD_KNOWN_MAX)
            .map(|(hash, (nanos, size, _))| (hash.clone(), json!([nanos, size])))
            .collect();
        Value::Object(map)
    }

    /// 取り込みに成功した収集の batch から、完全に送り終えた単位の指紋を記録する。
    pub(crate) fn record_child(&self, child: &str, response: &Value) {
        let mut done: HashMap<String, Option<(u64, u64)>> = HashMap::new();
        for batch in response["batches"].as_array().into_iter().flatten() {
            let (Some(hash), Some(nanos), Some(size)) = (
                batch["source_path_hash"].as_str(),
                batch["file_mtime_ns"].as_u64(),
                batch["file_size"].as_u64(),
            ) else {
                continue;
            };
            let complete = batch["complete"].as_bool() == Some(true);
            let entry = done.entry(short_hash(hash)).or_insert(Some((nanos, size)));
            if !complete {
                *entry = None;
            }
        }
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let mut seen = self.child_seen.lock().expect("child fingerprints");
        let table = seen.entry(child.to_owned()).or_default();
        for (hash, fingerprint) in done {
            match fingerprint {
                Some((nanos, size)) => table.insert(hash, (nanos, size, at)),
                None => table.remove(&hash),
            };
        }
    }

    /// 自分の実行と分かった session id か。`false` はページをまたいで覚えない
    /// (取り込み後に Kotoyose で続きを実行すると、自分の実行に変わるため)。
    fn known_own(&self, session_id: &str) -> bool {
        let own = self.own.lock().expect("own session cache");
        own.get(session_id)
            .is_some_and(|at| at.elapsed() < OWN_CACHE_TTL)
    }

    fn remember_own(&self, session_id: &str) {
        let mut own = self.own.lock().expect("own session cache");
        if own.len() >= OWN_CACHE_MAX {
            own.retain(|_, at| at.elapsed() < OWN_CACHE_TTL);
        }
        if own.len() < OWN_CACHE_MAX {
            own.insert(session_id.to_owned(), Instant::now());
        }
    }

    /// stat できなかったファイルを初めて見たときだけ true (ページごとの繰り返し報告を避ける)。
    fn first_unreadable(&self, source: &str, path: &Path) -> bool {
        self.unreadable
            .lock()
            .expect("unreadable files")
            .insert((source.to_owned(), path.to_owned()))
    }

    fn remember(
        &self,
        source: &str,
        path: &Path,
        fingerprint: Fingerprint,
        since: Option<DateTime<Utc>>,
    ) {
        self.seen.lock().expect("import fingerprints").insert(
            (source.to_owned(), path.to_owned()),
            Seen { fingerprint, since },
        );
    }
}

fn busy() -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({"error":{"code":"import_in_progress","message":"Another collection is already running."}})),
    )
        .into_response()
}

/// パスの `$HOME` を `~` に置き換えて表示用にする。
fn display_path(home: Option<&Path>, path: &Path) -> String {
    match home.and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

struct Candidate {
    source: &'static str,
    /// 指紋の保管庫での名前。Cursor エディタの composer は `<db>#<composerId>`。
    path: PathBuf,
    fingerprint: Fingerprint,
    /// Cursor エディタの composer 1 つ分 (DB のパスと単位)。ファイルのソースでは None。
    editor: Option<(PathBuf, ComposerUnit)>,
}

impl Candidate {
    /// 探索で得た stat から作る。更新時刻が読めないファイルは、そのパスを Err で返す。
    fn from(source: &'static str, file: SessionFile) -> Result<Self, PathBuf> {
        let nanos = file
            .modified
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos());
        match nanos {
            Some(nanos) => Ok(Self {
                source,
                path: file.path,
                fingerprint: (nanos, file.size),
                editor: None,
            }),
            None => Err(file.path),
        }
    }

    /// composer 1 つ。指紋は更新時刻 (ns) と bubble キー数で、`since` の比較はファイルと同じ単位。
    fn composer(db: &Path, unit: ComposerUnit) -> Self {
        Self {
            source: cursor_editor::SOURCE,
            path: unit.key_path(db),
            fingerprint: unit.fingerprint(),
            editor: Some((db.to_owned(), unit)),
        }
    }
}

#[derive(Default)]
struct Outcome {
    imported: usize,
    duplicates: usize,
    skipped_own: usize,
    /// 取り込んだターンのうち、ツールが始めたセッションのもの。
    by_tool: usize,
    /// 旧パーサが 1970 年の時刻で作った行のうち、取り込み直すために消した数。
    replaced: usize,
    files_processed: usize,
    /// 書き込み途中で読まず、記録もしなかった composer の数。
    deferred: usize,
    /// ページの上限で読まなかった単位の数。
    left_over: usize,
    errors: Vec<Value>,
}

/// 自分の実行か。`true` だけをページをまたいで使い回し、`false` はこのページの間だけ覚える。
async fn is_own(
    state: &AppState,
    page: &mut HashMap<String, bool>,
    session_id: &str,
) -> Result<bool, AppError> {
    if state.host_imports.known_own(session_id) {
        return Ok(true);
    }
    if let Some(known) = page.get(session_id) {
        return Ok(*known);
    }
    let known = state.sessions.is_own_runtime_session(session_id).await?;
    if known {
        state.host_imports.remember_own(session_id);
    }
    page.insert(session_id.to_owned(), known);
    Ok(known)
}

/// 分類を持たない取り込み行へ起動元を書き足す。会話キーと source ごとに 1 回だけ行う。
async fn backfill(
    state: &AppState,
    done: &mut std::collections::HashSet<(String, String)>,
    keys: &[String],
    source: &str,
    fields: Option<&Value>,
) -> Result<(), AppError> {
    let Some(fields) = fields else {
        return Ok(());
    };
    for key in keys {
        if done.insert((key.clone(), source.to_owned())) {
            state
                .sessions
                .backfill_import_origin(key, source, fields)
                .await?;
        }
    }
    Ok(())
}

/// 渡されたファイルを順に解析して保存する。ファイルは成否にかかわらず処理済みとして記録する。
async fn ingest(
    state: &AppState,
    home: Option<&Path>,
    files: Vec<Candidate>,
    since: Option<DateTime<Utc>>,
    budget: usize,
) -> Result<Outcome, AppError> {
    let mut outcome = Outcome::default();
    let mut own_page = HashMap::new();
    let mut backfilled: std::collections::HashSet<(String, String)> = Default::default();
    for file in files {
        // 読んだ数が上限に達したら、残りは読まずに数える。生成中で飛ばした分は上限に数えない。
        if outcome.files_processed >= budget {
            outcome.left_over += 1;
            continue;
        }
        let (source, path) = (file.source, file.path.clone());
        let editor = file.editor.clone();
        // `Ok(None)`: composerData の status がまだ確定していない composer (読まず、記録もしない)。
        let parsed = tokio::task::spawn_blocking(move || match editor {
            Some((db, unit)) => {
                let status = cursor_editor::composer_status(&db, &unit.id)?;
                if cursor_editor::status_settled(status.as_deref()) {
                    cursor_editor::parse_composer(&db, &unit).map(Some)
                } else {
                    Ok(None)
                }
            }
            None => parse(source, &path).map(Some),
        })
        .await
        .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "import task failed"))?;
        if matches!(parsed, Ok(None)) {
            outcome.deferred += 1;
            continue;
        }
        outcome.files_processed += 1;
        let turns = match parsed {
            Ok(Some(turns)) => turns,
            _ => {
                outcome.errors.push(json!({"source":source,"file":display_path(home,&file.path),"message":"could not be read"}));
                // Cursor エディタの composer は書き込み中に読めないことがあるので、記録せず次に読み直す。
                if file.editor.is_none() {
                    state
                        .host_imports
                        .remember(source, &file.path, file.fingerprint, since);
                }
                continue;
            }
        };
        // 範囲指定で一部のターンが除かれるときは、消した行を取り込み直せないので掃除しない。
        let sweep_epoch = source == "cursor"
            && turns
                .iter()
                .all(|t| since.is_none_or(|s| t.completed_at >= s));
        let mut swept = false;
        for mut turn in turns {
            if since.is_some_and(|s| turn.completed_at < s) {
                continue;
            }
            turn.prompt = importer::redact(&turn.prompt);
            turn.response = importer::redact(&turn.response);
            turn.session_title = turn.session_title.as_deref().map(importer::redact);
            // 方針の表はツール名 (turn.source_kind) で引く。収集のソース名 (cursor-editor) とは別。
            let origin = launcher::classify(
                &turn.source_kind,
                turn.launcher.as_deref(),
                turn.is_subagent,
            );
            // Kotoyose が始めたセッションは、実行した側の会話として既にあるので取り込まない。
            let fields =
                launcher::metadata_fields(turn.launcher.as_deref(), origin, turn.is_subagent);
            let key = format!("host:{source}:{}", turn.session_id);
            // この session id の取り込み行の会話キー (旧 run は session id そのものを使っていた)。
            let mut keys = vec![key.clone()];
            if matches!(source, "claude" | "codex") {
                keys.push(turn.session_id.clone());
            }
            if origin == Origin::Own {
                outcome.skipped_own += 1;
                // 過去に取り込んだ自分の実行の写しも Mine から外す。
                backfill(state, &mut backfilled, &keys, "import", fields.as_ref()).await?;
                continue;
            }
            // 旧 Cursor パーサの 1970 年の行は、新しい時刻で取り込み直すので先に消す。
            if sweep_epoch && !swept && turn.received_at != DateTime::<Utc>::UNIX_EPOCH {
                swept = true;
                outcome.replaced += usize::try_from(
                    state
                        .sessions
                        .delete_epoch_import_rows(&key, "import")
                        .await?,
                )
                .unwrap_or(0);
            }
            let mut matched = None;
            if state
                .sessions
                .exists_duplicate(&key, turn.received_at, &turn.prompt)
                .await?
            {
                matched = Some(key.clone());
            // 旧 `/admin/imports/run` は session id そのものを会話キーにしていた。
            } else if matches!(source, "claude" | "codex")
                && state
                    .sessions
                    .exists_duplicate(&turn.session_id, turn.received_at, &turn.prompt)
                    .await?
            {
                matched = Some(turn.session_id.clone());
            }
            if let Some(existing) = matched {
                outcome.duplicates += 1;
                // 分類を持たない過去の取り込み行へ、起動元を書き足す (セッションごとに 1 回)。
                backfill(
                    state,
                    &mut backfilled,
                    &[existing],
                    "import",
                    fields.as_ref(),
                )
                .await?;
                continue;
            }
            // 索引のある重複確認を先に済ませ、取り込み済みのターンは自分の実行の確認へ進めない。
            if is_own(state, &mut own_page, &turn.session_id).await? {
                outcome.skipped_own += 1;
                continue;
            }
            let mut metadata = json!({"session_title":turn.session_title,"is_subagent":turn.is_subagent,"completed_at":turn.completed_at});
            launcher::merge_fields(&mut metadata, fields.as_ref());
            let id = state
                .sessions
                .record_received(kotoyose_storage::InteractionRecord {
                    conversation_key: Some(key.clone()),
                    runtime_session_id: Some(turn.session_id),
                    provider: Some(turn.source_kind),
                    model: turn.model,
                    source: Some("import".into()),
                    prompt: turn.prompt,
                    received_at: turn.received_at,
                    metadata,
                    ..Default::default()
                })
                .await?;
            // 完了できなかった行を in_progress のまま残すと、重複確認が取り込み済みとみなしてしまう。
            if let Err(error) = state
                .sessions
                .record_completed(
                    id,
                    &turn.response,
                    turn.tokens_in.and_then(|n| i32::try_from(n).ok()),
                    turn.tokens_out.and_then(|n| i32::try_from(n).ok()),
                )
                .await
            {
                let _ = state.sessions.record_failed(id, "import failed").await;
                return Err(error.into());
            }
            outcome.imported += 1;
            outcome.by_tool += usize::from(origin == Origin::Tool);
            // 範囲外などで重複に当たらなかった過去の行にも分類を書き足す。
            backfill(state, &mut backfilled, &keys, "import", fields.as_ref()).await?;
        }
        state
            .host_imports
            .remember(source, &file.path, file.fingerprint, since);
    }
    Ok(outcome)
}

fn outcome_json(outcome: &Outcome) -> serde_json::Map<String, Value> {
    let Value::Object(map) = json!({
        "status": "ok",
        "imported": outcome.imported,
        "duplicates": outcome.duplicates,
        "skipped_own": outcome.skipped_own,
        "by_tool": outcome.by_tool,
        "replaced": outcome.replaced,
        "files_processed": outcome.files_processed,
        "errors": outcome.errors,
    }) else {
        unreachable!("object literal")
    };
    map
}

/// フォルダ指定の取り込みで使えるツール。Cursor エディタは単一の DB なので含めない。
fn known_source(kind: &str) -> Option<&'static str> {
    SOURCES.iter().map(|(s, _)| *s).find(|s| *s == kind)
}

/// 一括収集で選べるツール (フォルダのツールと Cursor エディタ)。
fn collect_source(kind: &str) -> Option<&'static str> {
    source_names().into_iter().find(|s| *s == kind)
}

fn unsupported() -> AppError {
    AppError::new(StatusCode::UNPROCESSABLE_ENTITY, "unsupported source kind")
}

fn task_failed<E>(_: E) -> AppError {
    AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "import task failed")
}

/// symlink を解決したホーム。初回に 1 度だけ求め、失敗したら設定された値をそのまま使う。
async fn canonical_home(state: &AppState) -> Option<PathBuf> {
    let home = state.import_home.clone()?;
    if let Some(known) = state.host_imports.canonical_home.get() {
        return Some(known.clone());
    }
    let configured = home.clone();
    match tokio::task::spawn_blocking(move || std::fs::canonicalize(&configured)).await {
        Ok(Ok(resolved)) => Some(
            state
                .host_imports
                .canonical_home
                .get_or_init(|| resolved)
                .clone(),
        ),
        // 一時的な失敗は覚えず、次の取り込みでもう一度解決する。
        _ => Some(home),
    }
}

#[derive(Deserialize)]
pub struct CollectBody {
    #[serde(default)]
    source_kind: Option<String>,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    max_files: Option<usize>,
}

/// 既定のセッションフォルダの探索結果。走査できなかったフォルダは `scan_errors` に分ける。
struct Scan {
    candidates: Vec<Candidate>,
    scan_errors: Vec<Value>,
    unreadable: Vec<(&'static str, PathBuf)>,
}

/// Cursor エディタの DB から composer の単位を集める。DB が無ければ何も足さない。
fn scan_editor(home: &Path, candidates: &mut Vec<Candidate>, scan_errors: &mut Vec<Value>) {
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
    let db = cursor_editor::editor_db_path(Platform::current(), home, appdata.as_deref());
    let units = match cursor_editor::editor_db_present(&db) {
        Ok(false) => return,
        Ok(true) => cursor_editor::list_composers(&db),
        Err(error) => Err(error),
    };
    match units {
        Ok(units) => candidates.extend(units.into_iter().map(|unit| Candidate::composer(&db, unit))),
        Err(_) => scan_errors.push(json!({"source":cursor_editor::SOURCE,"file":display_path(Some(home),&db),"message":"could not be scanned"})),
    }
}

fn scan(home: &Path, sources: &[&'static str]) -> Scan {
    let mut candidates = Vec::new();
    let mut scan_errors = Vec::new();
    let mut unreadable = Vec::new();
    if sources.contains(&cursor_editor::SOURCE) {
        scan_editor(home, &mut candidates, &mut scan_errors);
    }
    for (source, relative) in SOURCES.iter().filter(|(s, _)| sources.contains(s)) {
        let root = home.join(relative);
        match discover_files(
            &root,
            source,
            &AtomicBool::new(false),
            usize::MAX,
            HOST_VISITED_LIMIT,
        ) {
            Ok(files) => {
                for file in files {
                    match Candidate::from(source, file) {
                        Ok(candidate) => candidates.push(candidate),
                        Err(path) => unreadable.push((*source, path)),
                    }
                }
            }
            Err(_) => scan_errors.push(json!({"source":source,"file":display_path(Some(home),&root),"message":"could not be scanned"})),
        }
    }
    // 全ツールをまたいで新しい順 (同時刻はパス順) に並べる。
    candidates.sort_by(|a, b| (b.fingerprint.0, &a.path).cmp(&(a.fingerprint.0, &b.path)));
    Scan {
        candidates,
        scan_errors,
        unreadable,
    }
}

/// 既定のセッションフォルダから、まだ取り込んでいないターンを 1 ページ分取り込む。
pub async fn collect(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<CollectBody>,
) -> Result<Response, AppError> {
    require_admin_csrf(&parts)?;
    let kind = body.source_kind.as_deref().unwrap_or("all");
    let sources: Vec<&'static str> = if kind == "all" {
        source_names()
    } else {
        vec![collect_source(kind).ok_or_else(unsupported)?]
    };
    let since = body
        .since
        .as_deref()
        .map(|s| {
            DateTime::parse_from_rfc3339(s)
                .map(|d| d.with_timezone(&Utc))
                .map_err(|_| AppError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid since"))
        })
        .transpose()?;
    let max_files = body
        .max_files
        .unwrap_or(DEFAULT_MAX_FILES)
        .clamp(1, MAX_FILES_CAP);
    let Ok(guard) = state.host_imports.running.clone().try_lock_owned() else {
        return Ok(busy());
    };
    // クライアントが切れても、書き込み途中のターンを残さないよう最後まで走らせる。
    let task = tokio::spawn(async move {
        let _guard = guard;
        collect_page(&state, &sources, since, max_files).await
    });
    let page = task.await.map_err(task_failed)??;
    Ok(Json(page).into_response())
}

async fn collect_page(
    state: &AppState,
    sources: &[&'static str],
    since: Option<DateTime<Utc>>,
    max_files: usize,
) -> Result<Value, AppError> {
    let home = canonical_home(state).await;
    let found = match home.clone() {
        Some(home) => {
            let sources = sources.to_vec();
            tokio::task::spawn_blocking(move || scan(&home, &sources))
                .await
                .map_err(task_failed)?
        }
        None => Scan {
            candidates: Vec::new(),
            scan_errors: Vec::new(),
            unreadable: Vec::new(),
        },
    };
    let (candidates, scan_errors) = (found.candidates, found.scan_errors);
    let unreadable: Vec<Value> = found
        .unreadable
        .into_iter()
        .filter(|(source, path)| state.host_imports.first_unreadable(source, path))
        .map(|(source, path)| json!({"source":source,"file":display_path(home.as_deref(),&path),"message":"could not be read"}))
        .collect();
    let since_ns = since.and_then(|s| s.timestamp_nanos_opt());
    let mut unchanged = 0;
    let mut changed = Vec::new();
    // 更新から間もない・生成中の composer。読まず、記録もしないので、あとのページや次の収集で読む。
    let mut deferred = 0;
    let now_ms = Utc::now().timestamp_millis();
    for candidate in candidates {
        if state.host_imports.covers(
            candidate.source,
            &candidate.path,
            candidate.fingerprint,
            since,
        ) {
            unchanged += 1;
        } else if since_ns.is_none_or(|ns| candidate.fingerprint.0 as i128 >= ns as i128) {
            if candidate
                .editor
                .as_ref()
                .is_some_and(|(_, unit)| !unit.is_settled(now_ms))
            {
                deferred += 1;
            } else {
                changed.push(candidate);
            }
        }
    }
    let mut outcome = ingest(state, home.as_deref(), changed, since, max_files).await?;
    let remaining = deferred + outcome.deferred + outcome.left_over;
    outcome.errors.extend(unreadable);
    let mut response = outcome_json(&outcome);
    response.insert("scan_errors".into(), json!(scan_errors));
    response.insert("files_unchanged".into(), json!(unchanged));
    response.insert("files_remaining".into(), json!(remaining));
    Ok(Value::Object(response))
}

#[derive(Deserialize)]
pub struct ImportBody {
    path: PathBuf,
    source_kind: String,
}

/// 指定されたセッションファイル、またはフォルダ内のセッションをすべて取り込む。
pub async fn run(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<ImportBody>,
) -> Result<Response, AppError> {
    require_admin_csrf(&parts)?;
    let mut roots = admin_crud::environment_roots("KOTOYOSE_IMPORT_ROOTS");
    if let Some(home) = &state.import_home {
        // cursor と grok は、既定のセッションフォルダだけを許可する (設定や認証情報を含む親は許可しない)。
        roots.extend(
            [
                ".claude",
                ".codex",
                ".local/share/kotoyose",
                ".cursor/chats",
                ".grok/sessions",
            ]
            .map(|relative| home.join(relative)),
        );
    }
    let path = tokio::fs::canonicalize(&body.path)
        .await
        .map_err(|_| AppError::new(StatusCode::NOT_FOUND, "import path not found"))?;
    admin_crud::require_contained(
        &path,
        &admin_crud::canonical_roots(roots),
        "import path outside allowed roots",
    )?;
    let source = known_source(&body.source_kind).ok_or_else(unsupported)?;
    let Ok(guard) = state.host_imports.running.clone().try_lock_owned() else {
        return Ok(busy());
    };
    let task = tokio::spawn(async move {
        let _guard = guard;
        run_import(&state, path, source).await
    });
    let outcome = task.await.map_err(task_failed)??;
    Ok(Json(Value::Object(outcome_json(&outcome))).into_response())
}

async fn run_import(
    state: &AppState,
    path: PathBuf,
    source: &'static str,
) -> Result<Outcome, AppError> {
    let (candidates, unreadable) = tokio::task::spawn_blocking(move || -> Result<_, AppError> {
        let files = if path.is_dir() {
            discover_files(
                &path,
                source,
                &AtomicBool::new(false),
                FOLDER_MAX_FILES,
                HOST_VISITED_LIMIT,
            )?
        } else {
            let metadata = std::fs::metadata(&path).ok();
            vec![SessionFile {
                modified: metadata.as_ref().and_then(|m| m.modified().ok()),
                size: metadata.map_or(0, |m| m.len()),
                path,
            }]
        };
        let (mut candidates, mut unreadable) = (Vec::new(), Vec::new());
        for file in files {
            match Candidate::from(source, file) {
                Ok(candidate) => candidates.push(candidate),
                Err(path) => unreadable.push(path),
            }
        }
        Ok((candidates, unreadable))
    })
    .await
    .map_err(task_failed)??;
    let home = canonical_home(state).await;
    let mut outcome = ingest(state, home.as_deref(), candidates, None, usize::MAX).await?;
    for path in unreadable {
        outcome.errors.push(json!({"source":source,"file":display_path(home.as_deref(),&path),"message":"could not be read"}));
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests;
