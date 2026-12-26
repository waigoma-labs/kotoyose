use super::{
    PromptInput, ToolDecision, cap_tool_input, cap_tool_output, mounts, permission_decision,
    prompt_input, text, tool_kind, transport::JsonProcess, usage,
};
use crate::{
    AgentDriver, NotSteerable, RuntimeError, SteerAck, SteerFailure, SteerReceiver, SteerRequest,
    Steerable, TurnRequest, TurnStream, advisor::ToolInput, isolation,
};
use async_trait::async_trait;
use kotoyose_domain::{
    ApprovalMode, AuthConfig, FileDiff, McpServer, Surface, ToolOutput, TurnEvent,
    approval::{Rule, ToolClass, TurnApproval},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
};

/// Codex app-server JSON-RPC 接続。
pub struct CodexDriver {
    pub binary: String,
    pub auth: AuthConfig,
}
impl CodexDriver {
    /// 認証方式と既定の実行コマンドを設定する。秘密の解決は turn 入力を優先する。
    pub fn new(auth: AuthConfig) -> Self {
        Self {
            binary: "codex".into(),
            auth,
        }
    }
}
/// 判断を runtime へ集める範囲。Codex の approvalPolicy を選ぶ行の鍵。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AskScope {
    /// read を含めて確認する。
    IncludesRead,
    /// read 以外の分類に Ask か Deny があり、その要求を runtime が判断する。
    BeyondRead,
    /// すべて Allow で、判断する要求がない。
    Nothing,
    /// provider の自動レビューが先に判断し、そこで解決しない要求だけを runtime が尋ねる。
    ProviderAuto,
}

/// 確認の範囲ごとの Codex approvalPolicy。
const CODEX_APPROVAL_POLICY: [(AskScope, &str); 4] = [
    (AskScope::IncludesRead, "on-request"),
    (AskScope::ProviderAuto, "on-request"),
    (AskScope::BeyondRead, "untrusted"),
    (AskScope::Nothing, "never"),
];

fn ask_scope(approval: &TurnApproval) -> AskScope {
    if approval.provider_auto() {
        return AskScope::ProviderAuto;
    }
    match approval {
        TurnApproval::Legacy {
            approval: ApprovalMode::Client,
            ..
        } => AskScope::IncludesRead,
        TurnApproval::Legacy { .. } => AskScope::Nothing,
        TurnApproval::Policy(policy) if policy.rule(ToolClass::Read) == Rule::Ask => {
            AskScope::IncludesRead
        }
        // Deny も never では Codex が要求を出さず強制できないため、Allow 以外は untrusted にする。
        TurnApproval::Policy(policy)
            if ToolClass::ALL
                .iter()
                .any(|&class| policy.rule(class) != Rule::Allow) =>
        {
            AskScope::BeyondRead
        }
        TurnApproval::Policy(_) => AskScope::Nothing,
    }
}

/// `item/started` で届いた `fileChange` の変更の一覧 (`itemId` ごと)。v2 の `item/fileChange/requestApproval` は
/// 変更の中身を持たないので、先に届いた一覧を助言者へ渡す。
pub(super) type FileChanges = std::collections::HashMap<String, Value>;

/// 変更の一覧を覚えておける `fileChange` の数。超えたものは覚えず、助言者を呼ばず利用者へ回る。
const FILE_CHANGES_MAX: usize = 64;

/// `item/started` の `fileChange` の変更の一覧を覚える。`item/completed` で忘れる。
fn track_file_changes(file_changes: &mut FileChanges, method: &str, item: &Value) {
    if item["type"] != "fileChange" {
        return;
    }
    let id = text(item, "id");
    match method {
        "item/started" if file_changes.len() < FILE_CHANGES_MAX && item["changes"].is_array() => {
            file_changes.insert(id, item["changes"].clone());
        }
        "item/completed" => {
            file_changes.remove(&id);
        }
        _ => {}
    }
}

/// Codex の承認の要求 (`method`) を判定する。承認の要求でないメソッドは None。
/// 道具の入力 (コマンド・cwd・変更) は助言者へ渡す。承認の表示 (title) は変えない。
pub(super) async fn codex_decision(
    req: &TurnRequest,
    tx: &tokio::sync::mpsc::Sender<TurnEvent>,
    method: &str,
    p: &Value,
    file_changes: &FileChanges,
) -> Result<Option<ToolDecision>, RuntimeError> {
    let (id_key, kind) = match method {
        "item/commandExecution/requestApproval" => ("itemId", "execute"),
        "item/fileChange/requestApproval" => ("itemId", "edit"),
        "execCommandApproval" => ("callId", "execute"),
        "applyPatchApproval" => ("callId", "edit"),
        _ => return Ok(None),
    };
    let (input, extra_authority) = codex_tool_input(method, p, file_changes);
    permission_decision(
        req,
        tx,
        &text(p, id_key),
        &text(p, "reason"),
        kind,
        ToolInput::new(input.as_ref()).with_extra_authority(extra_authority),
    )
    .await
    .map(Some)
}

/// 承認の要求のうち道具の入力にあたる欄 (コマンド・cwd・変更の一覧・追加の権限) と、追加の権限を求めるか。
///
/// 追加の権限は、`networkApprovalContext` (ネットワーク)・`additionalPermissions`・`approvalId` (sandbox の
/// 再試行などの別の確認)・`grantRoot` (書き込み先の追加)・`kind` が `command` でないもの (端末への入力・人の確認)。
/// v2 の `fileChange` は変更の中身を持たないので、`item/started` の一覧が無ければ入力なし (None) にする。
fn codex_tool_input(method: &str, p: &Value, file_changes: &FileChanges) -> (Option<Value>, bool) {
    const FIELDS: [&str; 11] = [
        "command",
        "cwd",
        "commandActions",
        "fileChanges",
        "grantRoot",
        "kind",
        "approvalId",
        "additionalPermissions",
        "networkApprovalContext",
        "proposedExecpolicyAmendment",
        "proposedNetworkPolicyAmendments",
    ];
    let mut input: serde_json::Map<String, Value> = FIELDS
        .into_iter()
        .filter(|key| !p[*key].is_null())
        .map(|key| (key.to_owned(), p[key].clone()))
        .collect();
    let extra_authority = [
        "networkApprovalContext",
        "additionalPermissions",
        "approvalId",
        "grantRoot",
    ]
    .iter()
    .any(|key| !p[*key].is_null())
        || p["kind"].as_str().is_some_and(|kind| kind != "command");
    if method == "item/fileChange/requestApproval" {
        match file_changes.get(&text(p, "itemId")) {
            Some(changes) => {
                input.insert("changes".to_owned(), changes.clone());
            }
            None => return (None, extra_authority),
        }
    }
    (
        (!input.is_empty()).then_some(Value::Object(input)),
        extra_authority,
    )
}

/// Codex app-server に渡す approvalPolicy。
pub fn codex_approval_policy(approval: &TurnApproval) -> &'static str {
    let scope = ask_scope(approval);
    CODEX_APPROVAL_POLICY
        .iter()
        .find(|(row, _)| *row == scope)
        .map(|(_, policy)| *policy)
        .expect("every ask scope has a policy row")
}

/// Codex の `mcp_servers` 設定。予約 MCP は承認モードを approve にし、確認を出させない。
///
/// そのままだと予約 MCP のコマンドの道具 (`BACKGROUND_TOOLS`) も承認なしで通るので、Codex には出さない
/// (`disabled_tools`)。Codex は MCP の道具の承認を `mcpServer/elicitation/request` で尋ねるが、この driver は
/// まだ答えを実装しておらず、`start_command` の承認を取れない。サーバー側も Codex の turn の grant にはコマンドを
/// 許さない (`CommandAccess.gated`。二重の防御)。
pub(super) fn codex_mcp_servers(
    req: &TurnRequest,
) -> Result<serde_json::Map<String, Value>, RuntimeError> {
    let mut mcps = serde_json::Map::new();
    for (name, server) in &req.mcps {
        let mut value = match server {
            McpServer::Stdio { command, args, env } => {
                json!({"command":command,"args":args,"env":env})
            }
            McpServer::Http { url, headers } => json!({"url":url,"http_headers":headers}),
            McpServer::Sse { .. } => {
                return Err(RuntimeError::ProtocolError(
                    "Codex does not support legacy SSE MCP transport".into(),
                ));
            }
        };
        if name == kotoyose_domain::delegation::RESERVED_MCP {
            // 予約 MCP に道具を足すと、codex では承認なしで通る。足すときは `disabled_tools` を見直すこと。
            value["default_tools_approval_mode"] = json!("approve");
            value["disabled_tools"] = json!(kotoyose_domain::delegation::BACKGROUND_TOOLS);
        }
        mcps.insert(name.clone(), value);
    }
    Ok(mcps)
}

/// `turn/start` の input。テキストの後ろに画像 (`ImageUserInput`) を出現順で並べる。
fn codex_input(input: &PromptInput) -> Value {
    let mut items = vec![json!({"type":"text","text":input.text})];
    items.extend(
        input
            .images
            .iter()
            .map(|image| json!({"type":"image","url":image.as_url()})),
    );
    Value::Array(items)
}

/// スレッドに重ねる設定。端末の `~/.codex` に入っている hook (plugin 由来を含む) は Kotoyose の turn では
/// 動かさない。起動引数の `--disable hooks` は hook を知らない古い Codex が起動エラーになるが、ここの
/// 知らない項目は読み飛ばされる。MCP・plugin・skill まで切るには接続に専用の home (`CODEX_HOME`) を設定する。
fn thread_config(mcps: serde_json::Map<String, Value>) -> Value {
    let mut config = json!({"features":{"hooks":false}});
    if !mcps.is_empty() {
        config["mcp_servers"] = Value::Object(mcps);
    }
    config
}

#[async_trait]
impl AgentDriver for CodexDriver {
    async fn run_turn(&self, req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        super::require_tools(&req)?;
        let input = prompt_input(&req);
        let mcps = codex_mcp_servers(&req)?;
        let auth_dir = match &self.auth {
            AuthConfig::Subscription { home, config_dir } => {
                home.as_deref().or(config_dir.as_deref())
            }
            _ => None,
        };
        let mut cmd = if req.isolated {
            isolation::isolated_command_in(
                &self.binary,
                &["app-server".into()],
                req.cwd.as_deref(),
                None,
                req.approval.ceiling(),
                auth_dir,
                &mounts(&req),
                None,
                &req.file_dirs,
            )?
        } else {
            isolation::command(&self.binary, &["app-server".into()], req.cwd.as_deref())
        };
        match &self.auth {
            AuthConfig::Subscription { home, config_dir } => {
                if let Some(home) = home.as_ref().or(config_dir.as_ref()) {
                    cmd.env("CODEX_HOME", home);
                }
            }
            AuthConfig::ApiKey { env, base_url, .. } => {
                let key = req
                    .resolved_secret
                    .clone()
                    .or_else(|| env.as_ref().and_then(|e| std::env::var(e).ok()))
                    .ok_or(RuntimeError::AuthenticationFailed)?;
                cmd.env("OPENAI_API_KEY", key);
                if let Some(url) = base_url {
                    cmd.env("OPENAI_BASE_URL", url);
                }
            }
            _ => return Err(RuntimeError::AuthenticationFailed),
        }
        let mut process = JsonProcess::spawn(cmd)?;
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        tokio::spawn(async move {
            let mut thread_id = String::new();
            let mut turn_id = String::new();
            // 途中指示 (steer)。`turn/steer` は応答が来るまで `steers` に ack を持つ。
            let mut steer = req.steer.as_ref().and_then(|inbox| inbox.open());
            let mut steers = InFlight::default();
            let work = async {
                process.request("initialize",json!({"clientInfo":{"name":"kotoyose","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}})).await?;
                process
                    .send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}))
                    .await?;
                // 隔離時は作業ディレクトリの権限とネットワークを bwrap に委ねる。
                // auto は上限が Full でも、sandbox を狭めて逸脱を承認要求に上げさせる (レビュー対象にする)。
                let sandbox = match (req.isolated, req.approval.ceiling()) {
                    (false, Surface::Full) if req.approval.provider_auto() => "workspace-write",
                    (true, _) | (false, Surface::Full) => "danger-full-access",
                    (false, Surface::Read) => "read-only",
                    (false, Surface::Write) => "workspace-write",
                };
                let mut params = json!({"model":req.model,"cwd":req.cwd,"sandbox":sandbox,"approvalPolicy":codex_approval_policy(&req.approval),"developerInstructions":req.system_prompt});
                // 既定は eligible な session で auto_review になるため、auto 以外は明示的に利用者へ回す。
                params["approvalsReviewer"] = json!(if req.approval.provider_auto() {
                    // 承認要求を Codex 自身の自動レビューへ回す。レビューが解決しない要求だけが届く。
                    "auto_review"
                } else {
                    "user"
                });
                params["config"] = thread_config(mcps);
                if req.oneshot.is_some() {
                    // 1 回だけの呼び出しは、CLI の会話の一覧に残さない。
                    params["ephemeral"] = json!(true);
                }
                let method = if let Some(fork) = &req.fork_from {
                    params["threadId"] = json!(fork.session_id);
                    if let Some(at) = &fork.at {
                        params["lastTurnId"] = json!(at);
                    }
                    "thread/fork"
                } else if let Some(id) = &req.resume_session_id {
                    params["threadId"] = json!(id);
                    "thread/resume"
                } else {
                    "thread/start"
                };
                let result = process.request(method, params).await?;
                thread_id = text(&result["thread"], "id");
                if thread_id.is_empty()
                    || req
                        .fork_from
                        .as_ref()
                        .is_some_and(|fork| fork.session_id == thread_id)
                {
                    return Err(RuntimeError::ProtocolError("missing thread id".into()));
                }
                let mut params =
                    json!({"threadId":thread_id,"input":codex_input(&input),"cwd":req.cwd});
                if let Some(effort) = &req.reasoning_effort {
                    params["effort"] = json!(effort);
                }
                let start_id = process.start("turn/start", params).await?;
                let mut streamed_items = HashSet::new();
                let mut file_changes = FileChanges::new();
                // review / compact の turn (`activeTurnNotSteerable`) と分かった。以後 `Yes` に戻さない。
                let mut pinned = false;
                loop {
                    // 読みは cancel safe (`JsonProcess::read` は読みかけの行を残す) なので、steer の到着と競わせてよい。
                    let v = tokio::select! {
                        biased;
                        line = process.read_rpc() => line?,
                        request = recv_steer(&mut steer) => {
                            send_steer(&mut process, &mut steers, &thread_id, &turn_id, request).await?;
                            continue;
                        }
                    };
                    if v.get("method").is_none()
                        && let Some(id) = v["id"].as_u64()
                        && let Some((ack, text)) = steers.remove(&id)
                    {
                        let (is_pinned, delivered) = steer_response(steer.as_ref(), ack, text, &v);
                        pinned |= is_pinned;
                        // 渡った指示は、自分のストリームに `UserSteer` として流す (出力ガードを通り、位置も決まる)。
                        if let Some(text) = delivered {
                            tx.send(TurnEvent::UserSteer { text })
                                .await
                                .map_err(|_| RuntimeError::Cancelled)?;
                        }
                        continue;
                    }
                    if v["id"] == start_id && v.get("method").is_none() {
                        let r = super::transport::response(&v)?;
                        turn_id = text(&r["turn"], "id");
                        // `turn_id` が決まれば、`turn/started` の前でも steer できる (実機で確認済み)。
                        set_steer(steer.as_ref(), steer_state(&turn_id, pinned));
                        continue;
                    }
                    let p = &v["params"];
                    let method = v["method"].as_str().unwrap_or_default();
                    if p["threadId"].as_str().is_some_and(|id| id != thread_id)
                        || (!turn_id.is_empty()
                            && p["turnId"].as_str().is_some_and(|id| id != turn_id))
                    {
                        if let Some(id) = v.get("id") {
                            process.send(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"Wrong turn"}})).await?;
                        }
                        continue;
                    }
                    // `turn/start` の応答の時点では thread がまだ保存されていない。依頼そのものの item の後で知らせる。
                    if method.starts_with("item/")
                        && (method == "item/completed" || p["item"]["type"] != "userMessage")
                    {
                        req.session_restarted.announce(&thread_id);
                    }
                    if v.get("id").is_some() && method == "item/tool/requestUserInput" {
                        let questions = codex_questions(p);
                        let answered = refusing_steers(
                            &mut steer,
                            steer_state(&turn_id, pinned),
                            super::ask_questions(
                                &req,
                                &tx,
                                &text(p, "itemId"),
                                "Question",
                                questions,
                            ),
                        )
                        .await?;
                        let answers: serde_json::Map<String, Value> = match answered {
                            super::QuestionOutcome::Answered(answers) => answers
                                .into_iter()
                                .map(|(id, values)| (id, json!({"answers": values})))
                                .collect(),
                            _ => Default::default(),
                        };
                        process
                            .send(
                                json!({"jsonrpc":"2.0","id":v["id"],"result":{"answers":answers}}),
                            )
                            .await?;
                        continue;
                    }
                    if v.get("id").is_some() && !method.is_empty() {
                        let Some(decision) = refusing_steers(
                            &mut steer,
                            steer_state(&turn_id, pinned),
                            codex_decision(&req, &tx, method, p, &file_changes),
                        )
                        .await?
                        else {
                            process.send(json!({"jsonrpc":"2.0","id":v["id"],"error":{"code":-32601,"message":"Method not found"}})).await?;
                            continue;
                        };
                        // Codex の応答は拒否の理由を持てない。助言者の断りも `decline` / `denied` だけ。
                        let allow = decision.allowed();
                        let result = match method {
                            "item/commandExecution/requestApproval"
                            | "item/fileChange/requestApproval" => {
                                json!({"decision":if allow{"accept"}else{"decline"}})
                            }
                            _ => json!({"decision":if allow{"approved"}else{"denied"}}),
                        };
                        process
                            .send(json!({"jsonrpc":"2.0","id":v["id"],"result":result}))
                            .await?;
                        continue;
                    }
                    track_file_changes(&mut file_changes, method, &p["item"]);
                    let event = match method {
                        "item/agentMessage/delta" => {
                            streamed_items.insert(text(p, "itemId"));
                            Some(TurnEvent::TextDelta {
                                text: text(p, "delta"),
                                block: p["itemId"]
                                    .as_str()
                                    .filter(|id| !id.is_empty())
                                    .map(str::to_owned),
                            })
                        }
                        "item/reasoning/textDelta" | "item/reasoning/summaryTextDelta" => {
                            Some(TurnEvent::ThinkingDelta {
                                text: text(p, "delta"),
                            })
                        }
                        "turn/started" => {
                            turn_id = text(&p["turn"], "id");
                            set_steer(steer.as_ref(), steer_state(&turn_id, pinned));
                            None
                        }
                        "item/completed" if p["item"]["type"] == "agentMessage" => {
                            if streamed_items.contains(&text(&p["item"], "id"))
                                || streamed_items.contains("")
                            {
                                None
                            } else {
                                Some(TurnEvent::TextDelta {
                                    text: text(&p["item"], "text"),
                                    block: p["item"]["id"]
                                        .as_str()
                                        .filter(|id| !id.is_empty())
                                        .map(str::to_owned),
                                })
                            }
                        }
                        "item/started" => tool_call(&p["item"]),
                        "item/completed" => tool_result(&p["item"]),
                        "thread/tokenUsage/updated" => token_usage(&p["tokenUsage"]),
                        "error" => {
                            return Err(RuntimeError::classify_provider(p));
                        }
                        "turn/completed" => {
                            if p["turn"]["status"] == "failed" {
                                return Err(RuntimeError::classify_provider(&p["turn"]));
                            }
                            if p["turn"]["status"] == "interrupted" {
                                return Err(RuntimeError::Cancelled);
                            }
                            if let Some(reference) = p["turn"]["id"]
                                .as_str()
                                .filter(|id| !id.is_empty())
                                .or_else(|| (!turn_id.is_empty()).then_some(turn_id.as_str()))
                            {
                                let _ = req.turn_reference.set(reference.into());
                            }
                            // 応答の来ていない steer は結果が分からない (`Unconfirmed`)。以後は受けない。
                            if let Some(steer) = steer.as_mut() {
                                steer.close(NotSteerable::Ended);
                            }
                            steers.fail();
                            tx.send(TurnEvent::Done {
                                runtime_session_id: Some(thread_id.clone()),
                                finish_reason: "stop".into(),
                            })
                            .await
                            .map_err(|_| RuntimeError::Cancelled)?;
                            return Ok(());
                        }
                        _ => None,
                    };
                    if let Some(e) = event {
                        tx.send(e).await.map_err(|_| RuntimeError::Cancelled)?;
                    }
                }
            };
            let result = tokio::select! {_=tx.closed()=>Err(RuntimeError::Cancelled),r=super::run_with_turn_deadline(work,std::time::Duration::from_secs(req.timeout_seconds),req.approvals.as_deref())=>r.flatten()};
            if let Err(e) = result {
                // 渡っていない steer は、終端のイベントより先に「渡せなかった」で返す (送り手がキューへ戻す)。
                if let Some(steer) = steer.as_mut() {
                    steer.close(NotSteerable::Ended);
                }
                // 応答待ちの steer があるときは、app-server がそれを受けて新しい turn を走らせる前に閉じる。
                let in_flight = !steers.is_empty();
                steers.fail();
                // 書き込みが詰まっても片付けが止まらないよう、`interrupt` の送信には時間の上限を付ける。
                let interrupt = process.start(
                    "turn/interrupt",
                    json!({"threadId":thread_id,"turnId":turn_id}),
                );
                let _ = tokio::time::timeout(std::time::Duration::from_secs(1), interrupt).await;
                if in_flight {
                    process.close().await;
                } else {
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_millis(200),
                        process.guard.0.wait(),
                    )
                    .await;
                }
                let _ = tx.send(e.event()).await;
            }
            process.close().await;
        });
        Ok(Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx)))
    }
}
/// 次の steer。受け口が無い・送り口が全部無くなったときは返らない (`select!` の枝として使う)。
async fn recv_steer(steer: &mut Option<SteerReceiver>) -> SteerRequest {
    if let Some(inbox) = steer.as_mut()
        && let Some(request) = inbox.recv().await
    {
        return request;
    }
    std::future::pending().await
}

/// `turn_id` が決まったら steer を受け、決まっていなければ受けない。review / compact と分かった turn は受けない。
fn steer_state(turn_id: &str, pinned: bool) -> Steerable {
    if pinned {
        Steerable::No(NotSteerable::NotSteerableTurn)
    } else if turn_id.is_empty() {
        Steerable::No(NotSteerable::Starting)
    } else {
        Steerable::Yes
    }
}

fn set_steer(steer: Option<&SteerReceiver>, state: Steerable) {
    if let Some(steer) = steer {
        steer.set(state);
    }
}

/// 同時に応答を待つ `turn/steer` の上限。超えた分は `Busy` でキューへ戻す。
const MAX_STEERS_IN_FLIGHT: usize = 16;

/// `turn/steer` を打つ。`turn_id` が決まっていなければ打たずに「渡せなかった」で返す。
async fn send_steer(
    process: &mut JsonProcess,
    steers: &mut InFlight,
    thread_id: &str,
    turn_id: &str,
    request: SteerRequest,
) -> Result<(), RuntimeError> {
    let SteerRequest { text, ack } = request;
    if turn_id.is_empty() {
        ack.undelivered(SteerFailure::NotSteerable(NotSteerable::Starting));
        return Ok(());
    }
    if text.len() > crate::steer::TEXT_MAX_BYTES {
        ack.undelivered(SteerFailure::TooLarge);
        return Ok(());
    }
    if steers.len() >= MAX_STEERS_IN_FLIGHT {
        ack.undelivered(SteerFailure::Busy);
        return Ok(());
    }
    let input = codex_input(&PromptInput {
        text: text.clone(),
        images: Vec::new(),
    });
    let id = process
        .start(
            "turn/steer",
            json!({"threadId":thread_id,"expectedTurnId":turn_id,"input":input}),
        )
        .await?;
    steers.insert(id, ack, text);
    Ok(())
}

/// 応答を待っている `turn/steer` (id → ack と本文)。応答の前に終わった・捨てられた分は、渡ったか分からない
/// (`Unconfirmed`)。`turn/steer` は打った後なので、app-server が受けて走らせたかもしれない。
#[derive(Default)]
struct InFlight(HashMap<u64, (SteerAck, String)>);

impl InFlight {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn insert(&mut self, id: u64, ack: SteerAck, text: String) {
        self.0.insert(id, (ack, text));
    }

    fn remove(&mut self, id: &u64) -> Option<(SteerAck, String)> {
        self.0.remove(id)
    }

    fn fail(&mut self) {
        for (_, (ack, _)) in self.0.drain() {
            ack.undelivered(SteerFailure::Unconfirmed);
        }
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.fail();
    }
}

/// `turn/steer` の応答。成功は渡った (本文を返す)。エラー (不一致・完了後・review / compact など) はすべて
/// 渡せなかった (送り手がキューへ戻す)。review / compact (`activeTurnNotSteerable`) は以後も steer しないので、
/// 1 つ目の値を true にする。
fn steer_response(
    steer: Option<&SteerReceiver>,
    ack: SteerAck,
    text: String,
    response: &Value,
) -> (bool, Option<String>) {
    if response.get("error").is_none() {
        ack.delivered();
        return (false, Some(text));
    }
    if !response["error"]["data"]["codexErrorInfo"]["activeTurnNotSteerable"].is_null() {
        if let Some(steer) = steer {
            steer.set(Steerable::No(NotSteerable::NotSteerableTurn));
        }
        ack.undelivered(SteerFailure::NotSteerable(NotSteerable::NotSteerableTurn));
        (true, None)
    } else {
        ack.undelivered(SteerFailure::Rejected);
        (false, None)
    }
}

/// 承認・質問の返事を待つ間は steer を打たない (受けた分はキューへ戻す)。返事を待つ `work` が終わったら、
/// `after` の状態に戻す。
async fn refusing_steers<T>(
    steer: &mut Option<SteerReceiver>,
    after: Steerable,
    work: impl Future<Output = T>,
) -> T {
    if let Some(steer) = steer.as_ref() {
        steer.set(Steerable::No(NotSteerable::ApprovalPending));
    }
    tokio::pin!(work);
    let output = loop {
        tokio::select! {
            biased;
            output = &mut work => break output,
            request = recv_steer(steer) => request
                .ack
                .undelivered(SteerFailure::NotSteerable(NotSteerable::ApprovalPending)),
        }
    };
    set_steer(steer.as_ref(), after);
    output
}

/// `item/tool/requestUserInput` の質問を提示用に変換する。
fn codex_questions(params: &Value) -> Vec<kotoyose_domain::ApprovalQuestion> {
    params["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|q| kotoyose_domain::ApprovalQuestion {
            id: text(q, "id"),
            header: text(q, "header"),
            question: text(q, "question"),
            options: q["options"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|o| kotoyose_domain::QuestionOption {
                    label: text(o, "label"),
                    description: text(o, "description"),
                })
                .collect(),
            multi_select: false,
            allow_other: q["isOther"].as_bool().unwrap_or(false),
            is_secret: q["isSecret"].as_bool().unwrap_or(false),
        })
        .collect()
}

fn tool_item_type(item: &Value) -> Option<&str> {
    match item["type"].as_str()? {
        name @ ("commandExecution" | "fileChange" | "mcpToolCall" | "webSearch"
        | "dynamicToolCall") => Some(name),
        _ => None,
    }
}

fn tool_call(item: &Value) -> Option<TurnEvent> {
    let name = tool_item_type(item)?;
    let input = match name {
        "commandExecution" => {
            let fields: serde_json::Map<String, Value> = ["command", "cwd"]
                .into_iter()
                .filter_map(|key| {
                    Some((
                        key.to_owned(),
                        Value::String(item[key].as_str()?.to_owned()),
                    ))
                })
                .collect();
            (!fields.is_empty()).then_some(Value::Object(fields))
        }
        "mcpToolCall" => item.get("arguments").cloned(),
        _ => None,
    };
    Some(TurnEvent::ToolCall {
        id: text(item, "id"),
        kind: tool_kind(name).into(),
        title: item["command"].as_str().unwrap_or(name).into(),
        name: name.into(),
        status: "in_progress".into(),
        input: input.map(cap_tool_input),
    })
}

fn tool_result(item: &Value) -> Option<TurnEvent> {
    let name = tool_item_type(item)?;
    let status = item["status"].as_str();
    let aggregated_output = item["aggregatedOutput"].as_str();
    let output = match name {
        "commandExecution" | "fileChange" => ToolOutput {
            text: aggregated_output.map(str::to_owned),
            exit_code: item["exitCode"].as_i64(),
            diffs: match (name, status) {
                // 適用が確認できた変更だけを表示する。
                ("fileChange", Some("completed")) => file_diffs(item),
                _ => Vec::new(),
            },
            ..Default::default()
        },
        "mcpToolCall" => ToolOutput {
            text: match &item["result"] {
                Value::Null => None,
                Value::String(result) => Some(result.clone()),
                result => Some(result.to_string()),
            },
            ..Default::default()
        },
        _ => ToolOutput::default(),
    };
    let output = (output != ToolOutput::default()).then(|| cap_tool_output(output));
    Some(TurnEvent::ToolResult {
        id: text(item, "id"),
        is_error: status == Some("failed"),
        summary: aggregated_output.unwrap_or_default().into(),
        output,
    })
}

fn file_diffs(item: &Value) -> Vec<FileDiff> {
    item["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|change| {
            Some(FileDiff {
                path: change["path"].as_str()?.to_owned(),
                unified: Some(change["diff"].as_str()?.to_owned()),
                ..Default::default()
            })
        })
        .collect()
}

fn token_usage(token_usage: &Value) -> Option<TurnEvent> {
    let last = &token_usage["last"];
    let totals = token_usage
        .get("total")
        .filter(|total| total.is_object())
        .unwrap_or(last);
    totals["inputTokens"].as_u64()?;
    totals["outputTokens"].as_u64()?;

    let mut event = usage(totals);
    if let TurnEvent::Usage {
        input_includes_cache,
        context_tokens,
        context_window,
        ..
    } = &mut event
    {
        // inputTokens はキャッシュ済みの入力トークンを含む。
        *input_includes_cache = true;
        *context_tokens = last["inputTokens"].as_u64();
        *context_window = token_usage["modelContextWindow"].as_u64();
    }
    Some(event)
}
