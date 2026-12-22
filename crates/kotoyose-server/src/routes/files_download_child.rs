//! Child の Place のファイルの download。chunk を 1 つずつ引いて流す。次の chunk は本文が読まれてから引くので、
//! ブラウザが遅ければ Child も待ち、client が切れれば (本文が drop されて) 引くのも止まる。
use super::{DOWNLOAD_LIMIT, NOT_FOUND, OUTSIDE, PROTECTED, TOO_LARGE, attachment_headers};
use crate::{
    child_hub::downloads::{ChildDownload, DownloadError},
    error::AppError,
    state::AppState,
};
use axum::{
    body::Body,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::Bytes;
use kotoyose_protocol::file_transfer::{
    CHUNK_BYTES, ChunkFailureReason, ChunkRequest, ChunkResult,
};
use std::{io, time::Duration};

/// Child が混んでいると答えたときに、間を置いて送り直す回数。
const BUSY_RETRIES: u32 = 5;
const BUSY_DELAY: Duration = Duration::from_millis(200);

pub(super) async fn download(
    state: &AppState,
    name: &str,
    roots: Vec<String>,
    path: String,
) -> Result<Response, AppError> {
    let download = state
        .child_hub
        .start_download(name)
        .await
        .map_err(|error| refusal(name, error))?;
    let mut request = ChunkRequest {
        path,
        roots,
        offset: 0,
        len: CHUNK_BYTES as u64,
    };
    // ヘッダーを返す前に最初の chunk を取り、断る理由は状態コードで返す。
    let first = chunk(&download, &request)
        .await
        .map_err(|error| refusal(name, error))?;
    if first.size > DOWNLOAD_LIMIT {
        return Err(AppError::new(StatusCode::PAYLOAD_TOO_LARGE, TOO_LARGE));
    }
    let bytes = expected(&first, 0).map_err(|_| refusal(name, malformed()))?;
    let headers = attachment_headers(file_name(&first.name), first.size);
    let ChunkResult {
        size,
        mtime_ns,
        identity,
        ..
    } = first;
    let child = name.to_owned();
    let body = Body::from_stream(async_stream::stream! {
        let mut offset = bytes.len() as u64;
        if !bytes.is_empty() {
            yield Ok(Bytes::from(bytes));
        }
        // 途中の失敗は本文をエラーで切る。Content-Length に届かないので、完成扱いにならない。
        while offset < size {
            request.offset = offset;
            let next = match chunk(&download, &request).await {
                Ok(next) if (next.size, next.mtime_ns) == (size, mtime_ns) && next.identity == identity => {
                    expected(&next, offset)
                }
                Ok(_) => Err("file changed while it was being downloaded".to_owned()),
                Err(error) => Err(format!("{error:?}")),
            };
            match next {
                Ok(bytes) => {
                    offset += bytes.len() as u64;
                    yield Ok(Bytes::from(bytes));
                }
                Err(error) => {
                    tracing::warn!(child = %child, %error, "a download from a child was cut off");
                    yield Err(io::Error::other(error));
                    return;
                }
            }
        }
    });
    Ok((headers, body).into_response())
}

async fn chunk(
    download: &ChildDownload,
    request: &ChunkRequest,
) -> Result<ChunkResult, DownloadError> {
    for _ in 0..BUSY_RETRIES {
        match download.chunk(request).await {
            Err(DownloadError::Refused(failure)) if failure.reason == ChunkFailureReason::Busy => {
                tokio::time::sleep(BUSY_DELAY).await;
            }
            other => return other,
        }
    }
    download.chunk(request).await
}

/// `offset` からの chunk として過不足の無い中身。
fn expected(result: &ChunkResult, offset: u64) -> Result<Vec<u8>, String> {
    let bytes = STANDARD
        .decode(&result.data)
        .map_err(|_| "child sent unreadable data".to_owned())?;
    let want = result.size.saturating_sub(offset).min(CHUNK_BYTES as u64);
    if bytes.len() as u64 != want {
        return Err("child sent a chunk of the wrong length".into());
    }
    Ok(bytes)
}

/// Child が返した名前の、最後の要素だけを使う。
fn file_name(name: &str) -> &str {
    name.rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("download")
}

fn malformed() -> DownloadError {
    DownloadError::Invalid("malformed chunk".into())
}

/// Child の文言は返さず、名前を含む固定の文にする。
fn refusal(name: &str, error: DownloadError) -> AppError {
    let child = |status, rest: &str| AppError::new(status, format!("Child '{name}' {rest}"));
    let failure = match error {
        DownloadError::Offline => return child(StatusCode::SERVICE_UNAVAILABLE, "is offline"),
        DownloadError::Unsupported => {
            return child(StatusCode::CONFLICT, "must be updated to download files");
        }
        DownloadError::Busy => return busy(name),
        DownloadError::Timeout => {
            return child(StatusCode::GATEWAY_TIMEOUT, "did not answer in time");
        }
        DownloadError::Invalid(message) => {
            tracing::warn!(child = name, %message, "child sent an invalid download reply");
            return child(StatusCode::BAD_GATEWAY, "sent an invalid file reply");
        }
        DownloadError::Refused(failure) => failure,
    };
    match failure.reason {
        ChunkFailureReason::OutsideRoots => AppError::new(StatusCode::FORBIDDEN, OUTSIDE),
        ChunkFailureReason::NotFound => AppError::new(StatusCode::NOT_FOUND, NOT_FOUND),
        ChunkFailureReason::Invalid => AppError::new(StatusCode::BAD_REQUEST, "path is not valid"),
        ChunkFailureReason::Protected => AppError::new(StatusCode::FORBIDDEN, PROTECTED),
        ChunkFailureReason::TooLarge => AppError::new(StatusCode::PAYLOAD_TOO_LARGE, TOO_LARGE),
        ChunkFailureReason::Changed => AppError::new(
            StatusCode::CONFLICT,
            "The file changed while it was being read. Try again",
        ),
        ChunkFailureReason::Busy => busy(name),
        ChunkFailureReason::Other => {
            tracing::warn!(child = name, child_message = %failure.message, "child rejected a download");
            child(
                StatusCode::UNPROCESSABLE_ENTITY,
                "rejected the file request",
            )
        }
    }
}

fn busy(name: &str) -> AppError {
    AppError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        format!("Child '{name}' is busy with other downloads. Try again shortly"),
    )
}

#[cfg(test)]
#[path = "files_download_child_tests.rs"]
mod tests;
