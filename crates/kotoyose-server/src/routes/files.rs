//! Place 上の 1 ファイルの読み取りと download と画像の表示。境界は Place の roots で、Host は runtime の files、Child は Child hub へ委ねる。
//! roots の内側でも Kotoyose の状態と資格情報の場所は、読み取りも download もさせない。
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
use kotoyose_runtime::files::{FILE_READ_LIMIT, FileError, OpenedFile, open_file, read_opened};
use serde::Deserialize;
use std::{io, path::PathBuf, sync::Arc};
use tokio::io::AsyncReadExt;

#[derive(Deserialize)]
pub struct FileQuery {
    path: Option<String>,
}

#[path = "files_download_child.rs"]
mod download_child;

const OUTSIDE: &str = "path is outside the place's folders";
const NOT_FOUND: &str = "file does not exist";
const PROTECTED: &str = "This file is in a protected location and cannot be downloaded";
const PROTECTED_READ: &str = "This file is in a protected location and cannot be opened";
const TOO_LARGE: &str = "This file is larger than 2 GiB and cannot be downloaded";
const IMAGE_TOO_LARGE: &str = "This image is larger than 20 MiB and is not shown";
const NOT_AN_IMAGE: &str = "This file is not a PNG, JPEG, GIF or WebP image";

/// download できる 1 ファイルの上限。upload の 1 ファイルの上限と同じ値。
const DOWNLOAD_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
/// download で一度に読む大きさ。
const DOWNLOAD_CHUNK: u64 = 64 * 1024;
/// 画面に出す画像 1 枚の上限。Chat に添付できる画像の上限と同じ値。
const IMAGE_LIMIT: u64 = 20 * 1024 * 1024;
/// 画像の種類を見分けるのに要る先頭のバイト数。
const IMAGE_HEAD: usize = 12;

/// ファイルの渡し方。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Serve {
    /// 保存させる。中身は表示も実行もさせない。
    Attachment,
    /// 画面の中に出す。中身が決まった画像の形式のときだけ通す。
    Image,
}

impl Serve {
    fn check_size(self, size: u64) -> Result<(), AppError> {
        let (limit, message) = match self {
            Self::Attachment => (DOWNLOAD_LIMIT, TOO_LARGE),
            Self::Image => (IMAGE_LIMIT, IMAGE_TOO_LARGE),
        };
        if size > limit {
            return Err(AppError::new(StatusCode::PAYLOAD_TOO_LARGE, message));
        }
        Ok(())
    }

    /// `head` はファイルの先頭。名前や拡張子は種類の判断に使わない。
    fn headers(
        self,
        name: &str,
        size: u64,
        head: &[u8],
    ) -> Result<[(header::HeaderName, String); 7], AppError> {
        let (content_type, disposition) = match self {
            Self::Attachment => ("application/octet-stream", "attachment"),
            Self::Image => (
                image_type(head).ok_or_else(|| {
                    AppError::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, NOT_AN_IMAGE)
                })?,
                "inline",
            ),
        };
        Ok(file_headers(content_type, disposition, name, size))
    }
}

/// 先頭のバイト列から決める画像の種類。スクリプトを持てる SVG は扱わない。
fn image_type(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if head.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if head.len() >= IMAGE_HEAD && head.starts_with(b"RIFF") && &head[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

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
    serve(&state, &place, query, &parts, Serve::Attachment).await
}

/// 返答の中の画像を出す。読める場所は download と同じで、画像でない中身は断る。
pub async fn image(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(place): Path<String>,
    Query(query): Query<FileQuery>,
    parts: Parts,
) -> Response {
    serve(&state, &place, query, &parts, Serve::Image).await
}

async fn serve(
    state: &AppState,
    place: &str,
    query: FileQuery,
    parts: &Parts,
    how: Serve,
) -> Response {
    if let Err(response) = reject_foreign_origin(parts) {
        return *response;
    }
    serve_file(state, place, query, how)
        .await
        .unwrap_or_else(IntoResponse::into_response)
}

async fn serve_file(
    state: &AppState,
    place: &str,
    query: FileQuery,
    how: Serve,
) -> Result<Response, AppError> {
    let path = required_path(query)?;
    let site = folder_site(&*state.config.read().await, place)?;
    check_absolute(&site, &path)?;
    let roots = match site {
        FolderSite::Host { roots } => roots,
        FolderSite::Child { name, roots } => {
            return download_child::download(state, &name, roots, path, how).await;
        }
    };
    let path = PathBuf::from(path);
    tokio::task::spawn_blocking(move || {
        let mut opened = open_unprotected(&path, &roots, PROTECTED)?;
        how.check_size(opened.size)?;
        let head = head(&mut opened.file)
            .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "file read failed"))?;
        response(opened, &head, how)
    })
    .await
    .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "file task failed"))?
}

/// 先頭を読み、読む位置を元に戻す。
fn head(file: &mut std::fs::File) -> io::Result<Vec<u8>> {
    use std::io::{Read, Seek};
    let mut head = Vec::with_capacity(IMAGE_HEAD);
    file.by_ref()
        .take(IMAGE_HEAD as u64)
        .read_to_end(&mut head)?;
    file.rewind()?;
    Ok(head)
}

/// 読み取りと同じ検査で開き、開いた fd の実パスが保護された場所なら渡さない。
/// 判定の間に差し替わって別の場所へ解決される場合も断る。
fn open_unprotected(
    path: &std::path::Path,
    roots: &[PathBuf],
    refusal: &'static str,
) -> Result<OpenedFile, AppError> {
    let opened = open_file(path, roots).map_err(host_file_error)?;
    if linked_paths::validate(&opened.path).ok().as_ref() != Some(&opened.path) {
        return Err(AppError::new(StatusCode::FORBIDDEN, refusal));
    }
    Ok(opened)
}

fn response(opened: OpenedFile, head: &[u8], how: Serve) -> Result<Response, AppError> {
    let name = opened
        .path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".into());
    let headers = how.headers(&name, opened.size, head)?;
    Ok((headers, exact_body(opened.file, opened.size)).into_response())
}

/// Console の origin で中身が HTML などとして動かないよう、種類は `Serve` が決めたものに固定する。
fn file_headers(
    content_type: &str,
    disposition: &str,
    name: &str,
    size: u64,
) -> [(header::HeaderName, String); 7] {
    [
        (header::CONTENT_TYPE, content_type.to_owned()),
        (header::CONTENT_LENGTH, size.to_string()),
        (
            header::CONTENT_DISPOSITION,
            format!("{disposition}; filename*=UTF-8''{}", encode_file_name(name)),
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        (
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'".to_owned(),
        ),
        (header::CACHE_CONTROL, "no-store".to_owned()),
        (header::ACCEPT_RANGES, "none".to_owned()),
    ]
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
    Ok(path)
}

/// Child の path は、Host と違う OS の書き方 (`C:\\...` など) でありうる。
fn check_absolute(site: &FolderSite, path: &str) -> Result<(), AppError> {
    let absolute = match site {
        FolderSite::Host { .. } => std::path::Path::new(path).is_absolute(),
        FolderSite::Child { .. } => kotoyose_domain::policy::normalize_path(path).is_ok(),
    };
    absolute
        .then_some(())
        .ok_or_else(|| AppError::new(StatusCode::BAD_REQUEST, "path must be absolute"))
}

async fn read_file_in(
    state: &AppState,
    site: FolderSite,
    path: String,
) -> Result<FileReadResult, AppError> {
    check_absolute(&site, &path)?;
    match site {
        FolderSite::Host { roots } => {
            let path = PathBuf::from(path);
            tokio::task::spawn_blocking(move || {
                let opened = open_unprotected(&path, &roots, PROTECTED_READ)?;
                read_opened(opened, FILE_READ_LIMIT).map_err(host_file_error)
            })
            .await
            .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "file task failed"))?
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
        ChildFolderError::Rejected {
            reason: Some(FolderErrorReason::Protected),
            ..
        } => AppError::new(StatusCode::FORBIDDEN, PROTECTED_READ),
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
    fn only_the_leading_bytes_decide_the_image_type() {
        for (head, expected) in [
            (&b"\x89PNG\r\n\x1a\n\0\0\0\r"[..], Some("image/png")),
            (b"\xff\xd8\xff\xe0\0\x10JFIF\0\x01", Some("image/jpeg")),
            (b"GIF89a\x01\0\x01\0\0\0", Some("image/gif")),
            (b"RIFF\x10\0\0\0WEBP", Some("image/webp")),
            (b"RIFF\x10\0\0\0WAVE", None),
            (b"RIFF", None),
            (b"<svg xmlns=", None),
            (b"<!doctype ht", None),
            (b"", None),
        ] {
            assert_eq!(image_type(head), expected, "{head:?}");
        }
    }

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
                rejected(Some(FolderErrorReason::Protected)),
                403,
                PROTECTED_READ,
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
