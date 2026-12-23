//! この会話そのものを変える道具 (`rename_conversation` と `set_working_folder`)。対象は常に grant の会話で、会話 ID は引数に取らない。
//! 管理者の会話の親の turn だけが使える (委譲の子には grant が無い。API キーには会話が無い)。
use crate::{
    ADMIN_OWNER,
    commands::{FolderAccess, Place},
    delegation::{Caller, Grant, ToolError},
    session_folder::MoveError,
    state::AppState,
};
use kotoyose_domain::Surface;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

/// 道具が付ける名前の長さの上限 (文字数)。
const TITLE_MAX_CHARS: usize = 80;

/// 一覧に並べる判定と実行時の判定で同じ条件を使う。
pub(super) fn admin_grant(caller: &Caller) -> Result<&Arc<Grant>, ToolError> {
    match caller {
        Caller::Grant(grant) if grant.owner == ADMIN_OWNER && grant.policy.is_none() => Ok(grant),
        _ => Err(ToolError(
            "Only the owner's own conversation can be changed with this tool".into(),
        )),
    }
}

fn storage(error: kotoyose_storage::StorageError) -> ToolError {
    tracing::warn!(%error, "could not change the conversation");
    ToolError("Could not save the change".into())
}

pub(super) async fn rename(
    state: &AppState,
    caller: &Caller,
    title: &str,
) -> Result<Value, ToolError> {
    let key = &admin_grant(caller)?.parent_conversation_key;
    // 保存のときの整形 (`set_session_title`) と同じく、空白をまとめてから数える。
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = title.replace('\0', "");
    if title.trim().is_empty() {
        return Err(ToolError("title must not be empty".into()));
    }
    if title.chars().count() > TITLE_MAX_CHARS {
        return Err(ToolError(format!(
            "title must be at most {TITLE_MAX_CHARS} characters"
        )));
    }
    let previous = state
        .sessions
        .get_session_title(key)
        .await
        .map_err(storage)?;
    let saved = state
        .sessions
        .set_session_title(key, Some(&title))
        .await
        .map_err(storage)?;
    let mut value = json!({"title": saved});
    if let Some(previous) = previous {
        value["previous_title"] = json!(previous);
    }
    Ok(value)
}

/// 作業フォルダを変えられる turn か。一覧と実行で同じ条件を使う。
pub(super) fn folder_access(
    caller: &Caller,
) -> Result<(&Arc<Grant>, Option<&str>, &FolderAccess), ToolError> {
    let grant = admin_grant(caller)?;
    grant
        .commands()
        .filter(|access| {
            access.place == Place::Local && access.approval.ceiling() == Surface::Full
        })
        .and_then(|access| Some((grant, access.cwd.as_deref(), access.folder.as_ref()?)))
        .ok_or_else(|| {
            ToolError(
                "The working folder can only be changed by a turn that runs directly on the Host with full access"
                    .into(),
            )
        })
}

pub(super) async fn set_folder(
    state: &AppState,
    caller: &Caller,
    path: &str,
) -> Result<Value, ToolError> {
    let (grant, turn_cwd, folder) = folder_access(caller)?;
    if path.trim().is_empty() {
        return Err(ToolError("path must not be empty".into()));
    }
    let mut path = path.to_owned();
    crate::routes::expand_home(&mut path);
    let path = match turn_cwd {
        Some(base) => Path::new(base).join(&path),
        None if Path::new(&path).is_absolute() => path.into(),
        None => {
            return Err(ToolError(
                "This conversation has no working folder: give an absolute path".into(),
            ));
        }
    };
    // symlink と `..` を解いた実パスを、次の turn と同じ検査に通す。
    let actual = tokio::fs::canonicalize(&path)
        .await
        .ok()
        .filter(|actual| actual.is_dir())
        .and_then(|actual| actual.into_os_string().into_string().ok())
        .ok_or_else(|| ToolError("path must be an existing folder".into()))?;
    let cwd = crate::routes::host_cwd(&folder.alias, Some(&actual))
        .map_err(|error| ToolError(error.detail))?
        .ok_or_else(|| ToolError("path must be an existing folder".into()))?;
    let expected = folder.expected.lock().unwrap().clone();
    let previous = state
        .folder_moves
        .save(
            &state.sessions,
            &grant.parent_conversation_key,
            expected.as_deref(),
            folder.requested.as_deref(),
            &cwd,
        )
        .await
        .map_err(|error| match error {
            MoveError::ChangedByUser => ToolError(
                "The user chose another folder for this conversation, so it was not changed".into(),
            ),
            MoveError::Storage(error) => storage(error),
        })?;
    *folder.expected.lock().unwrap() = Some(cwd.clone());
    Ok(json!({
        "cwd": cwd,
        "previous_cwd": previous.as_deref().or(turn_cwd),
        "applies_from": "next turn",
    }))
}

#[cfg(test)]
#[path = "conversation_tests.rs"]
mod tests;
