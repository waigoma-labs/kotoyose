//! Place 上の 1 ファイルの読み取りと download。境界は Place の roots で、Host は runtime の files、Child は Child hub へ委ねる。
//! download は Host の Place だけで、roots の内側でも Kotoyose の状態と資格情報の場所は渡さない。
use super::folders::{FolderSite, folder_site};
use crate::{
    ChildFolderError,
    auth::{RequireAdmin, reject_foreign_origin},
    error::AppError,
    linked_paths,
    state::AppState,
};
use axum::{
    Json,
    body::Body,
    extract::{Path, Query, State},
    http::{StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use kotoyose_protocol::{FileReadRequest, FileReadResult, FolderErrorReason};
use kotoyose_runtime::files::{FILE_READ_LIMIT, FileError, OpenedFile, open_file, read_file};
use serde::Deserialize;
use std::{io, path::PathBuf, sync::Arc};
use tokio::io::AsyncReadExt;

#[derive(Deserialize)]
pub struct FileQuery {
    path: Option<String>,
}

const OUTSIDE: &str = "path is outside the place's folders";
const NOT_FOUND: &str = "file does not exist";
const PROTECTED: &str = "This file is in a protected location and cannot be downloaded";
const TOO_LARGE: &str = "This file is larger than 2 GiB and cannot be downloaded";

/// download できる 1 ファイルの上限。upload の 1 ファイルの上限と同じ値。
const DOWNLOAD_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
/// download で一度に読む大きさ。
const DOWNLOAD_CHUNK: u64 = 64 * 1024;

pub async fn read(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(place): Path<String>,
    Query(query): Query<FileQuery>,
) -> Result<Json<FileReadResult>, AppError> {
    let path = required_path(query)?;
    let site = folder_site(&*state.config.read().await, &place)?;
    Ok(Json(read_file_in(&state, site, path).await?))
}

/// ファイルをそのまま保存させる。中身は画面で表示も実行もさせない。Range は受けない。
pub async fn download(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(place): Path<String>,
    Query(query): Query<FileQuery>,
    parts: Parts,
) -> Response {
    if let Err(response) = reject_foreign_origin(&parts) {
        return *response;
    }
    download_file(&state, &place, query)
        .await
        .unwrap_or_else(IntoResponse::into_response)
}

async fn download_file(
    state: &AppState,
    place: &str,
    query: FileQuery,
) -> Result<Response, AppError> {
    let path = PathBuf::from(required_path(query)?);
    let site = folder_site(&*state.config.read().await, place)?;
    let roots = match site {
        FolderSite::Host { roots } => roots,
        FolderSite::Child { name, .. } => {
            return Err(AppError::new(
                StatusCode::CONFLICT,
                format!("Download is not available yet for files on Child '{name}'"),
            ));
        }
    };
    let opened = tokio::task::spawn_blocking(move || open_for_download(&path, &roots))
        .await
        .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "file task failed"))??;
    Ok(attachment(opened))
}

/// 読み取りと同じ検査で開き、開いた fd の実パスが保護された場所なら渡さない。
/// 判定の間に差し替わって別の場所へ解決される場合も断る。
fn open_for_download(path: &std::path::Path, roots: &[PathBuf]) -> Result<OpenedFile, AppError> {
    let opened = open_file(path, roots).map_err(host_file_error)?;
    if linked_paths::validate(&opened.path).ok().as_ref() != Some(&opened.path) {
        return Err(AppError::new(StatusCode::FORBIDDEN, PROTECTED));
    }
    if opened.size > DOWNLOAD_LIMIT {
        return Err(AppError::new(StatusCode::PAYLOAD_TOO_LARGE, TOO_LARGE));
    }
    Ok(opened)
}

/// Console の origin で中身が HTML などとして動かないよう、常に添付の octet-stream にする。
fn attachment(opened: OpenedFile) -> Response {
    let name = opened
        .path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".into());
    let headers = [
        (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
        (header::CONTENT_LENGTH, opened.size.to_string()),
        (
            header::CONTENT_DISPOSITION,
            format!("attachment; filename*=UTF-8''{}", encode_file_name(&name)),
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        (
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'".to_owned(),
        ),
        (header::CACHE_CONTROL, "no-store".to_owned()),
        (header::ACCEPT_RANGES, "none".to_owned()),
    ];
    (headers, exact_body(opened.file, opened.size)).into_response()
}

/// RFC 5987 の `attr-char` 以外を、UTF-8 のバイトごとに `%XX` にする。
fn encode_file_name(name: &str) -> String {
    name.bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

/// `size` バイトちょうどを流す。途中でファイルが縮んだら本文をエラーで切り、短いファイルを完成扱いにさせない。
fn exact_body(file: std::fs::File, size: u64) -> Body {
    let mut file = tokio::fs::File::from_std(file);
    Body::from_stream(async_stream::stream! {
        let mut remaining = size;
        while remaining > 0 {
            let mut chunk = vec![0; remaining.min(DOWNLOAD_CHUNK) as usize];
            match file.read(&mut chunk).await {
                Ok(0) => {
                    yield Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "file shrank while it was being downloaded",
                    ));
                    return;
                }
                Ok(read) => {
                    chunk.truncate(read);
                    remaining -= read as u64;
                    yield Ok(Bytes::from(chunk));
                }
                Err(error) => {
                    yield Err(error);
                    return;
                }
            }
        }
    })
}

fn required_path(query: FileQuery) -> Result<String, AppError> {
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
    Ok(path)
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
