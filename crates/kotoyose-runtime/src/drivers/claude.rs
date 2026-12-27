use super::{
    PromptImage, PromptInput, ToolDecision, cap_tool_input, cap_tool_output, claude_mcp_tool,
    claude_rate::GenerationClock,
    claude_steer::{AfterResult, ClaudeSteer, Expiry, add_usage},
    command_permission, is_reserved_delegation_tool, mounts, permission_decision, prompt_input,
    reserved_background_kind, text, tool_kind,
    transport::JsonProcess,
    usage,
};
use crate::{
    AgentDriver, RuntimeError, SteerFailure, TurnRequest, TurnStream, advisor::ToolInput, isolation,
};
use async_trait::async_trait;
use kotoyose_domain::{AuthConfig, FileDiff, ToolOutput, TurnEvent};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

/// `--add-dir` で渡したディレクトリの CLAUDE.md を読ませる Claude Code の環境変数。
const PROJECT_CLAUDE_MD_ENV: &str = "CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD";
/// Bash と Agent の `run_in_background`、時間切れの Bash の自動の裏回しを無くす Claude Code の環境変数。
const DISABLE_BACKGROUND_TASKS_ENV: &str = "CLAUDE_CODE_DISABLE_BACKGROUND_TASKS";
/// `-p` での起動では既定で off の Artifact を使えるようにする Claude Code の環境変数。
/// 公式の説明には載っていない (2.1.358 で確認)。設定の `enableArtifact` では on にならない。
const ARTIFACT_ENV: &str = "CLAUDE_CODE_ARTIFACT";
/// 公開したときに Host のブラウザを開かせず、ページのコメントへ自動で返信させない。
const ARTIFACT_QUIET_ENV: [&str; 2] = [
    "CLAUDE_CODE_ARTIFACT_AUTO_OPEN",
    "CLAUDE_CODE_ARTIFACT_COMMENTS_AUTOREACT",
];
/// Artifact の道具を必ず承認の callback に通す設定。CLI は、利用者の文から始まった公開を
/// 確認なしで通すことがあるため、規則で尋ねさせて Kotoyose の方針で決める。
const ARTIFACT_ASK_SETTINGS: &str =
    r#"{"permissions":{"ask":["Artifact","ArtifactComments","ArtifactData"]}}"#;

/// 本文の `@パス` を、CLI がファイルとして展開しない形にする (`@` の直後に幅のない空白を入れる)。
/// 道具が無くても、CLI は `@パス` のファイルを承認なしで読み、中身をモデルへ送る (2.1.357 で確認)。
/// 英数字に続く `@` (メールアドレスなど) は展開されないので、そのまま残す。
pub(super) fn inert_mentions(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous = ' ';
    for c in text.chars() {
        out.push(c);
        if c == '@' && !previous.is_ascii_alphanumeric() {
            out.push('\u{200b}');
        }
        previous = c;
    }
    out
}

/// `/design` で始まる 1 通だけの入力なら、頭の `user: ` を外した本文を返す。
/// `user: ` が付いたままだと、CLI はスラッシュコマンドとして解釈しない。ほかのコマンドは今までどおり文として渡す。
pub(super) fn design_command(text: &str) -> Option<&str> {
    let command = text.strip_prefix("user: ")?.trim_start();
    let rest = command.strip_prefix("/design")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then_some(command)
}

/// Claude stream-json CLI。テスト時は binary を差し替えられる。
#[derive(Clone)]
pub struct ClaudeDriver {
    pub binary: String,
    pub auth: AuthConfig,
    /// 接続の追加 env。許可リスト外のキーは実行時にも捨てる。
    pub env: BTreeMap<String, String>,
    /// Artifact と `/design` を使えるようにする。サブスク接続だけに効く。
    pub artifacts: bool,
}
impl ClaudeDriver {
    /// 認証方式と既定の実行コマンドを設定する。秘密の解決は turn 入力を優先する。
    pub fn new(auth: AuthConfig) -> Self {
        Self {
            binary: "claude".into(),
            auth,
            env: BTreeMap::new(),
            artifacts: false,
        }
    }
    /// 接続の `artifacts` を渡す。
    pub fn with_artifacts(mut self, artifacts: bool) -> Self {
        self.artifacts = artifacts;
        self
    }
    /// この turn で Artifact を出すか。道具を渡さない turn と、`other` の道具を断る方針では出さない。
    pub(super) fn offers_artifacts(&self, req: &TurnRequest) -> bool {
        self.artifacts
            && matches!(self.auth, AuthConfig::Subscription { .. })
            && req.oneshot.is_none()
            && req.only_tools.is_none()
            && req.approval.may_use_other()
    }
    /// 接続の追加 env を渡す。
    pub fn with_env(mut self, env: BTreeMap<String, String>) -> Self {
        self.env = env;
        self
    }

    /// 起動コマンドを作る。`resume` が false なら再開・分岐の指定を外す (再開失敗のやり直し用)。
    pub(super) fn command(
        &self,
        req: &TurnRequest,
        resume: bool,
        mcp: Option<&tempfile::NamedTempFile>,
    ) -> Result<tokio::process::Command, RuntimeError> {
        let mut args = vec![
            "--output-format".into(),
            "stream-json".into(),
            "--input-format".into(),
            "stream-json".into(),
            "--verbose".into(),
            "--include-partial-messages".into(),
            "--permission-prompt-tool".into(),
            "stdio".into(),
            "--model".into(),
            req.model.clone(),
            // 端末に入っている hook / plugin / 設定由来の MCP を読ませず、Kotoyose が渡すものだけで動かす。
            // 認証 (CLAUDE_CONFIG_DIR / token / API キー) は設定の読み込み元ではないので影響しない。
            "--setting-sources".into(),
            String::new(),
            "--strict-mcp-config".into(),
        ];
        if resume && let Some(fork) = &req.fork_from {
            args.extend(["--resume".into(), fork.session_id.clone()]);
            if let Some(at) = &fork.at {
                args.extend(["--resume-session-at".into(), at.clone()]);
            }
            args.push("--fork-session".into());
        } else if resume && let Some(id) = &req.resume_session_id {
            args.extend(["--resume".into(), id.clone()]);
        }
        if req.approval.provider_auto() && req.only_tools.is_none() {
            args.extend(["--permission-mode".into(), "auto".into()]);
        }
        let artifacts = self.offers_artifacts(req);
        // provider の自動レビューに任せる方針では、公開の判断も provider に任せる。
        if artifacts && !req.approval.provider_auto() {
            args.extend(["--settings".into(), ARTIFACT_ASK_SETTINGS.into()]);
        }
        if let Some(effort) = &req.reasoning_effort {
            args.extend(["--effort".into(), effort.clone()]);
        }
        if let Some(system) = &req.system_prompt {
            args.extend(["--system-prompt".into(), system.clone()]);
        }
        // 1 回呼び出し (`run_oneshot`) は常に道具ゼロで、作業フォルダの CLAUDE.md も読まず、
        // セッションも残さない。
        let oneshot = req.oneshot.is_some();
        // 設定の読み込み元を空にすると作業先の CLAUDE.md も読まれないため、作業フォルダだけを
        // 追加ディレクトリとして渡し、そこの CLAUDE.md を読ませる (下の環境変数とセット)。
        let project_docs = req.cwd.as_ref().filter(|_| !oneshot);
        if let Some(cwd) = project_docs {
            args.extend(["--add-dir".into(), cwd.clone()]);
        }
        // 添付のフォルダは追加ディレクトリにしないと読めない。
        for dir in &req.file_dirs.dirs {
            let dir = dir.to_str().ok_or_else(|| {
                RuntimeError::ProcessFailed("an attached file folder is not valid UTF-8".into())
            })?;
            args.extend(["--add-dir".into(), dir.to_owned()]);
        }
        // 道具を絞った turn は MCP の設定も渡さない (`--strict-mcp-config` と合わせて MCP が 0 になる)。
        let mcp = mcp.filter(|_| req.only_tools.is_none());
        if oneshot || req.only_tools.is_some() {
            // `--tools ""` は道具なし。`claude_tools` の `Some(空)` (= 既定の道具) とは別の指定。
            let only = req.only_tools.as_deref().filter(|_| !oneshot);
            args.extend([
                "--tools".into(),
                only.unwrap_or_default().join(","),
                "--disable-slash-commands".into(),
            ]);
        } else if let Some(tools) = req.claude_tools.as_ref().filter(|tools| !tools.is_empty()) {
            // 組み込みツールの絞り込み (空なら指定しない)
            args.extend(["--tools".into(), tools.join(",")]);
        }
        if oneshot {
            // 1 回呼び出しの会話を CLI のセッションとして残さない (Collect に取り込まれないように)。
            args.push("--no-session-persistence".into());
        }
        let mut disallowed = req.claude_disallowed_tools.clone();
        if oneshot {
            // `inert_mentions` に加えた備え。`only_tools` に足すと作業フォルダの CLAUDE.md まで読まれなくなる。
            disallowed.push("Read(//**)".into());
        }
        if !disallowed.is_empty() {
            args.extend(["--disallowedTools".into(), disallowed.join(",")]);
        }
        if mcp.is_some() {
            args.extend([
                "--mcp-config".into(),
                if req.isolated {
                    "/run/kotoyose/mcp-config.json".into()
                } else {
                    mcp.map_or_else(String::new, |file| file.path().to_string_lossy().into())
                },
            ]);
        }
        let auth_dir = isolation::auth_directory(&self.auth);
        let session_dir = req
            .claude_config_dir
            .as_deref()
            .filter(|_| auth_dir.is_none());
        let projects = session_dir.map(crate::session_store::projects_dir);
        let mut cmd = if req.isolated {
            isolation::isolated_command_in(
                &self.binary,
                &args,
                req.cwd.as_deref(),
                None,
                req.approval.ceiling(),
                auth_dir,
                &mcp.into_iter()
                    .map(|file| {
                        (
                            file.path(),
                            std::path::Path::new("/run/kotoyose/mcp-config.json"),
                        )
                    })
                    .chain(mounts(req))
                    .collect::<Vec<_>>(),
                projects.as_deref(),
                &req.file_dirs,
            )?
        } else {
            isolation::command(&self.binary, &args, req.cwd.as_deref())
        };
        if project_docs.is_some() {
            cmd.env(PROJECT_CLAUDE_MD_ENV, "1");
        }
        if req.disable_background_tasks {
            cmd.env(DISABLE_BACKGROUND_TASKS_ENV, "1");
        }
        if artifacts {
            cmd.env(ARTIFACT_ENV, "1");
            for name in ARTIFACT_QUIET_ENV {
                cmd.env(name, "0");
            }
        }
        match &self.auth {
            AuthConfig::Subscription { config_dir, .. } => {
                if let Some(dir) = config_dir {
                    cmd.env("CLAUDE_CONFIG_DIR", dir);
                } else if let Some(token) = &req.resolved_secret {
                    cmd.env("CLAUDE_CODE_OAUTH_TOKEN", token);
                }
            }
            AuthConfig::ApiKey { env, base_url, .. } => {
                let key = req
                    .resolved_secret
                    .clone()
                    .or_else(|| env.as_ref().and_then(|e| std::env::var(e).ok()))
                    .ok_or(RuntimeError::AuthenticationFailed)?;
                if let Some(url) = base_url {
                    // Claude Code 自身の設定にあるキーへのフォールバックを止めるため、空で渡す。
                    cmd.env("ANTHROPIC_BASE_URL", url)
                        .env("ANTHROPIC_AUTH_TOKEN", key)
                        .env("ANTHROPIC_API_KEY", "");
                } else {
                    cmd.env("ANTHROPIC_API_KEY", key);
                }
                for (name, value) in &self.env {
                    if kotoyose_domain::presets::validate_claude_env(&BTreeMap::from([(
                        name.clone(),
                        value.clone(),
                    )]))
                    .is_ok()
                    {
                        cmd.env(name, value);
                    }
                }
            }
            _ => return Err(RuntimeError::AuthenticationFailed),
        }
        // 認証ディレクトリを持たない接続は、設定を実行ごとに空の tmpfs に置き、会話の transcript
        // (`projects/`) だけを永続させる。モデルが書いた設定や hook を次の実行へ持ち込まない。
        // 隔離しない実行 (テストのみ) では会話ディレクトリをそのまま設定の置き場にする。
        if let Some(dir) = session_dir {
            cmd.env(
                "CLAUDE_CONFIG_DIR",
                if req.isolated {
                    std::path::Path::new(isolation::SESSION_CONFIG_DIR)
                } else {
                    dir
                },
            );
        }
        // 裏で始めた Bash は CLI とは別のプロセスグループで動くので、閉じるときにこの印で探して止める。
        cmd.env(
            isolation::CLI_ID_ENV,
            uuid::Uuid::new_v4().simple().to_string(),
        );
        Ok(cmd)
    }
}

#[async_trait]
impl AgentDriver for ClaudeDriver {
    async fn run_turn(&self, req: TurnRequest) -> Result<TurnStream, RuntimeError> {
        let mut input = prompt_input(&req);
        if req.oneshot.is_some() || req.only_tools.is_some() {
            input.text = inert_mentions(&input.text);
        } else if self.offers_artifacts(&req)
            && let Some(command) = design_command(&input.text)
        {
            input.text = command.to_owned();
        }
        let input = claude_user_content(input)?;
        let mcp = if req.mcps.is_empty() || req.only_tools.is_some() {
            None
        } else {
            let mut file = tempfile::NamedTempFile::new()?;
            serde_json::to_writer(&mut file, &json!({"mcpServers":req.mcps}))?;
            Some(file)
        };
        let mut process = JsonProcess::spawn(self.command(&req, true, mcp.as_ref())?)?;
        let driver = self.clone();
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        tokio::spawn(async move {
            // 隔離した会話の再開だけ、保存済みセッションが無いときに再開なしで 1 回やり直す。
            let can_restart = req.claude_config_dir.is_some()
                && req.fork_from.is_none()
                && req.resume_session_id.is_some()
                && !req.session_restarted.resume_required();
            let mut probe = StartupProbe::default();
            // 途中指示の受け口。None なら steer を受けない (従来どおり)。
            let mut steer = ClaudeSteer::new(req.steer.as_ref().and_then(|inbox| inbox.open()));
            let work = async {
                let mut resume = req.resume_session_id.clone();
                loop {
                    let outcome = converse(
                        &mut process,
                        &req,
                        &tx,
                        &input,
                        resume.as_deref(),
                        &mut probe,
                        &mut steer,
                    )
                    .await;
                    let Err(error) = outcome else {
                        return outcome;
                    };
                    if !(can_restart
                        && resume.is_some()
                        && !probe.output
                        && (probe.resume_missing || process.resume_target_missing().await))
                    {
                        return Err(error);
                    }
                    tracing::warn!("saved Claude session not found; restarting without resume");
                    process.close().await;
                    process = JsonProcess::spawn(driver.command(&req, false, mcp.as_ref())?)?;
                    req.session_restarted.mark_restarted();
                    let _ = tx
                        .send(TurnEvent::Warning {
                            message: crate::FORGOTTEN_HISTORY.into(),
                        })
                        .await;
                    resume = None;
                    probe = StartupProbe::default();
                }
            };
            let result = tokio::select! {_=tx.closed()=>Err(RuntimeError::Cancelled),r=super::run_with_turn_deadline(work,std::time::Duration::from_secs(req.timeout_seconds),req.approvals.as_deref())=>r.flatten()};
            if let Err(e) = result {
                // `started` が来ていない steer があるとき、`interrupt` は積まれた steer を捨てず、CLI は約 0.5 秒後に
                // それを新しい turn として走らせる。そのときは `interrupt` も送らず、先に閉じる。
                let unstarted = steer.has_pending();
                // 渡っていない steer は、プロセスを閉じる前に、終端のイベントより先に「渡せなかった」で返す
                // (送り手がキューへ戻す)。
                steer.finish();
                if unstarted {
                    process.close().await;
                } else {
                    // 書き込みが詰まっても片付けが止まらないよう、`interrupt` の送信には時間の上限を付ける。
                    let interrupt = process.send(json!({"type":"control_request","request_id":"cancel","request":{"subtype":"interrupt"}}));
                    let _ =
                        tokio::time::timeout(std::time::Duration::from_secs(1), interrupt).await;
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_millis(200),
                        process.guard.0.wait(),
                    )
                    .await;
                }
                // 承認の待ちの間に先読みで「渡った」と決めた分は、行を処理する前に終わると、ここでしか流せない。
                for text in steer.take_unsent() {
                    let _ = tx.send(TurnEvent::UserSteer { text }).await;
                }
                let _ = tx.send(e.event()).await;
            }
            steer.finish();
            process.close().await;
        });
        Ok(Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx)))
    }
}

/// user メッセージの content。画像がなければ従来どおりの文字列、あれば text と image のブロック列。
fn claude_user_content(input: PromptInput) -> Result<Value, RuntimeError> {
    if input.images.is_empty() {
        return Ok(Value::String(input.text));
    }
    let mut blocks = vec![json!({"type":"text","text":input.text})];
    for image in input.images {
        blocks.push(match image {
            PromptImage::Base64 { media_type, data } => {
                json!({"type":"image","source":{"type":"base64","media_type":media_type,"data":data}})
            }
            PromptImage::Url(url) => json!({"type":"image","source":{"type":"url","url":url}}),
        });
    }
    Ok(Value::Array(blocks))
}

/// 起動直後の失敗の見分けに使う、1 回の実行で見えたことの記録。
#[derive(Default)]
struct StartupProbe {
    /// モデルの出力 (stream / assistant / user / result) を 1 件でも受け取った。
    output: bool,
    /// `startup_failure_reason: resume_target_not_found` を受け取った。
    resume_missing: bool,
}

impl StartupProbe {
    fn note(&mut self, message: &Value) {
        // 理由は応答の直下、`response`、その中の `response` のいずれかに付き得る。
        let reason = |value: &Value| value["startup_failure_reason"] == "resume_target_not_found";
        if reason(message)
            || reason(&message["response"])
            || reason(&message["response"]["response"])
        {
            self.resume_missing = true;
        } else if matches!(
            message["type"].as_str(),
            Some("stream_event" | "assistant" | "user" | "result")
        ) {
            self.output = true;
        }
    }
}

/// 初期化から turn の完了までを 1 本の接続で進める。
async fn converse(
    process: &mut JsonProcess,
    req: &TurnRequest,
    tx: &tokio::sync::mpsc::Sender<TurnEvent>,
    input: &Value,
    resume: Option<&str>,
    probe: &mut StartupProbe,
    steer: &mut ClaudeSteer,
) -> Result<(), RuntimeError> {
    // やり直しの 2 回目以降は、前のプロセスへ書いた steer が渡らないので渡せなかったことにする。
    steer.restart();
    process.send(json!({"type":"control_request","request_id":"init","request":{"subtype":"initialize","hooks":{}}})).await?;
    loop {
        let v = process.read().await?;
        probe.note(&v);
        if v["type"] == "control_response" && v["response"]["request_id"] == "init" {
            if v["response"]["subtype"] != "success" {
                return Err(RuntimeError::ProtocolError(
                    "Claude initialize rejected".into(),
                ));
            }
            break;
        }
    }
    // 自分の文が走り出したことを `command_lifecycle` で見分けるための ID。
    let prompt_id = uuid::Uuid::new_v4().to_string();
    let mut prompt_started = false;
    process.send(json!({"type":"user","uuid":prompt_id,"message":{"role":"user","content":input},"parent_tool_use_id":null,"session_id":resume.unwrap_or_default()})).await?;
    steer.ready();
    let mut session = resume.map(str::to_owned);
    let mut text_streams = ClaudeTextStreams::default();
    let mut thinking_streamed = false;
    let mut tools = HashMap::new();
    let mut latest_context_tokens = None;
    let mut turn_reference = None;
    // `result` ごとの使用量の合計。`result` が 1 回なら、その値そのまま。
    let mut usage_total = None;
    let mut clock = GenerationClock::default();
    // 2 つ目の turn の本文の前に、1 つ目の本文との区切り (空行) を 1 つ入れる印。1 つ目に本文があったときだけ立ち、
    // 2 つ目が道具で始まるときは入れない (道具が区切りになる)。
    let mut gap_pending = false;
    let mut text_sent = false;
    loop {
        enum Next {
            Line(Value),
            Steer(crate::SteerInput),
            Timer,
        }
        // 読みは cancel safe (`JsonProcess::read` は読みかけの行を残す) なので、steer の到着と競わせてよい。
        let deadline = steer.next_deadline();
        let next = tokio::select! {
            biased;
            line = process.read() => Next::Line(line?),
            input = steer.recv() => Next::Steer(input),
            _ = tokio::time::sleep_until(deadline.unwrap_or_else(tokio::time::Instant::now)), if deadline.is_some() => Next::Timer,
        };
        let v = match next {
            Next::Line(v) => v,
            Next::Steer(input) => {
                steer.handle(process, input).await?;
                continue;
            }
            Next::Timer => match steer.expire() {
                // `started` が来ない。**先にプロセスを閉じて**から、キューへ戻す (閉じる前に返すと、
                // 後から CLI が走らせて二重になる)。
                Expiry::StartGrace => {
                    process.close().await;
                    steer.fail_pending(SteerFailure::NeverStarted);
                    break;
                }
                Expiry::None if steer.nothing_left_to_wait_for() => break,
                Expiry::None => continue,
            },
        };
        probe.note(&v);
        if let Some(id) = v["session_id"].as_str() {
            session = Some(id.into());
            // `system` (init) の時点では、CLI は会話をまだ保存していない。分岐元の ID は再開先にしない。
            if matches!(
                v["type"].as_str(),
                Some("stream_event" | "assistant" | "user")
            ) && req
                .fork_from
                .as_ref()
                .is_none_or(|fork| fork.session_id != id)
            {
                req.session_restarted.announce(id);
            }
        }
        match v["type"].as_str() {
            Some("command_lifecycle") => {
                prompt_started |= v["command_uuid"] == prompt_id.as_str()
                    && matches!(v["state"].as_str(), Some("started" | "completed"));
                // モデルに渡った steer は、ここで自分のストリームに `UserSteer` として流す (出力ガードを通り、
                // 位置も決まる)。
                if let Some(text) = steer.lifecycle(&v) {
                    tx.send(TurnEvent::UserSteer { text })
                        .await
                        .map_err(|_| RuntimeError::Cancelled)?;
                }
                // 書いた steer がすべて取り下がり、走っている turn も無い。待つものが無いので `Done` にする。
                if steer.nothing_left_to_wait_for() {
                    break;
                }
            }
            // 取り下げの応答。
            Some("control_response") => {
                steer.cancel_response(&v);
                if steer.nothing_left_to_wait_for() {
                    break;
                }
            }
            Some("control_request") => {
                let r = &v["request"];
                if r["subtype"] != "can_use_tool" {
                    process.send(json!({"type":"control_response","response":{"subtype":"error","request_id":v["request_id"],"error":"Unsupported control request"}})).await?;
                    continue;
                }
                // 道具を絞った turn は、利用者に聞かずに一覧だけで決める。
                if let Some(only) = &req.only_tools {
                    let result = if only.iter().any(|tool| r["tool_name"] == tool.as_str()) {
                        json!({"behavior":"allow","updatedInput":r["input"]})
                    } else {
                        json!({"behavior":"deny","message":"This tool is not available in this conversation."})
                    };
                    process.send(json!({"type":"control_response","response":{"subtype":"success","request_id":v["request_id"],"response":result}})).await?;
                    continue;
                }
                let waiting = tokio::time::Instant::now();
                if r["tool_name"] == "AskUserQuestion" {
                    let result = steer
                        .during(process, ask_user_question(req, tx, r))
                        .await??;
                    clock.stalled(waiting.elapsed());
                    process.send(json!({"type":"control_response","response":{"subtype":"success","request_id":v["request_id"],"response":result}})).await?;
                    continue;
                }
                let decision = if r["subtype"] == "can_use_tool" {
                    let name = text(r, "tool_name");
                    steer
                        .during(
                            process,
                            claude_decision(req, tx, &text(r, "tool_use_id"), &name, &r["input"]),
                        )
                        .await??
                } else {
                    ToolDecision::Deny { message: None }
                };
                clock.stalled(waiting.elapsed());
                let result = if decision.allowed() {
                    json!({"behavior":"allow","updatedInput":r["input"]})
                } else {
                    json!({"behavior":"deny","message":decision.deny_message()})
                };
                process.send(json!({"type":"control_response","response":{"subtype":"success","request_id":v["request_id"],"response":result}})).await?;
            }
            Some("stream_event") => {
                let e = &v["event"];
                let parent = v["parent_tool_use_id"].as_str();
                if parent.is_none() {
                    clock.observe(e, tokio::time::Instant::now());
                }
                if e["type"] == "message_start" {
                    text_streams.start(parent, e["message"]["id"].as_str());
                } else if e["type"] == "message_stop" {
                    text_streams.stop(parent);
                } else if e["type"] == "content_block_start" {
                    if e["content_block"]["type"] == "tool_use" && parent.is_none() {
                        gap_pending = false;
                    }
                    text_streams.block_start(parent, e["index"].as_u64(), &e["content_block"]);
                } else if e["type"] == "content_block_delta" {
                    let delta = &e["delta"];
                    let event = match delta["type"].as_str() {
                        Some("text_delta") => Some(TurnEvent::TextDelta {
                            text: text(delta, "text"),
                            block: text_streams.delta(parent, e["index"].as_u64()),
                        }),
                        Some("thinking_delta") => {
                            thinking_streamed = true;
                            Some(TurnEvent::ThinkingDelta {
                                text: text(delta, "thinking"),
                            })
                        }
                        _ => None,
                    };
                    if let Some(e) = event {
                        if matches!(e, TurnEvent::TextDelta { .. }) {
                            send_gap(tx, &mut gap_pending).await?;
                            text_sent = true;
                        }
                        tx.send(e).await.map_err(|_| RuntimeError::Cancelled)?;
                    }
                }
            }
            Some("assistant" | "user") => {
                if v["type"] == "assistant"
                    && let Some(error) = assistant_auth_error(&v)
                {
                    return Err(error);
                }
                if v["type"] == "assistant" && v["parent_tool_use_id"].is_null() {
                    turn_reference = v["uuid"].as_str().map(str::to_owned);
                }
                if let Some(tokens) = assistant_context_tokens(&v) {
                    latest_context_tokens = Some(tokens);
                }
                if let Some(blocks) = v["message"]["content"].as_array() {
                    let is_assistant = v["type"] == "assistant";
                    text_sent |= is_assistant && blocks.iter().any(|block| block["type"] == "text");
                    let message = is_assistant.then(|| v["message"]["id"].as_str()).flatten();
                    let parent = v["parent_tool_use_id"].as_str();
                    for (index, block) in blocks.iter().enumerate() {
                        let block_id = if block["type"] == "text" {
                            if !is_assistant {
                                continue;
                            }
                            match text_streams.summary(
                                parent,
                                message,
                                (blocks.len() > 1).then_some(index as u64),
                            ) {
                                TextSummary::Streamed => continue,
                                TextSummary::Fallback(id) => id,
                            }
                        } else {
                            None
                        };
                        match block["type"].as_str() {
                            Some("text") => send_gap(tx, &mut gap_pending).await?,
                            Some("tool_use") if parent.is_none() => gap_pending = false,
                            _ => {}
                        }
                        emit_block(tx, block, block_id, thinking_streamed, &mut tools).await?;
                    }
                }
            }
            Some("error") => return Err(RuntimeError::classify_provider(&v)),
            Some("result") => {
                // 前の turn の裏の作業が残っていると、再開した CLI は先にその通知の turn を走らせる。送った文は
                // まだ待っているので、ここで閉じると渡らないまま「完了」になる。
                let notification = !prompt_started && v["origin"]["kind"] == "task-notification";
                if v["is_error"] == true && !notification {
                    return Err(RuntimeError::classify_provider(&v));
                }
                if v["usage"].is_object() {
                    let mut e = usage(&v["usage"]);
                    if let TurnEvent::Usage {
                        cost_usd,
                        context_tokens,
                        context_window,
                        ..
                    } = &mut e
                    {
                        *cost_usd = v["total_cost_usd"].as_f64();
                        *context_tokens = latest_context_tokens;
                        *context_window = result_context_window(&v, &req.model);
                    }
                    clock.apply(&mut e);
                    let total = add_usage(usage_total.take(), e);
                    let _ = tx.send(total.clone()).await;
                    usage_total = Some(total);
                }
                if notification {
                    gap_pending = text_sent;
                    continue;
                }
                // 書いた steer の `started` がまだ来ていない: CLI は次の turn としてそれを走らせる (最終回答の
                // 生成中に書いたとき)。`Done` にせず、次の `result` まで読み続ける。待ちには上限がある。
                if steer.on_result() == AfterResult::Wait {
                    gap_pending = text_sent;
                    continue;
                }
                break;
            }
            _ => {}
        }
    }
    if let Some(fork) = &req.fork_from
        && session.as_ref().is_none_or(|id| id == &fork.session_id)
    {
        return Err(RuntimeError::ProtocolError(
            "missing forked session id".into(),
        ));
    }
    if let Some(reference) = turn_reference {
        let _ = req.turn_reference.set(reference);
    }
    // `Done` は最後の `result` で 1 回だけ。渡っていない steer は先に「渡せなかった」で返す。
    steer.finish();
    tx.send(TurnEvent::Done {
        runtime_session_id: session,
        finish_reason: "stop".into(),
    })
    .await
    .map_err(|_| RuntimeError::Cancelled)?;
    Ok(())
}
/// 2 つ目の turn の本文の前に、区切りの空行を 1 つ出す (立っているときだけ)。
async fn send_gap(
    tx: &tokio::sync::mpsc::Sender<TurnEvent>,
    gap_pending: &mut bool,
) -> Result<(), RuntimeError> {
    if std::mem::take(gap_pending) {
        tx.send(TurnEvent::TextDelta {
            text: "\n\n".into(),
            block: None,
        })
        .await
        .map_err(|_| RuntimeError::Cancelled)?;
    }
    Ok(())
}
#[derive(Default)]
struct ClaudeTextStreams(HashMap<Option<String>, MessageText>);

#[derive(Default)]
struct MessageText {
    id: Option<String>,
    stopped: bool,
    last_block: Option<u64>,
    blocks: HashMap<u64, TextBlock>,
    streamed_without_index: bool,
}

#[derive(Clone, Copy)]
enum TextBlock {
    Started,
    Streamed,
}

enum TextSummary {
    Streamed,
    Fallback(Option<String>),
}

impl ClaudeTextStreams {
    fn start(&mut self, parent: Option<&str>, message: Option<&str>) {
        self.0.insert(
            parent.map(str::to_owned),
            MessageText {
                id: message.filter(|id| !id.is_empty()).map(str::to_owned),
                ..Default::default()
            },
        );
    }

    fn stop(&mut self, parent: Option<&str>) {
        if let Some(message) = self.0.get_mut(&parent.map(str::to_owned)) {
            // message_stop の後に届く要約も重複するため、次の message_start まで履歴を保持する。
            message.stopped = true;
        }
    }

    fn block_start(&mut self, parent: Option<&str>, index: Option<u64>, block: &Value) {
        let message = self.0.entry(parent.map(str::to_owned)).or_default();
        message.last_block = index;
        if let Some(index) = index
            && block["type"] == "text"
        {
            message.blocks.entry(index).or_insert(TextBlock::Started);
        }
    }

    fn delta(&mut self, parent: Option<&str>, index: Option<u64>) -> Option<String> {
        let message = self.0.entry(parent.map(str::to_owned)).or_default();
        if message.stopped {
            *message = MessageText::default();
        }
        message.last_block = index;
        if let Some(index) = index {
            message.blocks.insert(index, TextBlock::Streamed);
        } else {
            message.streamed_without_index = true;
        }
        text_block_id(message.id.as_deref(), index)
    }

    fn summary(
        &mut self,
        parent: Option<&str>,
        id: Option<&str>,
        aggregate_index: Option<u64>,
    ) -> TextSummary {
        let Some(message) = self
            .0
            .get_mut(&parent.map(str::to_owned))
            .filter(|message| message.id.is_none() || message.id.as_deref() == id)
        else {
            return TextSummary::Fallback(None);
        };
        // 分割 assistant フレームの配列位置は実 index ではない。
        let index = aggregate_index.or(message.last_block);
        match index.and_then(|index| message.blocks.get(&index)) {
            Some(TextBlock::Streamed) => {
                if message.id.is_none() {
                    message.blocks.clear();
                }
                TextSummary::Streamed
            }
            Some(TextBlock::Started) => {
                TextSummary::Fallback(text_block_id(message.id.as_deref(), index))
            }
            None if std::mem::take(&mut message.streamed_without_index) => TextSummary::Streamed,
            None => TextSummary::Fallback(None),
        }
    }
}

fn text_block_id(message: Option<&str>, index: Option<u64>) -> Option<String> {
    Some(format!(
        "{}:{}",
        message.filter(|id| !id.is_empty())?,
        index?
    ))
}

async fn emit_block(
    tx: &tokio::sync::mpsc::Sender<TurnEvent>,
    b: &Value,
    block: Option<String>,
    thinking_streamed: bool,
    tools: &mut HashMap<String, (String, Value)>,
) -> Result<(), RuntimeError> {
    let e = match b["type"].as_str() {
        Some("text") => Some(TurnEvent::TextDelta {
            text: text(b, "text"),
            block,
        }),
        Some("thinking") if !thinking_streamed => Some(TurnEvent::ThinkingDelta {
            text: text(b, "thinking"),
        }),
        Some("tool_use") => tool_call(b, tools),
        Some("tool_result") => Some(tool_result(b, tools)),
        _ => None,
    };
    if let Some(e) = e {
        tx.send(e).await.map_err(|_| RuntimeError::Cancelled)?;
    }
    Ok(())
}

/// CLI の result が `modelUsage` に載せるコンテキスト上限を返す。
/// 選んだモデルの項目を優先し、無ければ項目が 1 つだけのときにその値を使う。
fn result_context_window(result: &Value, model: &str) -> Option<u64> {
    let usage = result["modelUsage"].as_object()?;
    let window = |entry: &Value| entry["contextWindow"].as_u64().filter(|w| *w > 0);
    usage
        .iter()
        .find(|(key, entry)| *key == model || entry["canonicalModel"] == model)
        .and_then(|(_, entry)| window(entry))
        .or_else(|| match usage.values().collect::<Vec<_>>().as_slice() {
            [only] => window(only),
            _ => None,
        })
}

fn assistant_context_tokens(message: &Value) -> Option<u64> {
    if message["type"] != "assistant" || !message["parent_tool_use_id"].is_null() {
        return None;
    }
    let usage_fields = &message["message"]["usage"];
    usage_fields["input_tokens"]
        .as_u64()?
        .checked_add(usage_fields["cache_read_input_tokens"].as_u64()?)?
        .checked_add(usage_fields["cache_creation_input_tokens"].as_u64()?)
}

fn tool_call(block: &Value, tools: &mut HashMap<String, (String, Value)>) -> Option<TurnEvent> {
    let id = block["id"].as_str()?.to_owned();
    let name = block["name"].as_str()?.to_owned();
    let std::collections::hash_map::Entry::Vacant(entry) = tools.entry(id.clone()) else {
        return None;
    };
    entry.insert((name.clone(), block["input"].clone()));
    Some(TurnEvent::ToolCall {
        id,
        kind: tool_kind(&name).into(),
        title: name.clone(),
        name,
        status: "in_progress".into(),
        input: block.get("input").cloned().map(cap_tool_input),
    })
}

fn tool_result(block: &Value, tools: &mut HashMap<String, (String, Value)>) -> TurnEvent {
    let id = text(block, "tool_use_id");
    let content = &block["content"];
    let is_error = block["is_error"] == true;
    let mut output = ToolOutput {
        text: tool_result_text(content),
        ..Default::default()
    };
    if let Some((name, input)) = tools.remove(&id) {
        match name.as_str() {
            "Bash" => output.exit_code = block["exit_code"].as_i64(),
            _ if !is_error => output.diffs = tool_diffs(&name, &input),
            _ => {}
        }
    }
    TurnEvent::ToolResult {
        id,
        is_error,
        summary: content
            .as_str()
            .map_or_else(|| content.to_string(), str::to_owned),
        output: Some(cap_tool_output(output)),
    }
}

fn tool_result_text(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(blocks) => {
            let mut texts = blocks
                .iter()
                .filter(|block| block["type"] == "text")
                .filter_map(|block| block["text"].as_str());
            let mut text = texts.next()?.to_owned();
            for part in texts {
                text.push_str(part);
            }
            Some(text)
        }
        _ => None,
    }
}

fn tool_diffs(name: &str, input: &Value) -> Vec<FileDiff> {
    let Some(path) = input["file_path"].as_str() else {
        return Vec::new();
    };
    match name {
        "Edit" => edit_diff(path, input).into_iter().collect(),
        "MultiEdit" => input["edits"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|edit| edit_diff(path, edit))
            .collect(),
        "Write" => input["content"]
            .as_str()
            .map(|content| FileDiff {
                path: path.into(),
                new_text: Some(content.into()),
                ..Default::default()
            })
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

fn edit_diff(path: &str, input: &Value) -> Option<FileDiff> {
    Some(FileDiff {
        path: path.into(),
        old_text: Some(input["old_string"].as_str()?.into()),
        new_text: Some(input["new_string"].as_str()?.into()),
        ..Default::default()
    })
}

/// 予約 MCP の委譲の道具は preset を見ずに許可する。バックグラウンドのコマンドの道具は、承認の種類を
/// 読み替えて (`start_command` = `execute`、status / cancel = `read`) 共通の判定に任せる。
/// それ以外も共通の判定に任せる。`input` は承認の表示にコマンドを載せるために使う。
pub(super) async fn claude_decision(
    req: &TurnRequest,
    tx: &tokio::sync::mpsc::Sender<TurnEvent>,
    id: &str,
    name: &str,
    input: &Value,
) -> Result<ToolDecision, RuntimeError> {
    if let Some((server, tool)) = claude_mcp_tool(name) {
        if is_reserved_delegation_tool(req, server, tool) {
            return Ok(ToolDecision::Allow);
        }
        if let Some(kind) = reserved_background_kind(req, server, tool) {
            if tool == "start_command" {
                return command_permission(
                    req,
                    tx,
                    id,
                    input["command"].as_str(),
                    input["cwd"].as_str(),
                )
                .await;
            }
            return permission_decision(req, tx, id, name, kind, ToolInput::new(Some(input))).await;
        }
    }
    permission_decision(
        req,
        tx,
        id,
        name,
        tool_kind(name),
        ToolInput::new(Some(input)),
    )
    .await
}

/// `claude_decision` の真偽版。
#[cfg(test)]
pub(super) async fn claude_permission(
    req: &TurnRequest,
    tx: &tokio::sync::mpsc::Sender<TurnEvent>,
    id: &str,
    name: &str,
    input: &Value,
) -> Result<bool, RuntimeError> {
    Ok(claude_decision(req, tx, id, name, input).await?.allowed())
}

/// Claude の `AskUserQuestion` の入力を、提示する質問へ変換する。質問文を id にする (回答の鍵が質問文のため)。
fn claude_questions(input: &Value) -> Vec<kotoyose_domain::ApprovalQuestion> {
    input["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(index, q)| kotoyose_domain::ApprovalQuestion {
            // 質問文は重複しうるため、位置で識別する。回答は送るときに質問文へ戻す。
            id: format!("q{index}"),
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
            multi_select: q["multiSelect"].as_bool().unwrap_or(false),
            // Claude Code は常に自由記述の "Other" を添える。
            allow_other: true,
            is_secret: false,
        })
        .collect()
}

/// `AskUserQuestion` への応答。preset の対象外で、回答は `updatedInput.answers` (質問文 → 選択肢) に載せる。
async fn ask_user_question(
    req: &TurnRequest,
    tx: &tokio::sync::mpsc::Sender<TurnEvent>,
    request: &Value,
) -> Result<Value, RuntimeError> {
    let questions = claude_questions(&request["input"]);
    if !req
        .approvals
        .as_ref()
        .is_some_and(|a| a.accepts_questions())
    {
        return Ok(json!({"behavior":"deny","message":"No user is available to answer questions"}));
    }
    if questions.is_empty() {
        return Ok(json!({"behavior":"deny","message":"No questions were provided"}));
    }
    let id = text(request, "tool_use_id");
    let outcome = super::ask_questions(req, tx, &id, "AskUserQuestion", questions.clone()).await?;
    Ok(match outcome {
        super::QuestionOutcome::Answered(answers) => {
            let mut input = request["input"].clone();
            let joined: serde_json::Map<String, Value> = answers
                .into_iter()
                .filter_map(|(qid, values)| {
                    let question = questions.iter().find(|q| q.id == qid)?;
                    Some((question.question.clone(), Value::String(values.join(", "))))
                })
                .collect();
            input["answers"] = Value::Object(joined);
            json!({"behavior":"allow","updatedInput":input})
        }
        super::QuestionOutcome::TimedOut => {
            json!({"behavior":"deny","message":"The question timed out without an answer"})
        }
        super::QuestionOutcome::Declined => {
            json!({"behavior":"deny","message":"The user declined to answer"})
        }
        super::QuestionOutcome::Unavailable => {
            json!({"behavior":"deny","message":"No user is available to answer questions"})
        }
    })
}

fn assistant_auth_error(value: &serde_json::Value) -> Option<RuntimeError> {
    let marked_error = !value["error"].is_null() || !value["message"]["error"].is_null();
    let auth_text = value["message"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .any(|text| {
            (marked_error
                || text.starts_with("Failed to authenticate.")
                || text.starts_with("API Error:"))
                && crate::quota::login_required(text)
        });
    if !marked_error && !auth_text {
        return None;
    }
    match RuntimeError::classify_provider(value) {
        error @ (RuntimeError::RateLimited { .. }
        | RuntimeError::CreditsExhausted { .. }
        | RuntimeError::AuthenticationFailed) => Some(error),
        _ if auth_text => Some(RuntimeError::AuthenticationFailed),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleaved_subagent_messages_keep_their_own_content_indices() {
        let mut streams = ClaudeTextStreams::default();
        streams.start(None, Some("main"));
        streams.start(Some("tool"), Some("nested"));
        assert_eq!(streams.delta(None, Some(0)).as_deref(), Some("main:0"));
        assert_eq!(
            streams.delta(Some("tool"), Some(0)).as_deref(),
            Some("nested:0")
        );
        assert!(matches!(
            streams.summary(Some("tool"), Some("nested"), None),
            TextSummary::Streamed
        ));
        assert_eq!(streams.delta(None, Some(2)).as_deref(), Some("main:2"));
        assert!(matches!(
            streams.summary(None, Some("main"), None),
            TextSummary::Streamed
        ));
        assert_eq!(streams.delta(None, Some(3)).as_deref(), Some("main:3"));
        streams.stop(None);
        assert!(matches!(
            streams.summary(None, Some("main"), None),
            TextSummary::Streamed
        ));
        assert_eq!(streams.delta(None, Some(0)), None);
    }

    #[test]
    fn paired_results_map_multiedit_write_and_bash() {
        let mut tools = HashMap::new();
        for (id, name, input) in [
            (
                "multi",
                "MultiEdit",
                json!({"file_path":"x","edits":[
                    {"old_string":"a","new_string":"b"},
                    {"old_string":"c","new_string":"d"}
                ]}),
            ),
            (
                "write",
                "Write",
                json!({"file_path":"y","content":"z".repeat(65537)}),
            ),
            ("bash", "Bash", json!({"command":"false"})),
            ("unknown", "Bash", json!({"command":"true"})),
        ] {
            let block = json!({"id":id,"name":name,"input":input});
            let Some(TurnEvent::ToolCall {
                input: Some(forwarded),
                ..
            }) = tool_call(&block, &mut tools)
            else {
                panic!("missing tool input");
            };
            if id == "write" {
                assert!(
                    forwarded["content"]
                        .as_str()
                        .unwrap()
                        .ends_with("…[truncated]")
                );
            }
            assert!(tool_call(&block, &mut tools).is_none());
        }

        let mut result = |id, extra: Value| {
            let mut block = extra;
            block["tool_use_id"] = json!(id);
            let TurnEvent::ToolResult {
                output: Some(output),
                ..
            } = tool_result(&block, &mut tools)
            else {
                panic!("missing tool output");
            };
            output
        };
        let bash = result("bash", json!({"content":"error","exit_code":1}));
        assert_eq!(bash.exit_code, Some(1));
        assert_eq!(bash.text.as_deref(), Some("error"));
        assert_eq!(result("unknown", json!({"content":"ok"})).exit_code, None);

        let write = result("write", json!({}));
        assert!(write.truncated);
        assert_eq!(write.diffs[0].path, "y");
        assert_eq!(write.diffs[0].old_text, None);
        assert_eq!(write.diffs[0].new_text.as_ref().unwrap().len(), 65536);

        let multi = result("multi", json!({}));
        assert_eq!(multi.diffs.len(), 2);
        for (diff, (old, new)) in multi.diffs.iter().zip([("a", "b"), ("c", "d")]) {
            assert_eq!(diff.path, "x");
            assert_eq!(diff.old_text.as_deref(), Some(old));
            assert_eq!(diff.new_text.as_deref(), Some(new));
        }
        assert!(tools.is_empty());
    }

    #[test]
    fn failed_edits_do_not_carry_diffs() {
        for (name, input) in [
            (
                "Edit",
                json!({"file_path":"x","old_string":"a","new_string":"b"}),
            ),
            (
                "MultiEdit",
                json!({"file_path":"x","edits":[{"old_string":"a","new_string":"b"}]}),
            ),
            ("Write", json!({"file_path":"x","content":"b"})),
        ] {
            let mut tools = HashMap::new();
            assert!(
                tool_call(
                    &json!({"id":"failed","name":name,"input":input}),
                    &mut tools
                )
                .is_some()
            );
            let event = tool_result(
                &json!({"tool_use_id":"failed","is_error":true,"content":"failed"}),
                &mut tools,
            );
            let TurnEvent::ToolResult {
                is_error: true,
                output: Some(output),
                ..
            } = event
            else {
                panic!("missing failed tool output");
            };
            assert!(output.diffs.is_empty(), "{name}");
            assert_eq!(output.text.as_deref(), Some("failed"));
            assert!(tools.is_empty());
        }
    }

    #[test]
    fn result_context_window_reads_the_chosen_model() {
        let result = json!({"modelUsage":{
            "claude-haiku-5-5":{"contextWindow":200000},
            "claude-opus-5-5":{"contextWindow":1000000}
        }});
        assert_eq!(
            result_context_window(&result, "claude-opus-5-5"),
            Some(1_000_000)
        );
        let alias = json!({"modelUsage":{"claude-opus-5-5[1m]":{"contextWindow":1000000,"canonicalModel":"opus"}}});
        assert_eq!(result_context_window(&alias, "opus"), Some(1_000_000));
        let single = json!({"modelUsage":{"claude-sonnet-5-5":{"contextWindow":1000000}}});
        assert_eq!(result_context_window(&single, "sonnet"), Some(1_000_000));
        assert_eq!(result_context_window(&result, "sonnet"), None);
        assert_eq!(result_context_window(&json!({}), "sonnet"), None);
        let zero = json!({"modelUsage":{"x":{"contextWindow":0}}});
        assert_eq!(result_context_window(&zero, "x"), None);
    }

    #[test]
    fn subagent_request_usage_stays_absent() {
        assert_eq!(
            assistant_context_tokens(&json!({
                "type":"assistant", "parent_tool_use_id":"agent",
                "message":{"usage":{
                    "input_tokens":10, "cache_read_input_tokens":90, "cache_creation_input_tokens":0
                }}
            })),
            None
        );
    }

    #[test]
    fn incomplete_request_usage_stays_absent() {
        assert!(
            assistant_context_tokens(&json!({
                "type":"assistant", "message":{"usage":{"input_tokens":10}}
            }))
            .is_none()
        );
    }
}

#[cfg(test)]
#[test]
fn claude_assistant_classifies_authentication_error_text() {
    let expired = "Failed to authenticate. API Error: 401 OAuth access token has expired. Re-authenticate to continue.";
    let assistant = |text: &str| {
        json!({
            "type":"assistant",
            "message":{"id":"message-401-a","content":[{"type":"text","text":text}]}
        })
    };
    assert!(matches!(
        assistant_auth_error(&assistant(expired)),
        Some(RuntimeError::AuthenticationFailed)
    ));
    assert!(assistant_auth_error(&assistant("The page mentions HTTP 401.")).is_none());
}
