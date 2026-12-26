//! 保存先 (SQLite か PostgreSQL) の確認・切り替えの予約・バックアップの管理 API。
use super::chat::require_admin_csrf;
use crate::{
    auth::RequireAdmin,
    error::AppError,
    state::AppState,
    storage_choice::{CONNECT_TIMEOUT, Choice, StorageChoice, Switch, backup_path, env_url},
};
use axum::{Json, extract::State, http::StatusCode, http::request::Parts};
use kotoyose_storage::StoragePool;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

fn unprocessable(message: impl Into<String>) -> AppError {
    AppError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn internal(error: anyhow::Error) -> AppError {
    tracing::error!(error = %format!("{error:#}"), "saving the storage settings failed");
    AppError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The storage settings could not be saved. See the Host log.",
    )
}

/// 接続先の表示。利用者名とパスワードは出さない。PostgreSQL の URL でなければ None。
fn address(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    if !matches!(url.scheme(), "postgres" | "postgresql") {
        return None;
    }
    Some(format!(
        "{}:{}{}",
        url.host_str().unwrap_or("localhost"),
        url.port().unwrap_or(5432),
        url.path()
    ))
}

fn choice_view(choice: &Choice, storage: &StorageChoice) -> Value {
    match choice {
        Choice::Sqlite => json!({
            "kind": "sqlite",
            "path": storage.sqlite_path().display().to_string(),
        }),
        Choice::Postgres { url } => {
            let from_env = url.is_none();
            let url = url.clone().or_else(|| env_url().ok().flatten());
            json!({
                "kind": "postgres",
                "address": url.as_deref().and_then(address),
                "from_env": from_env,
            })
        }
    }
}

/// まだ本体へ移していない書き込み (`-wal`) も合わせた大きさ。
fn sqlite_size(path: &Path) -> u64 {
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    [path, Path::new(&wal)]
        .iter()
        .filter_map(|file| std::fs::metadata(file).ok())
        .map(|file| file.len())
        .sum()
}

fn view(state: &AppState) -> Value {
    let supervised = state.host_update.supervised();
    let Some(storage) = &state.storage else {
        return json!({"current": {"kind": "memory"}, "managed": false, "supervised": supervised});
    };
    let size = match storage.current() {
        Choice::Sqlite => Some(sqlite_size(storage.sqlite_path())),
        Choice::Postgres { .. } => None,
    };
    json!({
        "managed": true,
        "supervised": supervised,
        "current": choice_view(storage.current(), storage),
        "size_bytes": size,
        // 環境変数にも接続先があれば、URL を入れずに PostgreSQL へ戻れる。
        "env_postgres": env_url().ok().flatten().as_deref().and_then(address),
        "pending": storage.pending().map(|switch| json!({
            "to": choice_view(&switch.to, storage),
            "copy": switch.copy,
        })),
        "error": storage.last_error(),
    })
}

/// `GET /admin/settings/storage`
pub async fn get(_admin: RequireAdmin, State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(view(&state))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Sqlite,
    Postgres,
}

#[derive(Deserialize)]
pub struct Plan {
    /// None なら予約を取り消す。
    kind: Option<Kind>,
    /// 空なら環境変数の接続先。
    #[serde(default)]
    url: String,
    #[serde(default)]
    copy: bool,
}

fn managed(state: &AppState) -> Result<&StorageChoice, AppError> {
    state.storage.as_deref().ok_or_else(|| {
        AppError::new(
            StatusCode::CONFLICT,
            "This Host keeps data in memory only (KOTOYOSE_STORAGE=memory).",
        )
    })
}

/// `PUT /admin/settings/storage` — 次の起動での切り替えを予約する。PostgreSQL は、つながることを確かめてから。
pub async fn put(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<Plan>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let storage = managed(&state)?;
    let to = match body.kind {
        None => None,
        Some(Kind::Sqlite) => Some(Choice::Sqlite),
        Some(Kind::Postgres) => {
            let url = Some(body.url.trim().to_owned()).filter(|url| !url.is_empty());
            let target = match &url {
                Some(url) => url.clone(),
                None => env_url()
                    .ok()
                    .flatten()
                    .ok_or_else(|| unprocessable("Enter a PostgreSQL URL."))?,
            };
            if address(&target).is_none() {
                return Err(unprocessable(
                    "This is not a PostgreSQL URL. Use postgres://user:password@host:5432/database.",
                ));
            }
            match tokio::time::timeout(CONNECT_TIMEOUT, StoragePool::check_postgres(&target)).await
            {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    return Err(unprocessable(format!(
                        "PostgreSQL did not accept it: {error}"
                    )));
                }
                Err(_) => return Err(unprocessable("PostgreSQL did not answer in time.")),
            }
            Some(Choice::Postgres { url })
        }
    };
    let pending = to.filter(|to| to != storage.current()).map(|to| Switch {
        to,
        copy: body.copy,
    });
    storage.plan(pending).map_err(internal)?;
    Ok(Json(view(&state)))
}

/// `POST /admin/settings/storage/backup` — 動かしたまま、SQLite の内容をファイルに書き出す。
pub async fn backup(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let storage = managed(&state)?;
    if *storage.current() != Choice::Sqlite {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            "Use pg_dump to back up PostgreSQL.",
        ));
    }
    let path = backup_path(storage.sqlite_path());
    state.sessions.backup(&path).await?;
    let size = std::fs::metadata(&path).ok().map(|m| m.len());
    Ok(Json(
        json!({"path": path.display().to_string(), "size_bytes": size}),
    ))
}

#[cfg(test)]
mod tests {
    use super::address;

    #[test]
    fn an_address_never_shows_the_user_or_the_password() {
        let url = format!("postgres://kotoyose:{}@192.0.2.7/chats", "pw");
        assert_eq!(address(&url).as_deref(), Some("192.0.2.7:5432/chats"));
        assert_eq!(address("mysql://192.0.2.7/chats"), None);
        assert_eq!(address("not a url"), None);
    }
}
