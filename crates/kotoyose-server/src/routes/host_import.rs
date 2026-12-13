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
    discover::{HOST_VISITED_LIMIT, SOURCES, discover, parse},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::AtomicBool},
};

const DEFAULT_MAX_FILES: usize = 100;
const MAX_FILES_CAP: usize = 500;
/// フォルダ指定の取り込みで読むファイル数の上限。
const FOLDER_MAX_FILES: usize = 2000;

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
    /// 取り込みは同時に 1 本だけ。
    running: tokio::sync::Mutex<()>,
}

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

fn fingerprint(path: &Path) -> Option<Fingerprint> {
    let metadata = std::fs::metadata(path).ok()?;
    let nanos = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((nanos, metadata.len()))
}

struct Candidate {
    source: &'static str,
    path: PathBuf,
    fingerprint: Fingerprint,
}

#[derive(Default)]
struct Outcome {
    imported: usize,
    duplicates: usize,
    skipped_own: usize,
    files_processed: usize,
    errors: Vec<Value>,
}

/// 渡されたファイルを順に解析して保存する。ファイルは成否にかかわらず処理済みとして記録する。
async fn ingest(
    state: &AppState,
    home: Option<&Path>,
    files: Vec<Candidate>,
    since: Option<DateTime<Utc>>,
) -> Result<Outcome, AppError> {
    let mut outcome = Outcome::default();
    let mut own: HashMap<String, bool> = HashMap::new();
    for file in files {
        let (source, path) = (file.source, file.path.clone());
        let parsed = tokio::task::spawn_blocking(move || parse(source, &path))
            .await
            .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "import task failed"))?;
        outcome.files_processed += 1;
        let turns = match parsed {
            Ok(turns) => turns,
            Err(_) => {
                outcome.errors.push(json!({"source":source,"file":display_path(home,&file.path),"message":"could not be read"}));
                state
                    .host_imports
                    .remember(source, &file.path, file.fingerprint, since);
                continue;
            }
        };
        for mut turn in turns {
            if since.is_some_and(|s| turn.completed_at < s) {
                continue;
            }
            turn.prompt = importer::redact(&turn.prompt);
            turn.response = importer::redact(&turn.response);
            turn.session_title = turn.session_title.as_deref().map(importer::redact);
            let is_own = match own.get(&turn.session_id) {
                Some(known) => *known,
                None => {
                    let known = state
                        .sessions
                        .is_own_runtime_session(&turn.session_id)
                        .await?;
                    own.insert(turn.session_id.clone(), known);
                    known
                }
            };
            if is_own {
                outcome.skipped_own += 1;
                continue;
            }
            let key = format!("host:{source}:{}", turn.session_id);
            let mut duplicate = state
                .sessions
                .exists_duplicate(&key, turn.received_at, &turn.prompt)
                .await?;
            // 旧 `/admin/imports/run` は session id そのものを会話キーにしていた。
            if !duplicate && matches!(source, "claude" | "codex") {
                duplicate = state
                    .sessions
                    .exists_duplicate(&turn.session_id, turn.received_at, &turn.prompt)
                    .await?;
            }
            if duplicate {
                outcome.duplicates += 1;
                continue;
            }
            let id = state
                .sessions
                .record_received(kotoyose_storage::InteractionRecord {
                    conversation_key: Some(key),
                    runtime_session_id: Some(turn.session_id),
                    provider: Some(turn.source_kind),
                    model: turn.model,
                    source: Some("import".into()),
                    prompt: turn.prompt,
                    received_at: turn.received_at,
                    metadata: json!({"session_title":turn.session_title,"is_subagent":turn.is_subagent,"completed_at":turn.completed_at}),
                    ..Default::default()
                })
                .await?;
            state
                .sessions
                .record_completed(
                    id,
                    &turn.response,
                    turn.tokens_in.and_then(|n| i32::try_from(n).ok()),
                    turn.tokens_out.and_then(|n| i32::try_from(n).ok()),
                )
                .await?;
            outcome.imported += 1;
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
        "files_processed": outcome.files_processed,
        "errors": outcome.errors,
    }) else {
        unreachable!("object literal")
    };
    map
}

fn known_source(kind: &str) -> Option<&'static str> {
    SOURCES.iter().map(|(s, _)| *s).find(|s| *s == kind)
}

fn unsupported() -> AppError {
    AppError::new(StatusCode::UNPROCESSABLE_ENTITY, "unsupported source kind")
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
        SOURCES.iter().map(|(s, _)| *s).collect()
    } else {
        vec![known_source(kind).ok_or_else(unsupported)?]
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
    let Ok(_running) = state.host_imports.running.try_lock() else {
        return Ok(busy());
    };
    let home = state.import_home.clone();
    let mut errors = Vec::new();
    let mut candidates = Vec::new();
    if let Some(home) = &home {
        for (source, relative) in SOURCES.iter().filter(|(s, _)| sources.contains(s)) {
            let root = home.join(relative);
            let scan = root.clone();
            let found = tokio::task::spawn_blocking(move || {
                discover(
                    &scan,
                    source,
                    &AtomicBool::new(false),
                    usize::MAX,
                    HOST_VISITED_LIMIT,
                )
            })
            .await
            .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "import task failed"))?;
            match found {
                Ok(paths) => candidates.extend(paths.into_iter().filter_map(|path| {
                    let fingerprint = fingerprint(&path)?;
                    Some(Candidate {
                        source,
                        path,
                        fingerprint,
                    })
                })),
                Err(_) => errors.push(json!({"source":source,"file":display_path(Some(home),&root),"message":"could not be scanned"})),
            }
        }
    }
    // 全ツールをまたいで新しい順 (同時刻はパス順) に並べ、ページ単位で先頭から取る。
    candidates.sort_by(|a, b| (b.fingerprint.0, &a.path).cmp(&(a.fingerprint.0, &b.path)));
    let since_ns = since.and_then(|s| s.timestamp_nanos_opt());
    let mut unchanged = 0;
    let mut changed = Vec::new();
    for candidate in candidates {
        if state.host_imports.covers(
            candidate.source,
            &candidate.path,
            candidate.fingerprint,
            since,
        ) {
            unchanged += 1;
        } else if since_ns.is_none_or(|ns| candidate.fingerprint.0 as i128 >= ns as i128) {
            changed.push(candidate);
        }
    }
    let remaining = changed.len().saturating_sub(max_files);
    changed.truncate(max_files);
    let mut outcome = ingest(&state, home.as_deref(), changed, since).await?;
    errors.append(&mut outcome.errors);
    outcome.errors = errors;
    let mut response = outcome_json(&outcome);
    response.insert("files_unchanged".into(), json!(unchanged));
    response.insert("files_remaining".into(), json!(remaining));
    Ok(Json(Value::Object(response)).into_response())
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
        roots.extend([
            home.join(".claude"),
            home.join(".codex"),
            home.join(".local/share/kotoyose"),
        ]);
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
    let Ok(_running) = state.host_imports.running.try_lock() else {
        return Ok(busy());
    };
    let scan = path.clone();
    let files = tokio::task::spawn_blocking(
        move || -> Result<Vec<PathBuf>, kotoyose_storage::StorageError> {
            if scan.is_dir() {
                discover(
                    &scan,
                    source,
                    &AtomicBool::new(false),
                    FOLDER_MAX_FILES,
                    HOST_VISITED_LIMIT,
                )
            } else {
                Ok(vec![scan])
            }
        },
    )
    .await
    .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "import task failed"))??;
    let candidates = files
        .into_iter()
        .map(|path| Candidate {
            source,
            fingerprint: fingerprint(&path).unwrap_or_default(),
            path,
        })
        .collect();
    let outcome = ingest(&state, state.import_home.as_deref(), candidates, None).await?;
    Ok(Json(Value::Object(outcome_json(&outcome))).into_response())
}

#[cfg(test)]
mod tests;
