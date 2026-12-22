//! Host の download に、Child のファイルを 1 chunk ずつ渡す。境界は [`super::files`] の読み取りと同じ。
//!
//! 要求のたびに開き直して検査する。転送の状態は持たないので、Host が引くのをやめれば何も残らない。
use super::{emit, folders::intersect_roots, protected::Protected};
use crate::{frame::Frame, runner::Event, state::Policy};
use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::STANDARD};
use kotoyose_protocol::file_transfer::{
    CHUNK_BYTES, CHUNK_ERROR, CHUNK_RESULT, ChunkFailure, ChunkFailureReason, ChunkRequest,
    ChunkResult, MAX_FILE_BYTES,
};
use kotoyose_runtime::files::{self, FileError, OpenedFile};
use std::{
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
use tokio::sync::mpsc;

type Failure = (ChunkFailureReason, &'static str);

const CHANGED: Failure = (
    ChunkFailureReason::Changed,
    "file changed while it was being read",
);
const IO: Failure = (ChunkFailureReason::Other, "file read failed");

pub(super) async fn run(
    sender: &mpsc::Sender<Event>,
    id: u32,
    policy: &Policy,
    protected: Protected,
    payload: &serde_json::Value,
) -> Result<()> {
    let request: ChunkRequest =
        serde_json::from_value(payload.clone()).context("invalid file_chunk request")?;
    let allowed = policy.workspace_roots.clone();
    let read = tokio::task::spawn_blocking(move || {
        let roots = intersect_roots(&request.roots, &allowed)?;
        Ok::<_, anyhow::Error>(chunk(&request, &roots, &protected))
    })
    .await
    .context("file task failed")??;
    let frame = match read {
        Ok(result) => Frame::try_new(id, CHUNK_RESULT, serde_json::to_value(result)?)?,
        Err((reason, message)) => {
            let failure = ChunkFailure {
                reason,
                message: message.into(),
            };
            Frame::new(id, CHUNK_ERROR, serde_json::to_value(failure)?)
        }
    };
    emit(sender, frame).await
}

fn chunk(
    request: &ChunkRequest,
    roots: &[PathBuf],
    protected: &Protected,
) -> Result<ChunkResult, Failure> {
    let OpenedFile {
        mut file,
        size,
        path,
    } = files::open_file(Path::new(&request.path), roots).map_err(|error| match error {
        FileError::OutsideRoots => (
            ChunkFailureReason::OutsideRoots,
            "path is outside the allowed folders",
        ),
        FileError::NotFound => (ChunkFailureReason::NotFound, "file does not exist"),
        FileError::NotAbsolute | FileError::ParentSegment => {
            (ChunkFailureReason::Invalid, "path is not valid")
        }
        FileError::Io => IO,
    })?;
    if protected.contains(&path) {
        return Err((
            ChunkFailureReason::Protected,
            "file is in a protected location",
        ));
    }
    if size > MAX_FILE_BYTES {
        return Err((ChunkFailureReason::TooLarge, "file is too large"));
    }
    let stamp = |file: &std::fs::File| {
        file.metadata()
            .map(|meta| (meta.len(), files::modified_ns(&meta)))
            .map_err(|_| IO)
    };
    let before = stamp(&file)?;
    if before.0 != size || request.offset > size {
        return Err(CHANGED);
    }
    let len = request
        .len
        .min(CHUNK_BYTES as u64)
        .min(size - request.offset);
    let mut bytes = vec![0; len as usize];
    file.seek(SeekFrom::Start(request.offset)).map_err(|_| IO)?;
    file.read_exact(&mut bytes)
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::UnexpectedEof => CHANGED,
            _ => IO,
        })?;
    if stamp(&file)? != before {
        return Err(CHANGED);
    }
    Ok(ChunkResult {
        data: STANDARD.encode(bytes),
        size,
        mtime_ns: before.1,
        identity: files::identity(&file).unwrap_or_default(),
        name: path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
    })
}

#[cfg(test)]
#[path = "file_chunk_tests.rs"]
mod tests;
