//! `start_command` / `command_status` / `cancel_command` の入口。呼び出し主体 (grant) の確認、
//! 承認の方針と cwd の検査、入出力の形をここで決め、動かす部分は `Commands` に任せる。
use super::{
    ChildTarget, CommandAccess, Place, RunPlace, StartRequest, TAIL_DEFAULT, TAIL_MAX, resolve_cwd,
};
use crate::{
    delegation::{Caller, Grant, ToolError},
    state::AppState,
};
use kotoyose_domain::Surface;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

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
/// Child の会話は、その Child が今つながっていて、コマンドの実行 (`commands/1`) を広告しているときだけ。
pub(crate) fn can_start(state: &AppState, grant: &Grant) -> bool {
    let Ok(access) = access(grant) else {
        return false;
    };
    // 作業フォルダが無い会話では `start` が必ず断る。
    if host_place(access).is_err() || access.cwd.is_none() {
        return false;
    }
    match &access.place {
        Place::Child(name) => {
            state
                .child_hub
                .child_feature(name, kotoyose_protocol::command::FEATURE)
                == crate::child_hub::ChildFeature::Supported
        }
        _ => true,
    }
}

/// `can_start` に加えて、隔離が要る会話では Host に `bwrap` があるかも確かめる。無ければ `start` が必ず断るので、
/// CLI 自身の裏実行を止めると長い処理の手段が無くなる。
pub(crate) async fn can_replace_background(state: &AppState, grant: &Grant) -> bool {
    if !can_start(state, grant) {
        return false;
    }
    match access(grant).and_then(host_place) {
        Ok(place) => sandbox_ready(&place).await,
        Err(_) => false,
    }
}

/// 隔離して動かす場所なら、`bwrap` を使えるか。ほかの場所では常に true。
async fn sandbox_ready(place: &RunPlace) -> bool {
    !matches!(place, RunPlace::Isolated(_))
        || tokio::task::spawn_blocking(kotoyose_runtime::isolation::bwrap_available)
            .await
            .unwrap_or(false)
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
///
/// Child には sandbox が無い (Kotoyose は Child の上でコマンドを隔離できない)。上限が `Full` 未満の turn では、
/// 毎回の承認 (利用者の確認) があるときだけ動かす。承認なしの許可 (`Allow`) では、上限を超えうるので断る。
/// その承認は毎回利用者に出し (Bash のセッション許可では通さない)、セッション許可は選べない (`child_relay::plan_command`)。
/// 上限が `Full` の Child は、ほかの場所と同じ規則 (セッション許可を使える)。
///
/// sandbox の無い Host (Windows。`sandbox` が偽) も Child と同じ規則にする (毎回の確認は runtime の
/// `unsandboxed_command_permission`)。`isolated` の場所は隔離できないので断る。
fn run_place(access: &CommandAccess, sandbox: bool) -> Result<RunPlace, ToolError> {
    let ceiling = access.approval.ceiling();
    let unsandboxed = |machine: &str| {
        if ceiling == Surface::Full || access.approval.execute_asks() {
            return Ok(());
        }
        Err(ToolError(format!(
            "{machine} cannot sandbox commands, so when this conversation's access is below full they run only after the user approves each individual command (a session-wide approval is not accepted). This conversation's approval policy does not ask for each command (it allows commands without asking, or leaves the decision to the provider's own review mode), so the command was not started"
        )))
    };
    match &access.place {
        Place::Child(name) => {
            unsandboxed("A Child")?;
            Ok(RunPlace::Child(ChildTarget {
                name: name.clone(),
                cwd: None,
            }))
        }
        Place::Local if ceiling == Surface::Full => Ok(RunPlace::Local),
        Place::Local if !sandbox => {
            unsandboxed("This Host")?;
            Ok(RunPlace::Local)
        }
        Place::Isolated if !sandbox => Err(ToolError(
            "This conversation is isolated, but this Host has no sandbox to run commands in".into(),
        )),
        Place::Local | Place::Isolated => Ok(RunPlace::Isolated(ceiling.min(Surface::Write))),
    }
}

/// この Host での `run_place`。
fn host_place(access: &CommandAccess) -> Result<RunPlace, ToolError> {
    run_place(access, kotoyose_runtime::isolation::SUPPORTED)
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
    let mut place = host_place(access)?;
    if let RunPlace::Child(target) = &mut place {
        // Child の上のパスは Host では確かめられない。ここでは明らかな逸脱だけを断り、実パスの検査は Child が行う。
        target.cwd = cwd.clone().filter(|path| !path.trim().is_empty());
        if let Some(path) = &target.cwd {
            lexical_cwd(path)?;
        }
    }
    if !sandbox_ready(&place).await {
        return Err(ToolError(
            "This conversation runs commands in a sandbox (its approval level is below full access), but bwrap is not available on this Host"
                .into(),
        ));
    }
    let root = access.cwd.as_deref().ok_or_else(|| {
        ToolError("This conversation has no working folder, so it cannot run commands".into())
    })?;
    let (root, resolved) = if matches!(place, RunPlace::Child(_)) {
        // Child の作業フォルダ (Child の上の絶対パス)。Child が自分の policy の内側か、cwd がその内側かを確かめる。
        (PathBuf::from(root), child_cwd(root, cwd.as_deref()))
    } else {
        // bind するのは turn の作業フォルダの実パスだけ。サブフォルダは sandbox の中で chdir する。
        let root = Path::new(root)
            .canonicalize()
            .map(kotoyose_runtime::paths::simplified)
            .map_err(|_| ToolError("The working folder is not available".into()))?;
        let resolved = resolve_cwd(&root, cwd.as_deref()).ok_or_else(|| {
            ToolError(
                "cwd must be an existing folder inside the conversation's working folder".into(),
            )
        })?;
        (root, resolved)
    };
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
    let request = StartRequest {
        owner: grant.owner.clone(),
        key: grant.parent_conversation_key.clone(),
        command: command.clone(),
        label,
        root,
        cwd: resolved,
        place,
        timeout,
        secrets: access.secrets.clone(),
    };
    let started = if matches!(request.place, RunPlace::Child(_)) {
        state
            .commands
            .start_on_child(&state.child_hub, request)
            .await
    } else {
        state.commands.start(request)
    }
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

/// Child の cwd の字句の検査 (Host は Child のファイルを見られない)。NUL と `..` の段は断る。
/// `..` を含まない相対パスと絶対パスは通し、実パス (symlink・junction を解いたもの) の検査は Child が行う。
fn lexical_cwd(path: &str) -> Result<(), ToolError> {
    let escapes = path.contains('\0') || path.split(['/', '\\']).any(|part| part == "..");
    if escapes {
        return Err(ToolError(
            "cwd must be an existing folder inside the conversation's working folder".into(),
        ));
    }
    Ok(())
}

/// 台帳に残す cwd の表示 (Child の実パスは起動のあとで分かる)。字句の連結で、実パスの検査の結果ではない。
fn child_cwd(root: &str, cwd: Option<&str>) -> PathBuf {
    let Some(cwd) = cwd.map(str::trim).filter(|path| !path.is_empty()) else {
        return PathBuf::from(root);
    };
    let absolute = cwd.starts_with(['/', '\\']) || cwd.as_bytes().get(1) == Some(&b':');
    if absolute {
        return PathBuf::from(cwd);
    }
    let separator = if root.contains('\\') { '\\' } else { '/' };
    PathBuf::from(format!(
        "{}{separator}{cwd}",
        root.trim_end_matches(['/', '\\'])
    ))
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

#[cfg(test)]
mod tests {
    use super::*;
    use kotoyose_domain::approval::{ApprovalPolicy, PresetId, TurnApproval};

    fn placed(place: Place, preset: PresetId, sandbox: bool) -> Option<RunPlace> {
        let access = CommandAccess {
            cwd: None,
            place,
            approval: TurnApproval::Policy(ApprovalPolicy::preset(preset)),
            gated: true,
            secrets: Vec::new(),
            approvals: None,
            folder: None,
        };
        run_place(&access, sandbox).ok()
    }

    #[test]
    fn a_host_without_a_sandbox_runs_only_what_the_user_approves_each_time() {
        use PresetId::{EditAuto, EditAutoAsk, Full};
        // sandbox があれば、上限が Full 未満のコマンドは中で動く。
        let write = Some(RunPlace::Isolated(Surface::Write));
        assert_eq!(placed(Place::Local, EditAutoAsk, true), write);
        assert_eq!(placed(Place::Isolated, Full, true), write);
        // 無ければ、毎回の確認がある方針と、上限が Full のときだけ。
        assert_eq!(
            placed(Place::Local, EditAutoAsk, false),
            Some(RunPlace::Local)
        );
        assert_eq!(placed(Place::Local, Full, false), Some(RunPlace::Local));
        assert_eq!(placed(Place::Local, EditAuto, false), None);
        // `isolated` の場所は、隔離なしでは決して動かさない。
        assert_eq!(placed(Place::Isolated, EditAutoAsk, false), None);
        assert_eq!(placed(Place::Isolated, Full, false), None);
    }
}
