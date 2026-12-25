//! この会話のやることメモを読み書きする道具 (`read_memo` と `update_memo`)。対象は常に grant の会話で、
//! 使える条件は `rename_conversation` と同じ。内容は turn の文脈に入れず、agent が道具で読む。
use super::conversation::admin_grant;
use crate::{
    delegation::{Caller, ToolError},
    routes::chat_memo::view,
    state::AppState,
};
use kotoyose_runtime::redact::redact;
use kotoyose_storage::{MemoAdd, MemoChange, MemoUpdate, MemoWriter};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
pub(super) struct UpdateArgs {
    #[serde(default)]
    add: Vec<MemoAdd>,
    #[serde(default)]
    update: Vec<MemoUpdate>,
    #[serde(default)]
    remove: Vec<String>,
}

fn storage(error: kotoyose_storage::StorageError) -> ToolError {
    tracing::warn!(%error, "could not access the memo");
    ToolError("Could not access the memo".into())
}

pub(super) async fn read(state: &AppState, caller: &Caller) -> Result<Value, ToolError> {
    let key = &admin_grant(caller)?.parent_conversation_key;
    let items = state
        .sessions
        .memo_items(key)
        .await
        .map_err(storage)?
        .ok_or_else(|| ToolError("This conversation no longer exists".into()))?;
    Ok(view(&items))
}

pub(super) async fn update(
    state: &AppState,
    caller: &Caller,
    mut args: UpdateArgs,
) -> Result<Value, ToolError> {
    let grant = admin_grant(caller)?;
    // 空白をまとめると複数行の秘密値が一致しなくなるので、保存層の整形より先に伏せる。
    let secrets = grant
        .commands()
        .map_or(&[][..], |access| access.secrets.as_slice());
    let texts = args
        .add
        .iter_mut()
        .map(|add| &mut add.text)
        .chain(args.update.iter_mut().filter_map(|item| item.text.as_mut()));
    for text in texts {
        *text = redact(text, secrets);
    }
    let turn_id = Some(grant.parent_turn_id()).filter(|id| !id.is_empty());
    let items = state
        .sessions
        .change_memo(
            &grant.parent_conversation_key,
            MemoWriter::Agent { turn_id },
            MemoChange {
                add: args.add,
                update: args.update,
                remove: args.remove,
                clear_done: false,
            },
        )
        .await
        .map_err(storage)?
        .map_err(|rejection| ToolError(rejection.to_string()))?;
    Ok(view(&items))
}

#[cfg(test)]
#[path = "memo_tests.rs"]
mod tests;
