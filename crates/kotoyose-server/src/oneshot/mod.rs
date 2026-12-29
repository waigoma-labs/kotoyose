//! Host から 1 回だけモデルを呼ぶ部品。タイトルの自動生成と、委譲の承認の判断役が共通で使う。
//!
//! 部品は用途を知らない。用途が `system`・入力・`validate` を渡し、部品が次を引き受ける。
//!
//! - 候補の選択: 不適格・5 分外し中・`data_policy` が許さない接続を飛ばす (飛ばした接続へは何も送らない)。
//! - 認証と key の選び方 (休止中の key を避ける)、入力と出力の伏せ。
//! - 道具ゼロ・deny-all の承認・OS の一時作業フォルダ・セッションを残さない実行 (`run_oneshot`)。
//! - ストリームの読み、出力の長さと時間の打ち切り、道具や承認要求が来たときの打ち切り。
//! - 429・認証エラー・402・404/410 で接続を 5 分外して次の候補へ進むこと、時間あたりの予算、カウンタ。
//!
//! 同時数の permit は呼び出し側が `Limits::try_acquire_slot` で取って渡す。時間あたりの予算は、
//! モデルを呼ぶ直前 (最初の呼び出し・やり直し・次の候補) に 1 件ずつ消費する。
pub(crate) mod limits;
pub(crate) mod text;

#[cfg(test)]
mod tests;

pub(crate) use limits::{Cooldowns, Counters, Limits};

use crate::{
    claude_bridge::keys::{KeyPick, pick_key},
    routes::{admin_provider_auth::execution_secrets, chat_start::expand_host_auth_paths},
    state::AppState,
};
use futures_util::StreamExt;
use kotoyose_domain::{
    ConfigV2, Connection, DataPolicy, Driver, ModelRef, Placement, Surface, TurnEvent,
    approval::{ApprovalPolicy, Rule, ToolRules, TurnApproval},
    oneshot_eligibility, policy_allows,
    resolve::provider_key,
};
use kotoyose_protocol::{ChatMessage, MessageContent};
use kotoyose_runtime::{
    OneShotControl, RuntimeDispatcher, RuntimeError, TurnRequest,
    redact::{contains_secret, redact},
};
use std::time::Duration;
use tokio::sync::OwnedSemaphorePermit;

/// API 接続 (openai driver) の 1 回の呼び出しの時間。
const API_TIMEOUT: Duration = Duration::from_secs(30);
/// CLI 接続 (claude driver) の 1 回の呼び出しの時間。
const CLI_TIMEOUT: Duration = Duration::from_secs(60);

/// 用途の `validate` が返す判定。`T` は用途の結果の型 (タイトルの文字列、承認の判断など)。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Verdict<T> {
    /// 採用する。
    Accept(T),
    /// 指示を足して同じ候補へ 1 回だけやり直す。やり直しもモデル呼び出しとして予算を消費する。
    Retry(String),
    /// 落とす。理由コードだけを持つ。
    Reject(&'static str),
}

/// 呼び出し先の接続とモデル。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub connection: String,
    pub model: String,
    /// 推論の深さ。無ければモデルの既定。
    pub effort: Option<String>,
}

/// 1 回呼び出しの依頼。
pub(crate) struct OneShotRequest<'a> {
    /// 用途の名前 (ログと内部のキーだけに使う)。
    pub purpose: &'static str,
    /// 設定の順に試す候補。
    pub candidates: &'a [Candidate],
    /// 元の会話の `data_policy`。これより学習されうる接続へは何も送らない。
    pub source_policy: DataPolicy,
    pub system: &'a str,
    pub input: &'a str,
    /// 集めた出力がこの文字数を超えたら、ストリームを捨てて `TooLong` にする。
    pub max_output_chars: usize,
    pub limits: &'a Limits,
    pub counters: &'a Counters,
    /// 1 回の呼び出しの時間。None は接続の種類の既定 (API 30 秒 / CLI 60 秒)。
    pub timeout: Option<Duration>,
}

/// 採用された結果と、動かした接続。
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct OneShotOutput<T> {
    pub value: T,
    pub connection: String,
    pub model: String,
}

/// 1 回呼び出しが採用なしで終わった理由。`code` は保存・カウンタ用の理由コードで、本文は含まない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OneShotError {
    /// 使える候補が 1 つも無かった (何も送っていない)。失敗には数えない。
    NoCandidate,
    /// 時間あたりの予算が足りず打ち切った。失敗には数えない。
    Budget,
    /// モデルが道具の呼び出しか承認要求を出した。
    ToolUse,
    /// 出力が `max_output_chars` を超えた。
    TooLong,
    /// 出力に既知の秘密の値 (Secret store・接続の鍵・入力に含まれていた値) が含まれていた。
    /// 同じ入力ではまた出うるので、呼び出し側は 1 回で最終の失敗にしてよい。
    Secret,
    /// 出力が token の形・PEM・Bearer に一致した (既知の値ではない)。英語の題の `sk-learn` のように
    /// 無害な語でも当たるので、通常の失敗として数える。
    SecretShape,
    /// 用途の `validate` が落とした。
    Rejected(&'static str),
    /// 最後に試した候補の失敗 (`timeout` / `http` / `auth` / `empty` / `io`)。
    Failed(&'static str),
}

impl OneShotError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::NoCandidate => "no_candidate",
            Self::Budget => "budget",
            Self::ToolUse => "tool_use",
            Self::TooLong => "too_long",
            Self::Secret => "secret",
            Self::SecretShape => "secret_shape",
            Self::Rejected(code) | Self::Failed(code) => code,
        }
    }

    /// 呼び出し側が失敗として数え、再試行の対象にするか。見送り (候補なし・予算切れ) は数えない。
    pub(crate) fn counts_as_failure(&self) -> bool {
        !matches!(self, Self::NoCandidate | Self::Budget)
    }
}

/// 候補を飛ばした理由 (カウンタの `skipped` のコード)。
enum Skip {
    Missing,
    Ineligible(&'static str),
    Policy,
    Cooling,
    Isolation,
    Key,
    Secret,
}

impl Skip {
    fn code(&self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Ineligible(code) => code,
            Self::Policy => "policy",
            Self::Cooling => "cooling",
            Self::Isolation => "isolation",
            Self::Key => "key",
            Self::Secret => "secret_store",
        }
    }
}

/// 1 回の呼び出しの失敗。
enum CallError {
    /// 接続を 5 分外して次の候補へ。(外した理由, 失敗の理由コード)
    Cool(&'static str, &'static str),
    /// この候補はだめ。次の候補へ。
    Failed(&'static str),
    /// 次の候補を試さずに終わる。
    Fatal(OneShotError),
}

/// 呼び出しに使う候補の用意が済んだもの。
struct Prepared {
    name: String,
    model: String,
    effort: Option<String>,
    connection: Connection,
    resolved_secret: Option<String>,
    /// 出力と入力から伏せる秘密 (選んだ key・Secret store の全値・環境変数の鍵)。
    secrets: Vec<String>,
    isolated: bool,
    timeout: Duration,
}

/// CLI の接続を隔離して動かすか。`on: isolated` と、学習されうる (NoTraining でない) 接続が対象。
/// openai driver は CLI を起動しないので対象外。
pub(crate) fn needs_isolation(connection: &Connection) -> bool {
    connection.driver != Driver::Openai
        && (connection.on == Placement::Isolated
            || connection.data_policy != DataPolicy::NoTraining)
}

/// 全分類を Deny にした承認。道具が呼ばれても何も許さない。
pub(crate) fn deny_all_approval() -> TurnApproval {
    TurnApproval::Policy(ApprovalPolicy {
        ceiling: Surface::Read,
        rules: ToolRules {
            read: Rule::Deny,
            edit: Rule::Deny,
            execute: Rule::Deny,
            other: Rule::Deny,
        },
        provider_auto: false,
    })
}

/// Host から 1 回だけモデルを呼び、`validate` を通った結果を返す。
///
/// `_permit` は呼び出し側が `Limits::try_acquire_slot` で取った同時数の枠で、終わるまで持つ。
///
/// 注意 (3 番の承認の判断役など、新しい用途を足す人へ):
/// - 全体の締め切りは無い。1 回の呼び出しの時間 (API 30 秒 / CLI 60 秒) はあるが、候補の移動と
///   `Retry` を含む全体には上限が無い。用途に締め切りが要るなら、呼び出し側が `tokio::time::timeout`
///   で包むこと。包んで future が捨てられれば、読んでいるストリーム (= 子プロセス) と一時フォルダ、
///   同時数の枠は片付く。
/// - 同時数は `Limits::try_acquire_slot` だけで取る。ここでは取らない。
/// - `system` は伏せない (伏せるのは `input` と出力だけ)。秘密を含みうる文は `system` に入れず、
///   `input` へ入れること。
/// - 一時フォルダと同時数の枠は、ストリームを捨てた時点で返る。子プロセスの停止はその後に driver の
///   task が非同期で行うので、子が終わる前に次の呼び出しが始まりうる (同時数は子の数を厳密には抑えない)。
pub(crate) async fn run_oneshot<T>(
    state: &AppState,
    req: OneShotRequest<'_>,
    _permit: OwnedSemaphorePermit,
    validate: impl Fn(&str) -> Verdict<T>,
) -> Result<OneShotOutput<T>, OneShotError> {
    let result = run_candidates(state, &req, &validate).await;
    match &result {
        Ok(_) => req.counters.success(),
        Err(error) if error.counts_as_failure() => req.counters.failure(error.code()),
        Err(error) => req.counters.skipped(error.code()),
    }
    if let Err(error) = &result {
        tracing::debug!(
            purpose = req.purpose,
            reason = error.code(),
            "one-shot call ended"
        );
    }
    result
}

async fn run_candidates<T>(
    state: &AppState,
    req: &OneShotRequest<'_>,
    validate: &impl Fn(&str) -> Verdict<T>,
) -> Result<OneShotOutput<T>, OneShotError> {
    let config = state.config.read().await.clone();
    let mut last = None;
    for candidate in req.candidates {
        let prepared = match prepare(state, &config, req, candidate).await {
            Ok(prepared) => prepared,
            Err(skip) => {
                req.counters.skipped(skip.code());
                continue;
            }
        };
        match attempt(state, req, &prepared, validate).await {
            Ok(value) => {
                return Ok(OneShotOutput {
                    value,
                    connection: prepared.name,
                    model: prepared.model,
                });
            }
            Err(CallError::Fatal(error)) => return Err(error),
            Err(CallError::Cool(reason, code)) => {
                state.oneshot_cooldowns.cool(&prepared.name);
                req.counters.cooled(reason);
                last = Some(OneShotError::Failed(code));
            }
            Err(CallError::Failed(code)) => last = Some(OneShotError::Failed(code)),
        }
    }
    Err(last.unwrap_or(OneShotError::NoCandidate))
}

/// 接続が存在し、適格で、`source_policy` が許し、5 分外し中でないか。モデルへは何も送らない。
fn screen<'a>(
    state: &AppState,
    config: &'a ConfigV2,
    name: &str,
    source_policy: DataPolicy,
) -> Result<&'a Connection, Skip> {
    let connection = config.connections.get(name).ok_or(Skip::Missing)?;
    oneshot_eligibility(connection).map_err(|reason| Skip::Ineligible(reason.code()))?;
    if !policy_allows(source_policy, connection.data_policy) {
        return Err(Skip::Policy);
    }
    if state.oneshot_cooldowns.is_cooling(name) {
        return Err(Skip::Cooling);
    }
    Ok(connection)
}

/// 呼び出しの前に、使えそうな候補が 1 つでもあるか (存在・適格・policy・5 分外しだけを見る。
/// key の状態と隔離の可否は、実際に呼ぶときに見る)。何も数えない。
pub(crate) fn has_candidate(
    state: &AppState,
    config: &ConfigV2,
    candidates: &[Candidate],
    source_policy: DataPolicy,
) -> bool {
    candidates
        .iter()
        .any(|candidate| screen(state, config, &candidate.connection, source_policy).is_ok())
}

/// 候補を、使えるかの判定と認証の解決まで済ませる。ここまでモデルへは何も送らない。
async fn prepare(
    state: &AppState,
    config: &ConfigV2,
    req: &OneShotRequest<'_>,
    candidate: &Candidate,
) -> Result<Prepared, Skip> {
    let name = &candidate.connection;
    let connection = screen(state, config, name, req.source_policy)?;
    let isolated = needs_isolation(connection);
    // 差し替えた driver (試験) は CLI を起動しないので、隔離の可否を見ない。
    if isolated
        && !state.drivers.contains_key(name)
        && !kotoyose_runtime::isolation::bwrap_available()
    {
        return Err(Skip::Isolation);
    }
    let mut connection = connection.clone();
    expand_host_auth_paths(&mut connection.auth);
    let key = if connection.auth.has_key_list() {
        // cooldown の鍵に合わせ、provider の別名を正規化した ModelRef で選ぶ。
        let model_ref = ModelRef {
            provider: provider_key(&connection).to_owned(),
            model: candidate.model.clone(),
        }
        .canonical()
        .to_string();
        match pick_key(state, name, &connection, &model_ref, &[]).await {
            KeyPick::Key { name, .. } => Some(name),
            _ => return Err(Skip::Key),
        }
    } else {
        None
    };
    let (resolved_secret, secrets) =
        execution_secrets(state, config, &connection, name, key.as_deref())
            .await
            .map_err(|_| Skip::Secret)?;
    let timeout = req
        .timeout
        .unwrap_or(if connection.driver == Driver::Openai {
            API_TIMEOUT
        } else {
            CLI_TIMEOUT
        });
    Ok(Prepared {
        name: name.clone(),
        model: candidate.model.clone(),
        effort: candidate.effort.clone(),
        connection,
        resolved_secret,
        secrets,
        isolated,
        timeout,
    })
}

/// 1 つの候補への呼び出し。`Verdict::Retry` なら同じ候補へ 1 回だけやり直す。
async fn attempt<T>(
    state: &AppState,
    req: &OneShotRequest<'_>,
    prepared: &Prepared,
    validate: &impl Fn(&str) -> Verdict<T>,
) -> Result<T, CallError> {
    let input = redact(req.input, &prepared.secrets);
    let mut message = input.clone();
    let mut retried = false;
    loop {
        if !req.limits.try_consume() {
            return Err(CallError::Fatal(OneShotError::Budget));
        }
        let text = call_model(state, req, prepared, &message).await?;
        // 出力が伏せで変わるなら、秘密を echo した可能性がある。用途へは渡さない。
        // 既知の値に当たったときと、形だけの一致とで区別する。
        if contains_secret(&text, &prepared.secrets) {
            return Err(CallError::Fatal(OneShotError::Secret));
        }
        if redact(&text, &prepared.secrets) != text {
            return Err(CallError::Fatal(OneShotError::SecretShape));
        }
        match validate(&text) {
            Verdict::Accept(value) => return Ok(value),
            Verdict::Reject(code) => return Err(CallError::Fatal(OneShotError::Rejected(code))),
            Verdict::Retry(hint) if !retried => {
                retried = true;
                message = format!("{input}\n\n{hint}");
            }
            Verdict::Retry(_) => return Err(CallError::Fatal(OneShotError::Rejected("retry"))),
        }
    }
}

/// 固定の短い文を 1 通だけ送る。サブスクの 5 時間枠を始めるために使い、返事の中身は見ない。
///
/// 送る文は固定で、読ませる内容も無いので、候補に選べない codex の接続でも使える (承認は deny-all、作業
/// フォルダは空の一時フォルダ)。失敗の理由コードを返す。
pub(crate) async fn ping(
    state: &AppState,
    name: &str,
    model: &str,
    limits: &Limits,
    counters: &Counters,
) -> Result<(), &'static str> {
    if !limits.try_consume() {
        return Err("budget");
    }
    let config = state.config.read().await.clone();
    let mut connection = config.connections.get(name).cloned().ok_or("missing")?;
    let isolated = needs_isolation(&connection);
    if isolated
        && !state.drivers.contains_key(name)
        && !kotoyose_runtime::isolation::bwrap_available()
    {
        return Err("isolation");
    }
    expand_host_auth_paths(&mut connection.auth);
    let (resolved_secret, secrets) = execution_secrets(state, &config, &connection, name, None)
        .await
        .map_err(|_| "secret_store")?;
    let prepared = Prepared {
        name: name.to_owned(),
        model: model.to_owned(),
        effort: None,
        connection,
        resolved_secret,
        secrets,
        isolated,
        timeout: CLI_TIMEOUT,
    };
    let req = OneShotRequest {
        purpose: "usage_window",
        candidates: &[],
        source_policy: DataPolicy::NoTraining,
        system: "Reply with OK only. Do not use tools.",
        input: "Reply only: OK",
        max_output_chars: 2_000,
        limits,
        counters,
        timeout: None,
    };
    match call_model(state, &req, &prepared, req.input).await {
        // 返事が崩れていても、モデルは答えたので枠は始まっている。
        Ok(_) | Err(CallError::Fatal(_) | CallError::Failed("empty")) => Ok(()),
        Err(CallError::Cool(code, _) | CallError::Failed(code)) => Err(code),
    }
}

/// モデルを 1 回呼び、出力の全文を返す。
async fn call_model(
    state: &AppState,
    req: &OneShotRequest<'_>,
    prepared: &Prepared,
    message: &str,
) -> Result<String, CallError> {
    // OS の一時領域の空フォルダ。drop で消える。`$HOME` の下には作らない。
    let workdir = tempfile::tempdir().map_err(|_| CallError::Failed("io"))?;
    let turn = TurnRequest {
        conversation_key: format!("oneshot:{}:{}", req.purpose, uuid::Uuid::new_v4()),
        alias_name: format!("oneshot:{}", req.purpose),
        model: prepared.model.clone(),
        messages: vec![ChatMessage {
            role: "user".into(),
            content: MessageContent::Text(message.to_owned()),
        }],
        cwd: Some(workdir.path().to_string_lossy().into_owned()),
        reasoning_effort: prepared.effort.clone(),
        approval: deny_all_approval(),
        timeout_seconds: prepared.timeout.as_secs().max(1),
        fork_from: None,
        turn_reference: Default::default(),
        resume_session_id: None,
        system_prompt: Some(req.system.to_owned()),
        mcps: Default::default(),
        resolved_secret: prepared.resolved_secret.clone(),
        approvals: None,
        isolated: prepared.isolated,
        read_only_mounts: Vec::new(),
        file_dirs: Default::default(),
        rate_limits: None,
        claude_tools: None,
        claude_disallowed_tools: Vec::new(),
        disable_background_tasks: false,
        claude_config_dir: None,
        session_restarted: Default::default(),
        oneshot: Some(OneShotControl),
        only_tools: None,
        steer: None,
    };
    req.counters.call();
    let started = match state.drivers.get(&prepared.name) {
        Some(driver) => RuntimeDispatcher::run_oneshot_with_driver(driver.as_ref(), turn).await,
        None => {
            state
                .runtime
                .run_oneshot(&prepared.connection, turn, &[])
                .await
        }
    };
    let mut stream = started.map_err(classify_error)?;
    let read = async {
        let mut text = String::new();
        let mut chars = 0usize;
        let mut counted = (0u64, 0u64);
        while let Some(event) = stream.next().await {
            match event {
                TurnEvent::TextDelta { text: delta, .. } => {
                    chars += delta.chars().count();
                    if chars > req.max_output_chars {
                        return Err(CallError::Fatal(OneShotError::TooLong));
                    }
                    text.push_str(&delta);
                }
                TurnEvent::ToolCall { .. }
                | TurnEvent::ToolResult { .. }
                | TurnEvent::PermissionRequest { .. }
                | TurnEvent::SubagentProgress { .. } => {
                    return Err(CallError::Fatal(OneShotError::ToolUse));
                }
                TurnEvent::Usage {
                    prompt_tokens,
                    completion_tokens,
                    ..
                } => {
                    // 累計なので、出し直されたら増えた分だけを足す。
                    req.counters.tokens(
                        prompt_tokens.saturating_sub(counted.0),
                        completion_tokens.saturating_sub(counted.1),
                    );
                    counted = (
                        counted.0.max(prompt_tokens),
                        counted.1.max(completion_tokens),
                    );
                }
                TurnEvent::Error { code, .. } => return Err(classify_code(&code)),
                TurnEvent::Done { .. } => {
                    return if text.trim().is_empty() {
                        Err(CallError::Failed("empty"))
                    } else {
                        Ok(text)
                    };
                }
                // 受け口 (steer) を渡さないので UserSteer は来ない。来ても何もしない。
                TurnEvent::ThinkingDelta { .. }
                | TurnEvent::UserSteer { .. }
                | TurnEvent::RunTarget { .. }
                | TurnEvent::Warning { .. } => {}
            }
        }
        // Done も Error も無く終わった。
        Err(CallError::Failed("http"))
    };
    // 時間切れでは `stream` を捨てて、driver に取り消させる。子プロセスの停止は driver の task が
    // 非同期で行うので、下の `drop` (一時フォルダの削除) と呼び出し側の枠の解放は、子が止まる前に起きうる。
    let result = tokio::time::timeout(prepared.timeout, read)
        .await
        .unwrap_or(Err(CallError::Failed("timeout")));
    drop(stream);
    drop(workdir);
    result
}

/// `run_turn` が直接返したエラーの分類。
fn classify_error(error: RuntimeError) -> CallError {
    match error {
        RuntimeError::AuthenticationFailed => CallError::Cool("auth", "auth"),
        RuntimeError::RateLimited { .. } => CallError::Cool("rate_limited", "http"),
        RuntimeError::CreditsExhausted { .. } => CallError::Cool("credits", "http"),
        RuntimeError::ModelUnavailable { .. } | RuntimeError::UnsupportedModel => {
            CallError::Cool("unavailable", "http")
        }
        RuntimeError::Timeout | RuntimeError::ExecutionLimit { .. } => CallError::Failed("timeout"),
        _ => CallError::Failed("http"),
    }
}

/// ストリームの `Error` イベントの分類 (`RuntimeError::event` の code と対応する)。
fn classify_code(code: &str) -> CallError {
    match code {
        "authentication_failed" => CallError::Cool("auth", "auth"),
        "rate_limited" => CallError::Cool("rate_limited", "http"),
        "credits_exhausted" => CallError::Cool("credits", "http"),
        "unsupported_model" => CallError::Cool("unavailable", "http"),
        "timeout" => CallError::Failed("timeout"),
        _ => CallError::Failed("http"),
    }
}
