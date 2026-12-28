//! 見張り役が読む設定ファイル (Windows の Host の `host.env`) の読み書き。書いた値が効くのは次の起動から。
use crate::{error::AppError, state::AppState};
use axum::http::StatusCode;
use kotoyose_runtime::env_file;
use std::{
    io::Write,
    path::Path,
    sync::{Mutex, MutexGuard},
};

/// 読んでから書くまでに、もう 1 つの変更を挟まない。
static WRITING: Mutex<()> = Mutex::new(());

pub(crate) fn lock() -> MutexGuard<'static, ()> {
    WRITING.lock().unwrap_or_else(|error| error.into_inner())
}

/// 設定ファイルが無い Host では、`why` を返して断る。
pub(crate) fn path<'a>(state: &'a AppState, why: &str) -> Result<&'a Path, AppError> {
    state
        .settings_file
        .as_deref()
        .ok_or_else(|| AppError::new(StatusCode::CONFLICT, why))
}

pub(crate) fn read(path: &Path) -> Result<String, AppError> {
    std::fs::read_to_string(path).map_err(|error| failed("reading", &error))
}

fn failed(action: &str, error: &std::io::Error) -> AppError {
    tracing::error!(%error, "{action} the settings file failed");
    AppError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The setting could not be saved. See the Host log.",
    )
}

/// 効いている値。行が壊れていると、次の起動で見張り役が断るので、先にここで断る。
pub(crate) fn written(text: &str, key: &str) -> Result<Option<String>, AppError> {
    env_file::entries(text)
        .map(|entries| {
            entries
                .into_iter()
                .rfind(|(name, _)| *name == key)
                .map(|(_, value)| value.to_owned())
        })
        .map_err(|line| {
            AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "Line {} of the settings file is not KEY=VALUE. Fix it first.",
                    line.0
                ),
            )
        })
}

/// 途中で止まっても、前の中身か新しい中身のどちらかが残る。
pub(crate) fn replace(path: &Path, text: &str) -> Result<(), AppError> {
    let write = || {
        let folder = path.parent().unwrap_or(Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        file.write_all(text.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    };
    write().map_err(|error: std::io::Error| failed("writing", &error))
}
