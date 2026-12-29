use super::chat::require_admin_csrf;
use super::tags::warn_tag_failure;
use crate::{auth::RequireAdmin, child_auto_apply, error::AppError, state::AppState};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{StatusCode, request::Parts},
};
use kotoyose_domain::{
    ConfigV2, Machine, McpServer, ModelOverride, ModelRef, Place, TagKind, ToolsetRef,
    remove_toolset_refs,
};
use kotoyose_runtime::paths::simplified;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};

/// 項目の削除後に、その項目のタグも消す。タグを持てない種類 (combo・place) は `None`。
/// 設定の削除は済んでいるので、タグの失敗は記録だけして削除の成功を返す。
async fn cascade_tags(state: &AppState, kind: Option<TagKind>, name: &str) {
    if let Some(kind) = kind {
        warn_tag_failure(
            state.tags.delete_entity(kind, name).await,
            "delete",
            kind,
            name,
        );
    }
}

/// alias の削除に合わせて、client の許可一覧と alias / toolset の委譲先から外す。
/// client の `*` は特定の alias を指さないので残す。
fn detach_alias_refs(config: &mut ConfigV2, name: &str) {
    for client in config.clients.values_mut() {
        client.aliases.retain(|alias| alias != name);
    }
    for alias in config.aliases.values_mut() {
        alias.delegates.retain(|delegate| delegate != name);
    }
    remove_toolset_refs(config, ToolsetRef::Delegate, name);
}

/// 削除時に他の項目からの参照を外さない種類に渡す。
fn keep_refs(_: &mut ConfigV2, _: &str) {}

macro_rules! crud {
    ($list:ident, $put:ident, $delete:ident, $field:ident, $tags:expr) => {
        crud!($list, $put, $delete, $field, $tags, keep_refs);
    };
    ($list:ident, $put:ident, $delete:ident, $field:ident, $tags:expr, $detach:expr) => {
        crud!(@list_delete $list, $delete, $field, $tags, $detach);
        pub async fn $put(_admin:RequireAdmin, State(state):State<Arc<AppState>>, Path(name):Path<String>, parts:Parts, Json(body):Json<Value>) -> Result<Json<Value>,AppError> {
            require_admin_csrf(&parts)?;
            let mut guard=state.config.write().await;
            let mut config=guard.clone();
            let entry=serde_json::from_value(body).map_err(|_| AppError::new(StatusCode::UNPROCESSABLE_ENTITY,"invalid configuration entry"))?;
            config.$field.insert(name.clone(),entry);
            *guard = state.commit_config(config).await?;
            Ok(Json(json!({"status":"ok","name":name})))
        }
    };
    (@list_delete $list:ident, $delete:ident, $field:ident, $tags:expr, $detach:expr) => {
        pub async fn $list(_admin:RequireAdmin, State(state):State<Arc<AppState>>) -> Json<Value> {
            Json(json!({stringify!($field): state.config.read().await.$field}))
        }
        pub async fn $delete(_admin:RequireAdmin, State(state):State<Arc<AppState>>, Path(name):Path<String>, parts:Parts) -> Result<Json<Value>,AppError> {
            require_admin_csrf(&parts)?;
            let mut guard=state.config.write().await;
            let mut config=guard.clone();
            if config.$field.remove(&name).is_none() { return Err(AppError::new(StatusCode::NOT_FOUND,"entry not found")); }
            $detach(&mut config, &name);
            *guard = state.commit_config(config).await?;
            cascade_tags(&state, $tags, &name).await;
            Ok(Json(json!({"status":"ok"})))
        }
    }
}

crud!(
    aliases,
    put_alias,
    delete_alias,
    aliases,
    Some(TagKind::Alias),
    detach_alias_refs
);
crud!(pools, put_pool, delete_pool, pools, None);
crud!(
    toolsets,
    put_toolset,
    delete_toolset,
    toolsets,
    Some(TagKind::Toolset)
);
crud!(@list_delete places, delete_place, places, None, keep_refs);

/// place の保存。本文は place の項目と、任意の `same_as_child`。
/// - `true`: Child が今許可しているフォルダを `roots` に書き、以後も Child に合わせる。
/// - `false`: 送られた `roots` を使い、合わせるのをやめる。
/// - 無し (前からの呼び出し): `roots` をそのまま使う。`roots` も場所も変わらなければ、合わせている印は残す。
pub async fn put_place(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    parts: Parts,
    Json(mut body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let invalid = |detail: &str| AppError::new(StatusCode::UNPROCESSABLE_ENTITY, detail);
    let same_as_child = match body
        .as_object_mut()
        .and_then(|body| body.remove("same_as_child"))
    {
        None | Some(Value::Null) => None,
        Some(Value::Bool(value)) => Some(value),
        Some(_) => return Err(invalid("same_as_child must be true or false")),
    };
    let mut entry: Place =
        serde_json::from_value(body).map_err(|_| invalid("invalid configuration entry"))?;
    let mut guard = state.config.write().await;
    let child = match (&entry.on, same_as_child) {
        (Machine::Child(child), Some(true)) => Some(child.clone()),
        (_, Some(true)) => return Err(invalid("same_as_child needs a child place")),
        // 印は「Host が最後に書いた roots」と比べるので、変えていなければ同じ Child に付け直しても同じ。
        (Machine::Child(child), None) if child_auto_apply::follows(&state, &name, &entry) => {
            Some(child.clone())
        }
        _ => None,
    };
    if let (Some(child), Some(true)) = (&child, same_as_child) {
        entry.roots = child_auto_apply::child_folders(&state, child);
        if entry.roots.is_empty() {
            return Err(AppError::new(
                StatusCode::CONFLICT,
                "the child has not reported any folders yet",
            ));
        }
        if entry.cwd.is_none() {
            entry.cwd = entry.roots.first().cloned();
        }
    }
    let roots = entry.roots.clone();
    let mut config = guard.clone();
    config.places.insert(name.clone(), entry);
    *guard = state.commit_config(config).await?;
    let target = child.as_deref().map(|child| (child, roots));
    child_auto_apply::set_following(&state, &name, target).await?;
    Ok(Json(json!({"status":"ok","name":name})))
}

/// MCP の削除。alias / toolset からの参照も同じ書き込みで外す。一覧は `admin_mcp::list` (伏せ字付き)。
pub async fn delete_mcp(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let mut guard = state.config.write().await;
    let mut config = guard.clone();
    if config.mcps.remove(&name).is_none() {
        return Err(AppError::new(StatusCode::NOT_FOUND, "entry not found"));
    }
    super::admin_mcp::detach_mcp_refs(&mut config, &name);
    *guard = state.commit_config(config).await?;
    state.mcp_status.write().await.invalidate(&name);
    cascade_tags(&state, Some(TagKind::Mcp), &name).await;
    Ok(Json(json!({"status":"ok"})))
}

/// 一覧で伏せた `***` は、同名 MCP の同じ env / headers キーに保存済みの値へ戻す。
pub async fn put_mcp(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    parts: Parts,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let mut entry: McpServer = serde_json::from_value(body).map_err(|_| {
        AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid configuration entry",
        )
    })?;
    let mut guard = state.config.write().await;
    restore_masked_values(&mut entry, guard.mcps.get(&name))?;
    let mut config = guard.clone();
    config.mcps.insert(name.clone(), entry);
    *guard = state.commit_config(config).await?;
    state.mcp_status.write().await.invalidate(&name);
    Ok(Json(json!({"status":"ok","name":name})))
}

pub(super) fn restore_masked_values(
    next: &mut McpServer,
    current: Option<&McpServer>,
) -> Result<(), AppError> {
    // stdio は command / args だけでなく env 全体が実行文脈になる。NODE_OPTIONS や
    // LD_PRELOAD 等の追加・変更で伏せ字値を持ち出せないよう、伏せ字以外の env も不変を要求する。
    let same_destination = match (&*next, current) {
        (
            McpServer::Stdio { command, args, env },
            Some(McpServer::Stdio {
                command: old_command,
                args: old_args,
                env: old_env,
            }),
        ) => {
            command == old_command
                && args == old_args
                && env.keys().eq(old_env.keys())
                && env
                    .iter()
                    .all(|(key, value)| value == "***" || old_env.get(key) == Some(value))
        }
        (McpServer::Http { url, .. }, Some(McpServer::Http { url: old_url, .. }))
        | (McpServer::Sse { url, .. }, Some(McpServer::Sse { url: old_url, .. })) => url == old_url,
        _ => false,
    };
    let has_mask = match &*next {
        McpServer::Stdio { env, .. } => env.values().any(|v| v == "***"),
        McpServer::Http { headers, .. } | McpServer::Sse { headers, .. } => {
            headers.values().any(|v| v == "***")
        }
    };
    if has_mask && current.is_some() && !same_destination {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "masked values can only be reused with the same destination; re-enter them",
        ));
    }
    let (values, saved) = match next {
        McpServer::Stdio { env, .. } => (
            env,
            match current {
                Some(McpServer::Stdio { env, .. }) => Some(env),
                _ => None,
            },
        ),
        McpServer::Http { headers, .. } | McpServer::Sse { headers, .. } => (
            headers,
            match current {
                Some(McpServer::Http { headers, .. } | McpServer::Sse { headers, .. }) => {
                    Some(headers)
                }
                _ => None,
            },
        ),
    };
    for (key, value) in values.iter_mut().filter(|(_, value)| *value == "***") {
        *value = saved
            .and_then(|saved| saved.get(key))
            .ok_or_else(|| {
                AppError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "masked placeholder '***' has no existing value to preserve",
                )
            })?
            .clone();
    }
    Ok(())
}

/// combo の cooldown 状態。鍵は `{connection}|{model_ref}` で、同じモデルなら combo をまたいで共有する。
pub async fn pool_state(_admin: RequireAdmin, State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({"pools":*state.pool_state.read().await}))
}

fn model_ref_of(raw: &str) -> Result<String, AppError> {
    ModelRef::parse(raw).map_err(|_| {
        AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "model reference must be <provider>/<model>",
        )
    })?;
    Ok(raw.to_owned())
}

/// モデルごとの上書きの一覧 (キーはモデル参照)。モデルの一覧そのものは `/admin/components/catalog`。
pub async fn models(_admin: RequireAdmin, State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({"models": state.config.read().await.models}))
}

/// 1 件の上書き。`model_ref` は URL エンコードされた `<provider>/<model>`。
pub async fn get_model(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(model_ref): Path<String>,
) -> Result<Json<Value>, AppError> {
    let model_ref = model_ref_of(&model_ref)?;
    let config = state.config.read().await;
    let over = config
        .models
        .get(&model_ref)
        .ok_or_else(|| AppError::new(StatusCode::NOT_FOUND, "entry not found"))?;
    Ok(Json(json!({"model_ref": model_ref, "override": over})))
}

pub async fn put_model(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(model_ref): Path<String>,
    parts: Parts,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let model_ref = model_ref_of(&model_ref)?;
    let entry: ModelOverride = serde_json::from_value(body).map_err(|_| {
        AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid configuration entry",
        )
    })?;
    let mut guard = state.config.write().await;
    let mut config = guard.clone();
    config.models.insert(model_ref.clone(), entry);
    *guard = state.commit_config(config).await?;
    Ok(Json(json!({"status":"ok","model_ref":model_ref})))
}

pub async fn delete_model(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(model_ref): Path<String>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let model_ref = model_ref_of(&model_ref)?;
    let mut guard = state.config.write().await;
    let mut config = guard.clone();
    if config.models.remove(&model_ref).is_none() {
        return Err(AppError::new(StatusCode::NOT_FOUND, "entry not found"));
    }
    *guard = state.commit_config(config).await?;
    Ok(Json(json!({"status":"ok"})))
}
pub async fn reload(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let path = state
        .config_path
        .as_ref()
        .ok_or_else(|| AppError::new(StatusCode::CONFLICT, "config path is not configured"))?;
    let mut guard = state.config.write().await;
    let text = tokio::fs::read_to_string(path)
        .await
        .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "config read failed"))?;
    *guard = kotoyose_domain::ConfigV2::from_yaml_str(&text)?;
    state.publish_host_mcp_catalog(&guard);
    Ok(Json(json!({"status":"ok"})))
}
#[derive(Deserialize)]
pub struct BrowseQuery {
    path: Option<PathBuf>,
}
/// この PC のうち、Console から見てよい範囲。
async fn browse_roots(state: &AppState) -> Vec<PathBuf> {
    let mut roots = environment_roots("KOTOYOSE_BROWSE_ROOTS");
    roots.extend(kotoyose_runtime::home::user_home());
    for alias in state.config.read().await.aliases.values() {
        roots.extend(alias.cwd.iter().map(PathBuf::from));
        roots.extend(alias.cwd_allowed_roots.iter().map(PathBuf::from));
    }
    roots
}

/// Admin + CSRF で、`browse` が見せる範囲にフォルダを作る。既にあれば、そのフォルダを返す。
pub async fn create_folder(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<super::folders::CreateBody>,
) -> Result<Json<kotoyose_protocol::FolderCreateResult>, AppError> {
    require_admin_csrf(&parts)?;
    let roots = browse_roots(&state).await;
    super::folders::create_on_host(body.path, roots)
        .await
        .map(Json)
}

pub async fn browse(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Query(query): Query<BrowseQuery>,
) -> Result<Json<Value>, AppError> {
    let path = match query.path {
        Some(p) if !p.as_os_str().is_empty() && p != std::path::Path::new("~") => p,
        _ => kotoyose_runtime::home::user_home()
            .ok_or_else(|| AppError::new(StatusCode::NOT_FOUND, "home unavailable"))?,
    };
    if !path.is_absolute() {
        return Err(AppError::new(
            StatusCode::BAD_REQUEST,
            "absolute path required",
        ));
    }
    let path = tokio::fs::canonicalize(path)
        .await
        .map_err(|_| AppError::new(StatusCode::NOT_FOUND, "directory not found"))?;
    let roots = canonical_roots(browse_roots(&state).await);
    require_contained(&path, &roots, "path outside allowed roots")?;
    // 許可した範囲とは、どちらも実パスの表記 (Windows では `\\?\`) のまま比べる。
    let parent = path
        .parent()
        .filter(|p| roots.iter().any(|root| p.starts_with(root)))
        .map(|parent| simplified(parent.to_owned()));
    let path = simplified(path);
    let mut reader = tokio::fs::read_dir(&path)
        .await
        .map_err(|_| AppError::new(StatusCode::FORBIDDEN, "directory unavailable"))?;
    let mut entries = Vec::new();
    while let Some(entry) = reader
        .next_entry()
        .await
        .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "directory read failed"))?
    {
        if entries.len() >= 2000 {
            break;
        }
        if let Ok(kind) = entry.file_type().await
            && (kind.is_dir() || kind.is_file())
        {
            entries.push(json!({"name":entry.file_name().to_string_lossy(),"path":entry.path(),"is_dir":kind.is_dir()}));
        }
    }
    entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    let directories: Vec<_> = entries.iter().filter(|e| e["is_dir"] == true).collect();
    let files: Vec<_> = entries.iter().filter(|e| e["is_dir"] == false).collect();
    Ok(Json(
        json!({"current":path,"path":path,"parent":parent,"entries":entries,"directories":directories,"files":files}),
    ))
}
pub async fn delete_connection(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let mut guard = state.config.write().await;
    let mut next = guard.clone();
    if next.connections.remove(&name).is_none() {
        return Err(AppError::new(StatusCode::NOT_FOUND, "entry not found"));
    }
    if let Some(metadata) = next
        .settings
        .get_mut("migration_v1_subscription_secrets")
        .and_then(serde_yaml_ng::Value::as_mapping_mut)
    {
        metadata.remove(serde_yaml_ng::Value::String(name.clone()));
    }
    // `models.<m>.connections` pins a model to those connections; a dangling name fails validation, and an
    // emptied pin means "any connection of the provider", so report both for the caller.
    let mut unpinned = Vec::new();
    let mut unrestricted = Vec::new();
    for (key, over) in &mut next.models {
        let before = over.connections.len();
        over.connections.retain(|pinned| pinned != &name);
        if over.connections.len() == before {
            continue;
        }
        unpinned.push(key.clone());
        if over.connections.is_empty() {
            unrestricted.push(key.clone());
        }
    }
    next.models
        .retain(|key, over| !unrestricted.contains(key) || *over != ModelOverride::default());
    // The title generator's candidates may name this connection; drop them rather than refuse the delete
    // (a missing connection would only be skipped at run time). Report the models that lost a candidate.
    let mut title_settings = next.title_generation()?;
    let mut title_candidates_removed = Vec::new();
    title_settings.candidates.retain(|candidate| {
        let keep = candidate.connection != name;
        if !keep {
            title_candidates_removed.push(candidate.model.clone());
        }
        keep
    });
    if !title_candidates_removed.is_empty() {
        next.set_title_generation(Some(&title_settings))?;
    }
    // The approval judge's candidates are handled the same way.
    let mut judge_settings = next.approval_judge()?;
    let mut judge_candidates_removed = Vec::new();
    judge_settings.candidates.retain(|candidate| {
        let keep = candidate.connection != name;
        if !keep {
            judge_candidates_removed.push(candidate.model.clone());
        }
        keep
    });
    if !judge_candidates_removed.is_empty() {
        next.set_approval_judge(Some(&judge_settings))?;
    }
    // A new connection that reuses the name must not inherit its automatic messages.
    let mut usage_windows = next.usage_windows()?;
    if usage_windows.remove(&name).is_some() {
        next.set_usage_windows(&usage_windows)?;
    }
    // The source inspection's candidates are handled the same way.
    let mut inspection_settings = next.source_inspection()?;
    let mut inspection_candidates_removed = Vec::new();
    inspection_settings.candidates.retain(|candidate| {
        let keep = candidate.connection != name;
        if !keep {
            inspection_candidates_removed.push(candidate.model.clone());
        }
        keep
    });
    if !inspection_candidates_removed.is_empty() {
        next.set_source_inspection(&inspection_settings)?;
    }
    *guard = state.commit_config(next).await?;
    state.provider_cache.write().await.clear();
    Ok(Json(
        json!({"status":"ok","unpinned":unpinned,"unrestricted":unrestricted,"title_candidates_removed":title_candidates_removed,"judge_candidates_removed":judge_candidates_removed,"inspection_candidates_removed":inspection_candidates_removed}),
    ))
}

pub(super) fn environment_roots(name: &str) -> Vec<PathBuf> {
    std::env::var_os(name)
        .map(|v| std::env::split_paths(&v).collect())
        .unwrap_or_default()
}
pub(super) fn canonical_roots(roots: Vec<PathBuf>) -> Vec<PathBuf> {
    roots
        .into_iter()
        .filter_map(|p| p.canonicalize().ok())
        .filter(|p| p.is_dir())
        .collect()
}
pub(super) fn require_contained(
    path: &std::path::Path,
    roots: &[PathBuf],
    message: &str,
) -> Result<(), AppError> {
    if roots.iter().any(|root| path.starts_with(root)) {
        Ok(())
    } else {
        Err(AppError::new(StatusCode::FORBIDDEN, message))
    }
}
