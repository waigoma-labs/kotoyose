//! Child の記録 (ログ) の末尾を読む道具 (`read_child_log`)。読み取りだけ。
//!
//! 使えるのは管理者の会話の親の turn だけで、読めるのは、利用者が Child の設定で共有を許した Child だけ
//! (許した Child だけが `log-read/1` を広告し、Child 自身も読むたびに設定を確かめる)。
use super::conversation::admin_grant;
use crate::{
    child_hub_folders::ChildFolderError,
    delegation::{Caller, ToolError},
    state::AppState,
};
use kotoyose_protocol::child_log::{FEATURE, Log, MAX_LINES, ReadRequest};
use serde_json::{Value, json};

/// 行数の指定が無いときの行数。
const DEFAULT_LINES: usize = 100;

/// 道具を並べるか。読める Child が無いときは見せない。
pub(super) fn available(state: &AppState, caller: &Caller) -> bool {
    admin_grant(caller).is_ok() && !state.child_hub.names_with_feature(FEATURE).is_empty()
}

pub(super) async fn read(
    state: &AppState,
    caller: &Caller,
    child: Option<&str>,
    log: Log,
    lines: Option<usize>,
) -> Result<Value, ToolError> {
    admin_grant(caller).map_err(|_| {
        ToolError("Child logs can only be read from the owner's own conversation".into())
    })?;
    let Some(child) = child.map(str::trim).filter(|name| !name.is_empty()) else {
        return Ok(json!({"children": state.child_hub.names_with_feature(FEATURE)}));
    };
    let request = ReadRequest {
        log,
        lines: lines.unwrap_or(DEFAULT_LINES).clamp(1, MAX_LINES),
    };
    let result = state
        .child_hub
        .read_log(child, request)
        .await
        .map_err(|error| {
            ToolError(match error {
                ChildFolderError::Offline => format!("Child '{child}' is not connected"),
                ChildFolderError::Unsupported => format!(
                    "Child '{child}' does not share its logs. The user can turn on \"Share logs with the Host\" in the settings of that Child (Child app 2.6.3 or later)"
                ),
                ChildFolderError::Timeout => format!("Child '{child}' did not answer in time"),
                ChildFolderError::Rejected { message, .. } => {
                    tracing::warn!(%child, %message, "the Child refused to read its log");
                    format!("Child '{child}' could not read its log")
                }
            })
        })?;
    // Child が伏せて送るが、Host でもう一度伏せる。
    let lines: Vec<String> = result
        .lines
        .iter()
        .map(|line| kotoyose_runtime::redact::redact(line, &[]))
        .collect();
    Ok(json!({
        "child": child,
        "log": log,
        "lines": lines,
        "truncated": result.truncated,
    }))
}
