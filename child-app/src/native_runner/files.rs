//! Child 上の 1 ファイル読み取り。許可 root は「要求の roots」と「policy の workspace_roots」の交差だけ。
use super::{emit, folders::intersect_roots, protected::Protected};
use crate::{frame::Frame, runner::Event, state::Policy};
use anyhow::{Context, Result};
use kotoyose_protocol::{FileReadRequest, FolderErrorPayload, FolderErrorReason, file_kinds};
use kotoyose_runtime::files::{self, FILE_READ_LIMIT};
use std::path::PathBuf;
use tokio::sync::mpsc;

/// これ以下まで縮めても収まらないときは諦める。
const MIN_FRAME_RETRY: u64 = 4096;

/// `Frame::parse` が長さ超過で返すメッセージ。
const FRAME_TOO_LONG: &str = "invalid frame length";

/// 拒否は error 種別の frame にし、文面と構造化した理由を載せる。
fn file_error(id: u32, message: String, reason: Option<FolderErrorReason>) -> Result<Frame> {
    let payload = FolderErrorPayload { message, reason };
    Ok(Frame::new(
        id,
        file_kinds::READ_ERROR,
        serde_json::to_value(payload)?,
    ))
}

/// `file_read` を処理する。`max_bytes` は Child 側の上限で切り詰める (runtime が適用する)。
pub(super) async fn run(
    sender: &mpsc::Sender<Event>,
    id: u32,
    policy: &Policy,
    protected: Protected,
    payload: &serde_json::Value,
) -> Result<()> {
    let request: FileReadRequest =
        serde_json::from_value(payload.clone()).context("invalid file_read request")?;
    let (requested, allowed) = (request.roots, policy.workspace_roots.clone());
    let roots = tokio::task::spawn_blocking(move || intersect_roots(&requested, &allowed))
        .await
        .context("file task failed")??;
    let path = PathBuf::from(request.path);
    let protected = std::sync::Arc::new(protected);
    let mut max_bytes = request.max_bytes.min(FILE_READ_LIMIT);
    // 同期 FS 読み取りは async executor を塞がないよう blocking pool で行う。
    // 本文を JSON に載せると通常レコードの上限 (1 MiB) を超えうるので、収まるまで読む量を半分にして
    // 読み直す。切り詰めた分は `truncated` で伝わる。
    let frame = loop {
        let (path, roots, protected) = (path.clone(), roots.clone(), protected.clone());
        let result = tokio::task::spawn_blocking(move || {
            // 中身を読む前に、開いた実体の場所で断る。
            let opened = files::open_file(&path, &roots)?;
            if protected.contains(&opened.path) {
                return Ok(None);
            }
            files::read_opened(opened, max_bytes).map(Some)
        })
        .await
        .context("file task failed")?;
        match result {
            Ok(None) => {
                break file_error(
                    id,
                    "file is in a protected location".into(),
                    Some(FolderErrorReason::Protected),
                )?;
            }
            Ok(Some(result)) => {
                match Frame::try_new(id, file_kinds::READ_RESULT, serde_json::to_value(result)?) {
                    Ok(frame) => break frame,
                    // 縮めて直るのはフレームの長さ超過だけ。他の失敗はそのまま返す。
                    Err(error)
                        if max_bytes > MIN_FRAME_RETRY
                            && error.to_string().contains(FRAME_TOO_LONG) =>
                    {
                        max_bytes /= 2
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(error) => {
                break file_error(id, error.to_string(), error.reason())?;
            }
        }
    };
    emit(sender, frame).await
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
