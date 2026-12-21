//! Child から中継された承認要求を、turn の承認方式に従って Host が判定する。
use kotoyose_domain::{ApprovalCommand, Surface, TurnEvent};
use kotoyose_domain::{
    ApprovalDecision,
    approval::{Rule, ToolClass, TurnApproval},
};
use kotoyose_runtime::{TurnApprovals, approvals::PendingApproval};

/// 要求に対する Host の次の動作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RelayStep {
    /// ユーザーへ出さず、この判断を Child へ返す。
    Answer(ApprovalDecision),
    /// ユーザーへ出して回答を待つ。分類は旧 alias では None。
    Surface(Option<ToolClass>),
}

/// ツール種別に対する動作を決める。旧 alias は分類へ変換せず、常にユーザーへ出す。
pub(crate) fn plan(
    approval: TurnApproval,
    approvals: Option<&TurnApprovals>,
    tool_kind: &str,
) -> RelayStep {
    let TurnApproval::Policy(policy) = approval else {
        return RelayStep::Surface(None);
    };
    let class = ToolClass::of_kind(tool_kind);
    match policy.rule(class) {
        Rule::Allow => RelayStep::Answer(ApprovalDecision::AllowOnce),
        Rule::Deny => RelayStep::Answer(ApprovalDecision::RejectOnce),
        Rule::Ask if approvals.is_some_and(|a| a.granted(class)) => {
            RelayStep::Answer(ApprovalDecision::AllowOnce)
        }
        Rule::Ask => RelayStep::Surface(Some(class)),
    }
}

/// ユーザーの回答を Child へ返す判断に変える。Child は `allow_for_session` を受け取らない。
/// セッション許可は Host 側の分類単位の許可として記録し、Child には 1 回限りの許可として返す。
pub(crate) fn child_decision(
    class: Option<ToolClass>,
    approvals: Option<&TurnApprovals>,
    decision: ApprovalDecision,
) -> ApprovalDecision {
    match decision {
        ApprovalDecision::AllowForSession => {
            if let (Some(class), Some(approvals)) = (class, approvals) {
                approvals.grant(class);
            }
            ApprovalDecision::AllowOnce
        }
        other => other,
    }
}

/// 質問を承認 registry へ登録する。質問は preset で自動回答せず、常にユーザーへ出す。
pub(crate) fn surface_questions(
    approvals: Option<&TurnApprovals>,
    tool_call_id: &str,
    title: &str,
    questions: Vec<kotoyose_domain::ApprovalQuestion>,
) -> Option<(TurnEvent, PendingApproval)> {
    approvals?
        .request_questions(tool_call_id, title, questions)
        .ok()
}

/// 要求を承認 registry へ登録し、配信するイベントと回答の待機ハンドルを返す。
/// 承認チャネルが無い、または登録できないときは None で、呼び出し側は拒否として扱う。
pub(crate) fn surface(
    approvals: Option<&TurnApprovals>,
    tool_call_id: &str,
    title: &str,
    tool_kind: &str,
) -> Option<(TurnEvent, PendingApproval)> {
    approvals?.request(tool_call_id, title, tool_kind).ok()
}

/// `start_command` の承認に対する Host の次の動作。
pub(crate) enum CommandStep {
    /// ユーザーへ出さず、この判断を Child へ返す。
    Answer(ApprovalDecision),
    /// 利用者へ出す事象と待機ハンドル。分類は旧 alias では None。
    Surface(Option<ToolClass>, Box<(TurnEvent, PendingApproval)>),
}

/// `start_command` の承認を Host が判定する。title は Child の文面ではなく、命令と cwd から Host が作る。
/// 承認の方針 (`approval`) は「execute」の分類で `plan` と同じ規則に従う。
pub(crate) fn plan_command(
    approval: TurnApproval,
    approvals: Option<&TurnApprovals>,
    tool_call_id: &str,
    command: &ApprovalCommand,
    child: &str,
) -> CommandStep {
    // 正常な Child は上限を超える命令を送らない。超えたものは許可の対象にしない。
    if command.command.len() > kotoyose_protocol::command::MAX_COMMAND_BYTES
        || command.cwd.as_ref().is_some_and(|cwd| cwd.len() > 4096)
    {
        return CommandStep::Answer(ApprovalDecision::RejectOnce);
    }
    // 上限が Full 未満の Child は sandbox が無く、承認が唯一の歯止め。毎回利用者に尋ね、セッション許可は
    // 使わない (Bash のセッション許可が `start_command` へ広がる道も、その逆も止める)。
    let once = approval.ceiling() < Surface::Full;
    let step = if once {
        plan(approval, None, "execute")
    } else {
        plan(approval, approvals, "execute")
    };
    match step {
        RelayStep::Answer(decision) => CommandStep::Answer(decision),
        RelayStep::Surface(class) => {
            let title = kotoyose_runtime::child_command_approval_title(
                Some(&command.command),
                command.cwd.as_deref(),
                child,
            );
            let surfaced = if once {
                approvals.and_then(|a| a.request_once(tool_call_id, &title, "execute").ok())
            } else {
                surface(approvals, tool_call_id, &title, "execute")
            };
            match surfaced {
                // 1 回限りの要求は、分類の許可 (セッション許可) に結びつけない。
                Some(surfaced) => {
                    CommandStep::Surface(if once { None } else { class }, Box::new(surfaced))
                }
                None => CommandStep::Answer(ApprovalDecision::RejectOnce),
            }
        }
    }
}

/// 許可した `start_command` の札を、Host の `TurnApprovals` に残す。サーバーが起動の前に照合して消費する。
pub(crate) fn record_allowed(
    approvals: Option<&TurnApprovals>,
    tool_call_id: &str,
    command: &ApprovalCommand,
    decision: ApprovalDecision,
) {
    if matches!(
        decision,
        ApprovalDecision::AllowOnce | ApprovalDecision::AllowForSession
    ) && let Some(approvals) = approvals
    {
        approvals.record_command(tool_call_id, &command.command, command.cwd.as_deref());
    }
}
