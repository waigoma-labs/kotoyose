//! `start_command` / `command_status` / `cancel_command` の入口。呼び出し主体 (grant) の確認、
//! 承認の方針と cwd の検査、入出力の形をここで決め、動かす部分は `Commands` に任せる。
use super::{CommandAccess, Place, RunPlace, StartRequest, TAIL_DEFAULT, TAIL_MAX, resolve_cwd};
use crate::{
    delegation::{Caller, Grant, ToolError},
    state::AppState,
};
use kotoyose_domain::Surface;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc, time::Duration};

use crate::delegation::STATUS_WAIT_MAX;

/// `cancel_command` が終わりを待つ上限。
pub(super) const CANCEL_WAIT: Duration = Duration::from_secs(10);

/// 呼び出し主体の grant。API キーには会話が無いので使えない。
fn grant(caller: &Caller) -> Result<&Arc<Grant>, ToolError> {
    match caller {
        Caller::Grant(grant) => Ok(grant),
        Caller::ApiKey { .. } => Err(ToolError(
            "Commands run inside a conversation; an API key has none".into(),
        )),
    }
}

/// この grant の会話で `start_command` を動かせるか (`tools/list` に並べるかの判定)。
pub(crate) fn can_start(grant: &Grant) -> bool {
    access(grant).is_ok_and(|access| !matches!(access.place, Place::Child(_)))
}

/// 動かしてよいか。承認そのものは driver が毎回 (`execute` として) 取る。ここでは、そもそも動かしてはいけない turn を断る。
fn access(grant: &Grant) -> Result<&CommandAccess, ToolError> {
    let access = grant
        .commands()
        .ok_or_else(|| ToolError("This conversation cannot run commands".into()))?;
    if !access.gated {
        return Err(ToolError(
            "This agent cannot ask for approval before running a command, so it cannot run commands"
                .into(),
        ));
    }
    if !access.approval.may_execute() {
        return Err(ToolError(
            "The approval policy of this conversation does not allow running commands".into(),
        ));
    }
    Ok(access)
}

/// 動かす場所を決める。親が隔離でなくても、上限が `Full` 未満の turn は sandbox の中で動かす
/// (承認したコマンドが、turn の上限 (`Read` / `Write`) を超えてホストを触らないようにする)。
/// 隔離の書き込みの可否は上限 (`Read` なら読み取り専用、それ以外は `Write`)。
fn run_place(access: &CommandAccess) -> Result<RunPlace, ToolError> {
    let ceiling = access.approval.ceiling();
    match &access.place {
        Place::Child(_) => Err(ToolError(
            "Commands on a Child are not supported yet".into(),
        )),
        Place::Local if ceiling == Surface::Full => Ok(RunPlace::Local),
        Place::Local | Place::Isolated => Ok(RunPlace::Isolated(ceiling.min(Surface::Write))),
    }
}

pub(crate) async fn start(
    state: &Arc<AppState>,
    caller: &Caller,
    command: String,
    cwd: Option<String>,
    label: Option<String>,
    timeout_minutes: Option<u64>,
) -> Result<Value, ToolError> {
    let grant = grant(caller)?;
    let access = access(grant)?;
    let place = run_place(access)?;
    if matches!(place, RunPlace::Isolated(_))
        && !tokio::task::spawn_blocking(kotoyose_runtime::isolation::bwrap_available)
            .await
            .unwrap_or(false)
    {
        return Err(ToolError(
            "This conversation runs commands in a sandbox (its approval level is below full access), but bwrap is not available on this Host"
                .into(),
        ));
    }
    let root = access.cwd.as_deref().ok_or_else(|| {
        ToolError("This conversation has no working folder, so it cannot run commands".into())
    })?;
    // bind するのは turn の作業フォルダの実パスだけ。サブフォルダは sandbox の中で chdir する。
    let root = Path::new(root)
        .canonicalize()
        .map_err(|_| ToolError("The working folder is not available".into()))?;
    let resolved = resolve_cwd(&root, cwd.as_deref()).ok_or_else(|| {
        ToolError("cwd must be an existing folder inside the conversation's working folder".into())
    })?;
    let timeout = timeout_minutes.map(|minutes| Duration::from_secs(minutes.saturating_mul(60)));
    // 利用者の確認を経る方針では、driver が許したコマンドと cwd (渡されたままの文字列) の札を 1 枚消費する
    // (無ければ承認の形跡が無い)。
    let ticket = if access.approval.execute_asks() {
        let tool_call_id = access
            .approvals
            .as_ref()
            .and_then(|approvals| approvals.take_command(&command, cwd.as_deref()))
            .ok_or_else(|| {
                ToolError(
                    "This command was not approved: ask for approval through the tool call itself"
                        .into(),
                )
            })?;
        Some(tool_call_id)
    } else {
        None
    };
    let started = state
        .commands
        .start(StartRequest {
            owner: grant.owner.clone(),
            key: grant.parent_conversation_key.clone(),
            command: command.clone(),
            label,
            root,
            cwd: resolved,
            place,
            timeout,
            secrets: access.secrets.clone(),
        })
        .map_err(|error| {
            // 起動できなかった承認は、使われていないので札を戻す (再試行で承認を取り直さずに済む)。
            if let (Some(id), Some(approvals)) = (&ticket, &access.approvals) {
                approvals.record_command(id, &command, cwd.as_deref());
            }
            ToolError(error.to_string())
        })?;
    let mut value = started.json();
    value["timeout_minutes"] = json!(
        timeout
            .unwrap_or(state.commands.limits().default_timeout)
            .as_secs()
            / 60
    );
    Ok(value)
}

pub(crate) async fn status(
    state: &Arc<AppState>,
    caller: &Caller,
    command_id: Option<String>,
    tail_bytes: Option<usize>,
    wait_seconds: Option<u64>,
) -> Result<Value, ToolError> {
    let grant = grant(caller)?;
    let (owner, key) = (grant.owner.as_str(), grant.parent_conversation_key.as_str());
    let Some(id) = command_id else {
        return Ok(json!({"commands": list(state, owner, key).await}));
    };
    let wait = wait_seconds.map(|seconds| Duration::from_secs(seconds).min(STATUS_WAIT_MAX));
    let waited = std::time::Instant::now();
    let tail = tail(tail_bytes);
    let snapshot = match state.commands.status(owner, key, &id, tail, wait).await {
        Some(snapshot) => snapshot,
        // 台帳に無いもの (Host の再起動より前に終わったもの) は、表から。
        None => restored(state, owner, key, &id, tail)
            .await
            .ok_or_else(|| unknown(&id))?,
    };
    read(state, caller, &snapshot, waited.elapsed()).await;
    Ok(snapshot.json())
}

/// 会話のコマンドの一覧 (始めた順)。台帳に無い行 (再起動より前のもの) は表から足す。
async fn list(state: &Arc<AppState>, owner: &str, key: &str) -> Vec<Value> {
    snapshots(state, owner, key)
        .await
        .iter()
        .map(super::Snapshot::json)
        .collect()
}

/// `list` の中身 (出力の末尾は付けない)。Console の一覧も使う。
pub(super) async fn snapshots(state: &AppState, owner: &str, key: &str) -> Vec<super::Snapshot> {
    let mut snapshots = state.commands.list(owner, key);
    match state.sessions.list_commands(owner, key).await {
        Ok(rows) => {
            let known: std::collections::HashSet<_> = snapshots
                .iter()
                .map(|snapshot| snapshot.id.clone())
                .collect();
            snapshots.extend(
                rows.iter()
                    .filter(|row| !known.contains(&row.id))
                    .map(|row| super::Snapshot::from_row(row, None)),
            );
            snapshots.sort_by(|a, b| (a.started_at, &a.id).cmp(&(b.started_at, &b.id)));
        }
        Err(error) => tracing::warn!(%error, "listing stored commands failed"),
    }
    snapshots
}

/// 表から引いた 1 本 (持ち主の会話のものだけ)。
pub(super) async fn restored(
    state: &Arc<AppState>,
    owner: &str,
    key: &str,
    id: &str,
    tail: usize,
) -> Option<super::Snapshot> {
    match state.sessions.get_command(owner, key, id).await {
        Ok(row) => row.map(|row| super::Snapshot::from_row(&row, Some(tail))),
        Err(error) => {
            tracing::warn!(%error, "reading a stored command failed");
            None
        }
    }
}

/// 終わった結果を返したので、親が読んだ印を付ける。親の turn が完了で終わったときに通知を配送済みにする
/// (委譲の `agent_status` と同じ。応答が親に届かなければ通知は残る)。実行中のものには付けない。
async fn read(
    state: &Arc<AppState>,
    caller: &Caller,
    snapshot: &super::Snapshot,
    waited: Duration,
) {
    if snapshot.status != super::Status::Running {
        state
            .delegation
            .claim_in(caller, &snapshot.id, waited)
            .await;
    }
}

pub(crate) async fn cancel(
    state: &Arc<AppState>,
    caller: &Caller,
    command_id: String,
) -> Result<Value, ToolError> {
    let grant = grant(caller)?;
    let waited = std::time::Instant::now();
    let snapshot = match state
        .commands
        .cancel(
            &grant.owner,
            &grant.parent_conversation_key,
            &command_id,
            TAIL_DEFAULT,
            CANCEL_WAIT,
        )
        .await
    {
        Some(snapshot) => snapshot,
        // 終わって台帳から外れた (または再起動より前の) ものは、状態をそのまま返す。
        None => restored(
            state,
            &grant.owner,
            &grant.parent_conversation_key,
            &command_id,
            TAIL_DEFAULT,
        )
        .await
        .ok_or_else(|| unknown(&command_id))?,
    };
    // 取り消した結果は、読んだものとして通知しない。
    read(state, caller, &snapshot, waited.elapsed()).await;
    Ok(snapshot.json())
}

fn tail(requested: Option<usize>) -> usize {
    requested.unwrap_or(TAIL_DEFAULT).min(TAIL_MAX)
}

fn unknown(id: &str) -> ToolError {
    ToolError(format!(
        "Unknown command_id {id}: it is not from this conversation, or it was removed after it ended (finished commands are kept for 24 hours, less when many are kept)"
    ))
}
