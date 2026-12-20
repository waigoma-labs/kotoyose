//! Place 上の 1 ファイルの読み取り。境界は Place の roots だけで、Host は runtime の files、Child は Child hub へ委ねる。
use super::folders::{FolderSite, folder_site};
use crate::{ChildFolderError, auth::RequireAdmin, error::AppError, state::AppState};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use kotoyose_protocol::{FileReadRequest, FileReadResult, FolderErrorReason};
use kotoyose_runtime::files::{FILE_READ_LIMIT, FileError, read_file};
use serde::Deserialize;
use std::{path::PathBuf, sync::Arc};

#[derive(Deserialize)]
pub struct FileQuery {
    path: Option<String>,
}

const OUTSIDE: &str = "path is outside the place's folders";
const NOT_FOUND: &str = "file does not exist";

pub async fn read(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(place): Path<String>,
    Query(query): Query<FileQuery>,
) -> Result<Json<FileReadResult>, AppError> {
    let path = query
        .path
        .filter(|path| !path.is_empty())
        .ok_or_else(|| AppError::new(StatusCode::BAD_REQUEST, "path is required"))?;
    if !std::path::Path::new(&path).is_absolute() {
        return Err(AppError::new(
            StatusCode::BAD_REQUEST,
            "path must be absolute",
        ));
    }
    let site = folder_site(&*state.config.read().await, &place)?;
    Ok(Json(read_file_in(&state, site, path).await?))
}

async fn read_file_in(
    state: &AppState,
    site: FolderSite,
    path: String,
) -> Result<FileReadResult, AppError> {
    match site {
        FolderSite::Host { roots } => {
            let path = PathBuf::from(path);
            tokio::task::spawn_blocking(move || read_file(&path, &roots, FILE_READ_LIMIT))
                .await
                .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "file task failed"))?
                .map_err(host_file_error)
        }
        FolderSite::Child { name, roots } => state
            .child_hub
            .read_file(
                &name,
                FileReadRequest {
                    path,
                    roots,
                    max_bytes: FILE_READ_LIMIT,
                },
            )
            .await
            .map_err(|error| child_file_error(&name, error)),
    }
}

fn host_file_error(error: FileError) -> AppError {
    match error {
        FileError::NotAbsolute | FileError::ParentSegment => {
            AppError::new(StatusCode::BAD_REQUEST, error.to_string())
        }
        FileError::OutsideRoots => AppError::new(StatusCode::FORBIDDEN, OUTSIDE),
        FileError::NotFound => AppError::new(StatusCode::NOT_FOUND, NOT_FOUND),
        FileError::Io => AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "file read failed"),
    }
}

/// Child の失敗を HTTP 応答にする。文面は Child の文言を返さず、名前を含む固定の文にする。
fn child_file_error(name: &str, error: ChildFolderError) -> AppError {
    match error {
        ChildFolderError::Offline => AppError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("Child '{name}' is offline"),
        ),
        ChildFolderError::Unsupported => AppError::new(
            StatusCode::CONFLICT,
            format!("Child '{name}' must be updated to open files"),
        ),
        ChildFolderError::Timeout => AppError::new(
            StatusCode::GATEWAY_TIMEOUT,
            format!("Child '{name}' did not answer in time"),
        ),
        ChildFolderError::Rejected {
            reason: Some(FolderErrorReason::OutsideRoots),
            ..
        } => AppError::new(StatusCode::FORBIDDEN, OUTSIDE),
        ChildFolderError::Rejected {
            reason: Some(FolderErrorReason::NotFound),
            ..
        } => AppError::new(StatusCode::NOT_FOUND, NOT_FOUND),
        ChildFolderError::Rejected {
            reason: Some(FolderErrorReason::Invalid),
            ..
        } => AppError::new(StatusCode::BAD_REQUEST, "path is not valid"),
        ChildFolderError::Rejected { reason, message } => {
            tracing::warn!(child = name, ?reason, child_message = %message, "child rejected a file request");
            AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("Child '{name}' rejected the file request"),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_failures_map_to_status_and_plain_sentence() {
        let rejected = |reason| ChildFolderError::Rejected {
            reason,
            message: "child runtime text".into(),
        };
        let cases = [
            (ChildFolderError::Offline, 503, "Child 'desktop' is offline"),
            (
                ChildFolderError::Unsupported,
                409,
                "Child 'desktop' must be updated to open files",
            ),
            (
                ChildFolderError::Timeout,
                504,
                "Child 'desktop' did not answer in time",
            ),
            (
                rejected(Some(FolderErrorReason::OutsideRoots)),
                403,
                OUTSIDE,
            ),
            (rejected(Some(FolderErrorReason::NotFound)), 404, NOT_FOUND),
            (
                rejected(Some(FolderErrorReason::Invalid)),
                400,
                "path is not valid",
            ),
            (
                rejected(None),
                422,
                "Child 'desktop' rejected the file request",
            ),
        ];
        for (error, status, message) in cases {
            let mapped = child_file_error("desktop", error.clone());
            assert_eq!(mapped.status.as_u16(), status, "{error:?}");
            assert_eq!(mapped.detail, message, "{error:?}");
        }
    }
}
