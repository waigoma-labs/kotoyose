pub mod acp;
pub mod acp_discovery;
pub mod claude;
mod claude_rate;
mod claude_steer;
pub mod cli_models;
pub mod codex;
pub mod openai;
pub mod openai_http;
mod transport;

use crate::{
    RuntimeError, TurnApprovals, TurnRequest,
    advisor::{Advice, ToolInput, UserAnswer},
};
use kotoyose_domain::{
    ApprovalDecision, ApprovalMode, Surface, ToolOutput, TurnEvent,
    approval::{Rule, ToolClass, TurnApproval},
};
use kotoyose_protocol::{ContentPart, MessageContent};
use serde_json::Value;
use std::{future::Future, time::Duration};
use tokio::{sync::mpsc, time::Instant};

/// 承認を待つ時間を除いた実行時間が上限に達したら、その秒数を含む実行期限エラーを返す。
pub async fn run_with_turn_deadline<F: Future>(
    work: F,
    timeout: Duration,
    approvals: Option<&TurnApprovals>,
) -> Result<F::Output, RuntimeError> {
    let limit = RuntimeError::ExecutionLimit {
        limit_seconds: timeout.as_secs(),
    };
    let Some(approvals) = approvals else {
        return tokio::time::timeout(timeout, work).await.map_err(|_| limit);
    };

    let start = Instant::now();
    let deadline = async {
        loop {
            let (waiting, active) = approvals.wait_timing();
            let remaining = timeout.saturating_sub(start.elapsed().saturating_sub(waiting));
            if remaining.is_zero() {
                break;
            }
            // 承認待機中は実行時間が増えないため、待機解除時に期限を再計算する。
            if active.is_some() {
                approvals.resumed().await;
            } else {
                tokio::time::sleep(remaining).await;
            }
        }
    };

    tokio::select! {
        biased;
        output = work => Ok(output),
        _ = deadline => Err(limit),
    }
}

/// 道具を確実に絞れない driver (codex・ACP) が、道具を絞った turn をいつもの道具で走らせないための検査。
fn require_tools(req: &TurnRequest) -> Result<(), crate::RuntimeError> {
    if req.only_tools.is_some() {
        return Err(crate::RuntimeError::ProcessFailed(
            "this driver cannot limit the tools of a turn".into(),
        ));
    }
    Ok(())
}

/// 隔離実行で追加する読み取り専用 bind (skill の展開先)。
fn mounts(req: &TurnRequest) -> Vec<(&std::path::Path, &std::path::Path)> {
    req.read_only_mounts
        .iter()
        .map(|m| (m.source.as_path(), m.target.as_path()))
        .collect()
}

/// 添付画像 1 枚。data URL は MIME と base64 に分け、http(s) は URL のまま持つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PromptImage {
    Base64 { media_type: String, data: String },
    Url(String),
}

impl PromptImage {
    fn parse(url: &str) -> Self {
        url.strip_prefix("data:")
            .and_then(|rest| rest.split_once(";base64,"))
            .map(|(media_type, data)| Self::Base64 {
                media_type: media_type.to_owned(),
                data: data.to_owned(),
            })
            .unwrap_or_else(|| Self::Url(url.to_owned()))
    }

    /// data URL か http(s) URL として 1 本の文字列に戻す。
    pub(crate) fn as_url(&self) -> String {
        match self {
            Self::Base64 { media_type, data } => format!("data:{media_type};base64,{data}"),
            Self::Url(url) => url.clone(),
        }
    }
}

/// CLI へ渡す入力。`"role: text"` に平らにしたテキストと、出現順の画像。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PromptInput {
    pub text: String,
    pub images: Vec<PromptImage>,
}

/// 全メッセージの画像を、テキストの後ろへ出現順にまとめる。
/// console は最新の user メッセージだけを送る (履歴は CLI 側の再開に任せる) ので、この順序で足りる。
fn prompt_input(req: &TurnRequest) -> PromptInput {
    let mut out = Vec::new();
    let mut images = Vec::new();
    for message in &req.messages {
        let text = match &message.content {
            MessageContent::Text(s) => s.clone(),
            MessageContent::Parts(parts) => {
                let mut texts = Vec::new();
                for part in parts {
                    match part {
                        ContentPart::Text { text } => texts.push(text.as_str()),
                        ContentPart::ImageUrl { image_url } => {
                            images.push(PromptImage::parse(&image_url.url));
                        }
                    }
                }
                texts.join("\n")
            }
        };
        out.push(format!("{}: {}", message.role, text));
    }
    PromptInput {
        text: out.join("\n\n"),
        images,
    }
}

/// 承認を要求する応答の宛先。承認チャネルがなければ判断を保留せず拒否する。
async fn ask(
    req: &TurnRequest,
    tx: &mpsc::Sender<TurnEvent>,
    id: &str,
    title: &str,
    kind: &str,
) -> Result<Option<ApprovalDecision>, RuntimeError> {
    let Some(approvals) = &req.approvals else {
        return Ok(None);
    };
    answered(approvals, tx, id, approvals.request(id, title, kind)?).await
}

/// 登録した要求を利用者へ出し、答えを待つ。
async fn answered(
    approvals: &TurnApprovals,
    tx: &mpsc::Sender<TurnEvent>,
    id: &str,
    (event, pending): (TurnEvent, crate::approvals::PendingApproval),
) -> Result<Option<ApprovalDecision>, RuntimeError> {
    tx.send(event).await.map_err(|_| RuntimeError::Cancelled)?;
    let (answer, timed_out) = pending.wait_outcome().await?;
    // 助言者を通った要求なら、利用者の答えを助言者へ知らせる (記録用)。
    approvals.finish_review(
        id,
        match (answer.decision, timed_out) {
            (_, true) => UserAnswer::TimedOut,
            (ApprovalDecision::AllowOnce, _) => UserAnswer::Allow,
            (ApprovalDecision::AllowForSession, _) => UserAnswer::AllowForSession,
            (ApprovalDecision::RejectOnce, _) => UserAnswer::Deny,
        },
    );
    Ok(Some(answer.decision))
}

/// 質問への結果。
pub(crate) enum QuestionOutcome {
    Answered(kotoyose_domain::QuestionAnswers),
    Declined,
    TimedOut,
    /// 承認チャネルがない、または質問を出せない turn。
    Unavailable,
}

/// 質問をユーザーへ出し、結果を返す。質問は preset の許可・拒否の対象外で、自動では回答しない。
async fn ask_questions(
    req: &TurnRequest,
    tx: &mpsc::Sender<TurnEvent>,
    id: &str,
    title: &str,
    questions: Vec<kotoyose_domain::ApprovalQuestion>,
) -> Result<QuestionOutcome, RuntimeError> {
    let Some(approvals) = req.approvals.as_ref().filter(|a| a.accepts_questions()) else {
        return Ok(QuestionOutcome::Unavailable);
    };
    let (event, pending) = approvals.request_questions(id, title, questions)?;
    tx.send(event).await.map_err(|_| RuntimeError::Cancelled)?;
    let (answer, timed_out) = pending.wait_outcome().await?;
    Ok(match (answer.decision, answer.answers) {
        _ if timed_out => QuestionOutcome::TimedOut,
        (ApprovalDecision::RejectOnce, _) | (_, None) => QuestionOutcome::Declined,
        (_, Some(answers)) => QuestionOutcome::Answered(answers),
    })
}

/// 旧 alias の種別単位の判定。上限ごとに自動で許可する種別を表で持つ。
const LEGACY_AUTO_ALLOWED: [(Surface, &[&str]); 2] = [
    (Surface::Read, &["read", "search"]),
    (Surface::Write, &["read", "search", "edit", "write"]),
];

fn legacy_auto_allows(surface: Surface, kind: &str) -> bool {
    match surface {
        Surface::Full => true,
        surface => LEGACY_AUTO_ALLOWED
            .iter()
            .any(|(row, kinds)| *row == surface && kinds.contains(&kind)),
    }
}

/// server が注入した予約 MCP のツールか。予約名は利用者が設定できない (検証で拒否)。
pub(crate) fn is_reserved_delegation_tool(req: &TurnRequest, server: &str, tool: &str) -> bool {
    use kotoyose_domain::delegation::{CONVERSATION_TOOLS, DELEGATION_TOOLS, RESERVED_MCP};
    // 利用者は予約名の MCP を定義できないので、この名前の MCP があればサーバーが足したもの。
    // 道具名は `DELEGATION_TOOLS` (委譲の 5 つと承認への答えの 2 つ) か `CONVERSATION_TOOLS`
    // (会話の名前、作業フォルダ、やることメモ) に完全一致したときだけ許可する。
    server == RESERVED_MCP
        && req.mcps.contains_key(RESERVED_MCP)
        && (DELEGATION_TOOLS.contains(&tool) || CONVERSATION_TOOLS.contains(&tool))
}

/// server が注入した予約 MCP の、バックグラウンドのコマンドの道具か。そうなら承認の種類を返す。
/// `start_command` は `execute` (Bash と同じ)、`command_status` / `cancel_command` は `read`。
/// 承認を省く判定 (`is_reserved_delegation_tool`) とは別で、ここに入った道具も preset の規則に従う。
pub(crate) fn reserved_background_kind(
    req: &TurnRequest,
    server: &str,
    tool: &str,
) -> Option<&'static str> {
    use kotoyose_domain::delegation::{RESERVED_MCP, background_tool_kind};
    (server == RESERVED_MCP && req.mcps.contains_key(RESERVED_MCP))
        .then(|| background_tool_kind(tool))
        .flatten()
}

/// 承認の表示に出す `start_command` の title の前置き。サーバーは伏せた後に、これに続く命令を
/// `COMMAND_TITLE_MAX_CHARS` 文字へ切る (`cap_tool_event`)。
pub const COMMAND_TITLE_PREFIX: &str = "start_command: ";

/// 承認の表示に出す命令の長さの上限 (文字数)。
pub const COMMAND_TITLE_MAX_CHARS: usize = 200;

/// title に載せる命令の長さの上限 (文字数)。表示の上限より大きく取り、切るのは伏せた後にする
/// (先に切ると切り口をまたいだ秘密値が伏せられない)。
const COMMAND_TITLE_CARRY_CHARS: usize = 32 * 1024;

/// 表示で見た目を偽れる書式文字 (Unicode の Cf と、行・段落の区切り)。双方向の制御 (U+202E など)・ゼロ幅の文字・
/// BOM など。標準ライブラリに分類が無いので、範囲で持つ。
pub(crate) fn is_format_char(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}'
        | '\u{E0001}' | '\u{E0020}'..='\u{E007F}')
}

/// 承認の title の cwd の前置き。`cap_tool_event` が、命令と cwd を別々に切るために見分ける。
pub const COMMAND_TITLE_CWD_OPEN: &str = "  (in ";

/// 承認の title の、Child で動かす印の前置き。`cap_tool_event` が見分ける。
pub const COMMAND_TITLE_PLACE_OPEN: &str = "  [on Child ";

/// 承認の title の、sandbox の無い Host で動かす印。`cap_tool_event` が見分ける。
pub const COMMAND_TITLE_UNSANDBOXED: &str = "  [no sandbox]";

/// title に載せる Child の名前の長さの上限 (文字数)。
const COMMAND_TITLE_PLACE_CHARS: usize = 64;

/// title に載せる cwd の長さの上限 (文字数。伏せた後に表示の上限へ切る)。
const COMMAND_TITLE_CWD_CARRY_CHARS: usize = 4 * 1024;

/// title に載せる文字列。改行は `⏎` で見せる (行が増えて、承認の表示の別の行に見せかけられないように)。
/// ほかの制御文字 (Cc) と書式文字 (Cf) は空白にする。
fn title_text(text: &str, max_chars: usize) -> String {
    let mut shown = String::new();
    let mut chars = text.trim().chars().take(max_chars).peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\r' | '\u{2028}' | '\u{2029}' => shown.push('⏎'),
            c if c.is_control() || is_format_char(c) => shown.push(' '),
            c => shown.push(c),
        }
    }
    shown
}

/// `start_command` の承認の title。命令が分からないときは道具の名前だけ。`cwd` があれば `  (in <cwd>)` を添える
/// (無いときは turn の作業フォルダの意味なので何も付けない)。
pub fn command_approval_title(command: Option<&str>, cwd: Option<&str>) -> String {
    let command = title_text(command.unwrap_or_default(), COMMAND_TITLE_CARRY_CHARS);
    if command.trim().is_empty() {
        return "start_command".to_owned();
    }
    let mut title = format!("{COMMAND_TITLE_PREFIX}{command}");
    if let Some(cwd) = crate::approvals::explicit_cwd(cwd) {
        let cwd = title_text(cwd, COMMAND_TITLE_CWD_CARRY_CHARS);
        title.push_str(&format!("{COMMAND_TITLE_CWD_OPEN}{cwd})"));
    }
    title
}

/// Child で動かす `start_command` の承認の title。`command_approval_title` に、sandbox の無い Child で動くことを添える
/// (Host の上のコマンドは sandbox で動くことがあるが、Child の上は動かない。何が起きるかを、承認の画面で分かるようにする)。
pub fn child_command_approval_title(
    command: Option<&str>,
    cwd: Option<&str>,
    child: &str,
) -> String {
    let mut title = command_approval_title(command, cwd);
    if title.starts_with(COMMAND_TITLE_PREFIX) {
        let child = title_text(child, COMMAND_TITLE_PLACE_CHARS);
        title.push_str(&format!("{COMMAND_TITLE_PLACE_OPEN}{child}, no sandbox]"));
    }
    title
}

/// sandbox の無い Host で、上限が `Full` 未満の turn の `start_command` を許すか決める。Child と同じ規則で、
/// 承認が唯一の歯止めなので毎回利用者に尋ねる (セッション許可も助言者の許可も使わず、答えもセッション許可にしない)。
/// team limit が断る分類は、尋ねずに断る。
async fn unsandboxed_command_permission(
    req: &TurnRequest,
    approvals: &TurnApprovals,
    tx: &mpsc::Sender<TurnEvent>,
    id: &str,
    title: &str,
) -> Result<ToolDecision, RuntimeError> {
    if matches!(req.approval, TurnApproval::Policy(_))
        && approvals.over_team_limit(ToolClass::Execute)
    {
        return Ok(ToolDecision::of(false));
    }
    let title = format!("{title}{COMMAND_TITLE_UNSANDBOXED}");
    let request = approvals.request_once(id, &title, "execute")?;
    Ok(ToolDecision::of(matches!(
        answered(approvals, tx, id, request).await?,
        Some(ApprovalDecision::AllowOnce | ApprovalDecision::AllowForSession)
    )))
}

/// `start_command` の承認。許可したら、サーバーが起動の前に照合する札 (`TurnApprovals`) を残す。
/// 札は命令と cwd の hash を持つので、承認したものと違うコマンド・cwd は動かない。
///
/// 確認に進みうる方針 (`execute_may_ask`。provider の自動モードも含む) でコマンドが見えないとき (`command` が `None`) は、
/// 確認しても何を許すのか利用者に示せないので許可しない。
pub(crate) async fn command_permission(
    req: &TurnRequest,
    tx: &mpsc::Sender<TurnEvent>,
    id: &str,
    command: Option<&str>,
    cwd: Option<&str>,
) -> Result<ToolDecision, RuntimeError> {
    if command.is_none() && req.approval.execute_may_ask() {
        return Ok(ToolDecision::of(false));
    }
    let title = command_approval_title(command, cwd);
    // Child の turn: ask 方針の `start_command` は Child で自動許可せず、命令と cwd を載せて Host へ出す。
    // 判断も札も Host のもの (Child のセッション許可では通さない)。
    if let (Some(command), Some(approvals)) = (command, &req.approvals)
        && approvals.relays_commands()
        && req.approval.execute_asks()
    {
        let carried = kotoyose_domain::ApprovalCommand {
            command: command.to_owned(),
            cwd: crate::approvals::explicit_cwd(cwd).map(str::to_owned),
        };
        let (event, pending) = approvals.request_command(id, &title, carried)?;
        tx.send(event).await.map_err(|_| RuntimeError::Cancelled)?;
        return Ok(ToolDecision::of(matches!(
            pending.wait().await?,
            ApprovalDecision::AllowOnce | ApprovalDecision::AllowForSession
        )));
    }
    // 助言者 (委譲の子の turn だけ) には、Bash と同じ `execute` として、命令と cwd を入力に添えて聞く。
    let mut input = serde_json::json!({"command": command});
    if let Some(cwd) = crate::approvals::explicit_cwd(cwd) {
        input["cwd"] = serde_json::json!(cwd);
    }
    let unsandboxed = req.approvals.as_deref().filter(|approvals| {
        approvals.unsandboxed_commands()
            && req.approval.execute_asks()
            && req.approval.ceiling() < Surface::Full
    });
    let decision = match unsandboxed {
        Some(approvals) => unsandboxed_command_permission(req, approvals, tx, id, &title).await?,
        None => {
            permission_decision(req, tx, id, &title, "execute", ToolInput::new(Some(&input)))
                .await?
        }
    };
    if decision.allowed()
        && let (Some(command), Some(approvals)) = (command, &req.approvals)
    {
        approvals.record_command(id, command, cwd);
    }
    Ok(decision)
}

/// Claude のツール名 `mcp__<server>__<tool>` を分解する。
fn claude_mcp_tool(name: &str) -> Option<(&str, &str)> {
    name.strip_prefix("mcp__")?.split_once("__")
}

/// ACP の title `<tool> (<server> MCP Server)` を分解する。
fn acp_mcp_tool(title: &str) -> Option<(&str, &str)> {
    let (tool, rest) = title.split_once(" (")?;
    let server = rest.strip_suffix(" MCP Server)")?;
    Some((server, tool))
}

/// 道具の許可の判定。断りは、子へ返す message を持てる (助言者・team limit の断りだけ。それ以外は既定の文)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolDecision {
    Allow,
    Deny { message: Option<String> },
}

impl ToolDecision {
    fn of(allowed: bool) -> Self {
        if allowed {
            Self::Allow
        } else {
            Self::Deny { message: None }
        }
    }

    pub(crate) fn allowed(&self) -> bool {
        matches!(self, Self::Allow)
    }

    /// 子へ返す断りの文。理由があれば添える。
    pub(crate) fn deny_message(&self) -> String {
        match self {
            Self::Deny { message: Some(m) } => m.clone(),
            _ => "Permission denied".to_owned(),
        }
    }
}

/// 助言者に聞く。許す・断るなら判定を返し、`Pass` (決めない) なら None (次の段 = 利用者へ)。
/// 助言者の許可は 1 回ごとで、セッション許可にはしない。
async fn consult(
    approvals: &TurnApprovals,
    id: &str,
    title: &str,
    kind: &str,
    policy: kotoyose_domain::approval::ApprovalPolicy,
    input: ToolInput<'_>,
) -> Option<ToolDecision> {
    let outcome = approvals.advise(id, title, kind, policy, input).await?;
    match outcome.decision {
        Advice::Allow(_) => Some(ToolDecision::Allow),
        Advice::Deny(_) => Some(ToolDecision::Deny {
            message: outcome.deny_message(),
        }),
        Advice::Pass => None,
    }
}

/// 道具の許可を判定する。`Rule::Ask` は、セッション許可が無ければ、利用者へ出す前に助言者 (委譲の子の turn だけ) へ聞く。
/// 助言者の許可は 1 回ごとで、セッション許可にはしない。`input` は道具の入力 (助言者へ渡す。利用者への表示は変えない)。
async fn permission_decision(
    req: &TurnRequest,
    tx: &mpsc::Sender<TurnEvent>,
    id: &str,
    title: &str,
    kind: &str,
    input: ToolInput<'_>,
) -> Result<ToolDecision, RuntimeError> {
    match req.approval {
        // 旧 alias は分類へ変換せず、従来の種別単位の判定を保つ。
        TurnApproval::Legacy {
            approval: ApprovalMode::Client,
            ..
        } => Ok(ToolDecision::of(matches!(
            ask(req, tx, id, title, kind).await?,
            Some(ApprovalDecision::AllowOnce | ApprovalDecision::AllowForSession)
        ))),
        TurnApproval::Legacy {
            surface,
            approval: ApprovalMode::Auto,
        } => Ok(ToolDecision::of(legacy_auto_allows(surface, kind))),
        TurnApproval::Policy(policy) => {
            let class = ToolClass::of_kind(kind);
            match policy.rule(class) {
                Rule::Allow => Ok(ToolDecision::Allow),
                Rule::Deny => Ok(ToolDecision::of(false)),
                Rule::Ask => {
                    let advised = req.approvals.as_deref().filter(|a| a.has_advisor());
                    // team limit が `Deny` の分類は、セッション許可があっても断る (許可は上限を超えない)。
                    if let Some(approvals) = advised
                        && approvals.over_team_limit(class)
                        && let Some(decision) =
                            consult(approvals, id, title, kind, policy, input).await
                    {
                        return Ok(decision);
                    }
                    if req.approvals.as_ref().is_some_and(|a| a.granted(class)) {
                        return Ok(ToolDecision::Allow);
                    }
                    if let Some(approvals) = advised
                        && let Some(decision) =
                            consult(approvals, id, title, kind, policy, input).await
                    {
                        return Ok(decision);
                    }
                    Ok(ToolDecision::of(
                        match ask(req, tx, id, title, kind).await? {
                            Some(ApprovalDecision::AllowOnce) => true,
                            Some(ApprovalDecision::AllowForSession) => {
                                if let Some(approvals) = &req.approvals {
                                    approvals.grant(class);
                                }
                                true
                            }
                            Some(ApprovalDecision::RejectOnce) | None => false,
                        },
                    ))
                }
            }
        }
    }
}

/// `permission_decision` の真偽版 (入力なし)。
#[cfg(test)]
async fn permission(
    req: &TurnRequest,
    tx: &mpsc::Sender<TurnEvent>,
    id: &str,
    title: &str,
    kind: &str,
) -> Result<bool, RuntimeError> {
    Ok(
        permission_decision(req, tx, id, title, kind, ToolInput::default())
            .await?
            .allowed(),
    )
}
fn tool_kind(name: &str) -> &'static str {
    match name.to_ascii_lowercase().as_str() {
        "read" | "read_file" | "glob" | "list" | "ls" => "read",
        "grep" | "search" => "search",
        "edit" | "write" | "apply_patch" | "filechange" => "edit",
        "bash" | "shell" | "commandexecution" => "execute",
        _ => "other",
    }
}
fn text(v: &serde_json::Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().into()
}
fn usage(v: &serde_json::Value) -> TurnEvent {
    let cache_read = v["cache_read_input_tokens"]
        .as_u64()
        .or(v["cachedInputTokens"].as_u64())
        .or(v["prompt_tokens_details"]["cached_tokens"].as_u64());
    TurnEvent::Usage {
        prompt_tokens: v["input_tokens"]
            .as_u64()
            .or(v["inputTokens"].as_u64())
            .or(v["prompt_tokens"].as_u64())
            .unwrap_or(0),
        completion_tokens: v["output_tokens"]
            .as_u64()
            .or(v["outputTokens"].as_u64())
            .or(v["completion_tokens"].as_u64())
            .unwrap_or(0),
        cache_read_tokens: cache_read.unwrap_or(0),
        cache_read_unknown: cache_read.is_none(),
        input_includes_cache: false,
        cache_write_tokens: v["cache_creation_input_tokens"].as_u64().unwrap_or(0),
        cost_usd: None,
        context_tokens: None,
        context_window: None,
        generation_ms: None,
        generation_tokens: None,
        rate_source: None,
    }
}

pub const TOOL_STRING_MAX_BYTES: usize = 64 * 1024;
const TOOL_DIFFS_MAX_BYTES: usize = 256 * 1024;
pub const TOOL_INPUT_TRUNCATION_MARKER: &str = "…[truncated]";

/// 入力の構造を保ち、上限を超える文字列値に切り詰めマーカーを付ける。
pub fn cap_tool_input(mut v: Value) -> Value {
    cap_input_strings(&mut v);
    if serde_json::to_vec(&v).expect("tool input JSON").len() > TOOL_DIFFS_MAX_BYTES {
        return serde_json::json!({"truncated": true});
    }
    v
}

fn cap_input_strings(value: &mut Value) {
    match value {
        Value::String(text) => {
            if !text
                .strip_suffix(TOOL_INPUT_TRUNCATION_MARKER)
                .is_some_and(|text| {
                    (TOOL_STRING_MAX_BYTES - 3..=TOOL_STRING_MAX_BYTES).contains(&text.len())
                })
                && cap_tool_string(text)
            {
                text.push_str(TOOL_INPUT_TRUNCATION_MARKER);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(cap_input_strings),
        Value::Object(fields) => fields.values_mut().for_each(cap_input_strings),
        _ => {}
    }
}

/// UTF-8 の文字境界で出力を切り詰め、JSON 化した差分配列の上限を超える末尾を省く。
pub fn cap_tool_output(mut o: ToolOutput) -> ToolOutput {
    if let Some(text) = &mut o.text {
        o.truncated |= cap_tool_string(text);
    }

    let mut remaining = TOOL_DIFFS_MAX_BYTES - "[]".len();
    for (index, diff) in o.diffs.iter_mut().enumerate() {
        o.truncated |= cap_tool_string(&mut diff.path);
        for text in [&mut diff.old_text, &mut diff.new_text, &mut diff.unified]
            .into_iter()
            .flatten()
        {
            o.truncated |= cap_tool_string(text);
        }

        // エスケープ後のサイズと、要素間のカンマを予算に含める。
        let size = serde_json::to_vec(diff).expect("file diff JSON").len() + usize::from(index > 0);
        if size > remaining {
            o.diffs.truncate(index);
            o.truncated = true;
            break;
        }
        remaining -= size;
    }
    o
}

fn cap_tool_string(text: &mut String) -> bool {
    if text.len() <= TOOL_STRING_MAX_BYTES {
        return false;
    }
    text.truncate(text.floor_char_boundary(TOOL_STRING_MAX_BYTES));
    true
}

/// 警告の `message` の長さの上限 (文字数)。Child など外から届く文を、配信と保存の前に収める。
pub const WARNING_MESSAGE_MAX_CHARS: usize = 2000;

/// title の 1 部分を表示の上限へ切る。切ったことが分かるよう、全体の長さを添える。
fn cap_title_part(text: &str) -> String {
    match text.char_indices().nth(COMMAND_TITLE_MAX_CHARS) {
        Some((end, _)) => format!("{}… ({} chars)", &text[..end], text.chars().count()),
        None => text.to_owned(),
    }
}

/// ツール詳細・警告・断った道具の一覧を配信上限に収める。
pub fn cap_tool_event(event: &mut TurnEvent) {
    match event {
        TurnEvent::Warning { message } => {
            if let Some((end, _)) = message.char_indices().nth(WARNING_MESSAGE_MAX_CHARS) {
                message.truncate(end);
            }
        }
        // 断った道具の一覧は、伏せた後でここで切る (先に切ると切り口をまたいだ秘密値が伏せられない)。
        TurnEvent::Error { code, message, .. } if code == "tool_refused" => {
            if let Some((end, _)) = message.char_indices().nth(WARNING_MESSAGE_MAX_CHARS) {
                message.truncate(end);
            }
        }
        // `start_command` の承認の title は、伏せた後に命令と cwd を別々に表示の上限へ切る
        // (長い命令で、後ろの cwd が見えなくならないようにする)。
        TurnEvent::PermissionRequest { title, .. } => {
            if let Some(rest) = title.strip_prefix(COMMAND_TITLE_PREFIX) {
                // 末尾の印 (sandbox が無い・Child で動かす) は、命令・cwd と別に残す (長い命令で消えないようにする)。
                let (rest, unsandboxed) = match rest.strip_suffix(COMMAND_TITLE_UNSANDBOXED) {
                    Some(rest) => (rest, COMMAND_TITLE_UNSANDBOXED),
                    None => (rest, ""),
                };
                let (rest, place) = match rest.rsplit_once(COMMAND_TITLE_PLACE_OPEN) {
                    Some((head, place)) if place.ends_with(']') => (head, Some(place)),
                    _ => (rest, None),
                };
                let (command, cwd) = match rest.rsplit_once(COMMAND_TITLE_CWD_OPEN) {
                    Some((command, cwd)) if cwd.ends_with(')') => {
                        (command, Some(&cwd[..cwd.len() - 1]))
                    }
                    _ => (rest, None),
                };
                let mut capped = format!("{COMMAND_TITLE_PREFIX}{}", cap_title_part(command));
                if let Some(cwd) = cwd {
                    capped.push_str(&format!("{COMMAND_TITLE_CWD_OPEN}{})", cap_title_part(cwd)));
                }
                if let Some(place) = place {
                    capped.push_str(&format!("{COMMAND_TITLE_PLACE_OPEN}{place}"));
                }
                capped.push_str(unsandboxed);
                *title = capped;
            }
        }
        TurnEvent::ToolCall { input, .. } => *input = input.take().map(cap_tool_input),
        TurnEvent::ToolResult { output, .. } => *output = output.take().map(cap_tool_output),
        _ => {}
    }
}

#[cfg(test)]
mod audit_tests {
    use super::*;
    #[test]
    fn outbound_web_tools_are_not_reads() {
        assert_eq!(tool_kind("WebFetch"), "other");
        assert_eq!(tool_kind("WebSearch"), "other");
        assert_eq!(tool_kind("Read"), "read");
        assert_eq!(tool_kind("Grep"), "search");
    }
}

#[cfg(test)]
mod advisor_tests;

#[cfg(test)]
mod artifacts_tests;

#[cfg(test)]
mod background_tasks_tests;

#[cfg(test)]
mod legacy_approval_tests;

#[cfg(test)]
mod no_tools_tests;

#[cfg(test)]
mod oneshot_args_tests;

#[cfg(test)]
mod reserved_tool_tests;

#[cfg(test)]
mod session_dir_tests;
