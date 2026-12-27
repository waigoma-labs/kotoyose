use crate::{
    RuntimeError, TurnApprovals,
    drivers::{
        acp::AcpDriver, acp_discovery::AgentCatalog, claude::ClaudeDriver, codex::CodexDriver,
        openai::OpenAiDriver,
    },
};
use async_trait::async_trait;
use futures_util::{Stream, StreamExt};
use kotoyose_domain::{Connection, Driver, McpServer, TurnEvent, approval::TurnApproval};
use kotoyose_protocol::{ChatMessage, ProviderDeclaration};
use std::{
    collections::{BTreeMap, HashMap},
    pin::Pin,
    sync::{Arc, Mutex},
};

/// 完了時に取得した CLI のターン位置。配信する TurnEvent から独立して保持する。
pub type TurnReference = Arc<std::sync::OnceLock<String>>;

/// 会話の前の内容を知らないセッションで始めたことを、利用者に知らせる文。
pub const FORGOTTEN_HISTORY: &str = "The model started without the earlier messages of this chat. Repeat anything it still needs to know.";

/// driver が使っているセッションの事情を、turn の途中で呼び出し側へ返す口。clone は同じ状態を指す。
/// 既定値は知らせ先なし。
#[derive(Clone, Default)]
pub struct SessionReport {
    restarted: Arc<std::sync::atomic::AtomicBool>,
    sink: Option<Arc<tokio::sync::watch::Sender<Option<String>>>>,
    resume_required: bool,
}

impl SessionReport {
    /// 保存済みのセッションを再開できず、作り直した。
    pub fn mark_restarted(&self) {
        self.restarted
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn restarted(&self) -> bool {
        self.restarted.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn connect(&mut self, sink: Arc<tokio::sync::watch::Sender<Option<String>>>) {
        self.sink = Some(sink);
    }

    /// この実行で知らされた、開き直せるセッションの ID。
    pub fn announced(&self) -> Option<String> {
        self.sink.as_ref()?.borrow().clone()
    }

    /// `resume_session_id` を再開できなければ、作り直さずに失敗させる。続きを頼む文だけを新しい
    /// セッションへ送ると、何の続きか分からないまま動くため。
    pub fn require_resume(&mut self) {
        self.resume_required = true;
    }

    pub fn resume_required(&self) -> bool {
        self.resume_required
    }

    /// CLI のセッション ID を知らせる。完了を待つと、途中で止まったときに再開先が残らない。
    /// driver は、そのセッションを開き直せると分かった後 (モデルの出力が始まってから) に呼ぶ。CLI は依頼を
    /// 受けた直後にはまだ会話を保存しておらず、その時点の ID は再開できない (実機で確認済み)。
    pub fn announce(&self, id: &str) {
        let Some(sink) = self.sink.as_ref().filter(|_| !id.is_empty()) else {
            return;
        };
        sink.send_if_modified(|current| {
            let changed = current.as_deref() != Some(id);
            if changed {
                *current = Some(id.to_owned());
            }
            changed
        });
    }
}

/// Host から 1 回だけモデルを呼ぶ実行 (`RuntimeDispatcher::run_oneshot`) の印。
/// 1 回呼び出しは常に道具ゼロで、セッションを残さず、作業フォルダの文書も読ませない。
/// claude driver は `--tools ""`・`--disable-slash-commands`・`--no-session-persistence` を渡し、
/// `--add-dir` と `CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD` を付けない。道具ありの 1 回呼び出しは作れない。
/// codex driver は道具を外せないので、固定の文を送るだけの用途 (`oneshot::ping`) でしか使わない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OneShotControl;

/// 解決済みの turn 入力。秘密は Debug やイベントに出力しない。
#[derive(Clone)]
pub struct TurnRequest {
    pub conversation_key: String,
    pub alias_name: String,
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub cwd: Option<String>,
    pub reasoning_effort: Option<String>,
    /// 実行権限の上限と承認方式。旧 alias は Legacy、preset は Policy。
    pub approval: TurnApproval,
    pub timeout_seconds: u64,
    /// ネイティブ分岐を指定した場合は、通常のセッション再開より優先する。
    pub fork_from: Option<kotoyose_protocol::rewind::ForkFrom>,
    pub turn_reference: TurnReference,
    pub resume_session_id: Option<String>,
    pub system_prompt: Option<String>,
    pub mcps: BTreeMap<String, McpServer>,
    pub resolved_secret: Option<String>,
    pub approvals: Option<Arc<TurnApprovals>>,
    pub isolated: bool,
    /// 隔離実行で sandbox に読み取り専用で公開するディレクトリ (この turn の skill 展開先)。
    /// 隔離しない実行では使わない。
    pub read_only_mounts: Vec<crate::skills::ReadOnlyMount>,
    /// 利用者が添付したファイルの置き場。claude driver は `--add-dir` で渡し、隔離実行は同じパスで
    /// 読み取り専用に公開する。渡してよい接続かは呼び出し側が判定済み。
    pub file_dirs: FileDirs,
    /// 応答ヘッダーの残量の受け取り口。openai driver だけが使う。直列化されず、イベントにも流れない。
    pub rate_limits: Option<Arc<dyn crate::rate_limits::RateLimitSink>>,
    /// claude driver だけが使う。Some かつ非空なら `--tools` で組み込みツールを絞る。
    pub claude_tools: Option<Vec<String>>,
    /// claude driver だけが使う。非空なら `--disallowedTools` で使えない道具を渡す。
    pub claude_disallowed_tools: Vec<String>,
    /// claude driver だけが使う。true なら CLI 自身の裏実行を止める。CLI の裏実行は turn の終わりに
    /// 止まり、Commands の一覧にも出ないため、`start_command` を使える会話で立てる。
    pub disable_background_tasks: bool,
    /// 隔離した claude driver が `CLAUDE_CONFIG_DIR` として使う、会話ごとの永続ディレクトリ。
    /// 認証ディレクトリを持たない接続だけに設定される。隔離実行ではこのパスだけを書込可能で公開する。
    pub claude_config_dir: Option<std::path::PathBuf>,
    /// claude・codex・ACP (`loadSession` を持つ agent) の driver が、使っているセッションと、再開に失敗して
    /// 作り直したことを知らせる。名前は作り直しの印だけを持っていた頃のもので、変えると Child の実行器も
    /// 変わるので残す。
    pub session_restarted: SessionReport,
    /// 1 回呼び出しのときだけ Some。claude driver はセッションを保存せず (`--no-session-persistence`)、
    /// 道具と作業フォルダの文書を出さない。通常の turn は None で、引数は変わらない。
    pub oneshot: Option<OneShotControl>,
    /// 使える道具をこの一覧だけにする turn (サイドチャット)。空なら道具なし、None なら制限しない。
    /// `oneshot` と違いセッションは残る。claude driver は一覧の組み込みの道具だけを出し、slash command と MCP は
    /// 出さない。一覧の道具は尋ねずに許し、ほかの求めは尋ねずに断る。openai driver はもともと道具を送らない。
    /// 道具を確実に絞れない driver は turn を断る。
    pub only_tools: Option<Vec<String>>,
    /// 実行中の途中指示の受け口。None なら steer を受けない (従来どおり)。claude / codex driver だけが開く。
    pub steer: Option<crate::steer::SteerInbox>,
}
/// 添付ファイルの受け取りフォルダと、この turn に見せるフォルダ (`<root>/<file-id>`)。
/// 隔離実行は `root` 直下の実ディレクトリだけを公開し、それ以外があれば起動に失敗する。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileDirs {
    pub root: std::path::PathBuf,
    pub dirs: Vec<std::path::PathBuf>,
}

/// 破棄すると実行中の turn を取り消すイベント列。
pub type TurnStream = Pin<Box<dyn Stream<Item = TurnEvent> + Send>>;
/// 外部 agent の 1 turn を開始する境界。
#[async_trait]
pub trait AgentDriver: Send + Sync {
    async fn run_turn(&self, req: TurnRequest) -> Result<TurnStream, RuntimeError>;
    /// prompt を送らずに、agent が報告する model と thought level を読む。
    /// 対応しない driver は ProviderError を返す。
    async fn discover(&self, _isolated: bool) -> Result<AgentCatalog, RuntimeError> {
        Err(RuntimeError::ProviderError(
            "model discovery is not supported".into(),
        ))
    }
    /// subscription CLI の一覧コマンドの代わりに一覧を答えられるか。差し替え用の driver だけが true にする。
    fn lists_cli_models(&self) -> bool {
        false
    }
    /// `lists_cli_models` が true の driver が、CLI の一覧を返す。
    async fn list_cli_models(
        &self,
    ) -> Result<Vec<kotoyose_domain::CliModel>, crate::drivers::cli_models::CliListFailure> {
        Err(crate::drivers::cli_models::CliListFailure::Unavailable)
    }
}
/// 会話キーに対応する再開 ID を保持する。永続化は呼び出し側の責務。
#[derive(Default)]
pub struct SessionStateCache(Mutex<HashMap<String, String>>);
impl SessionStateCache {
    /// 未登録の会話は None。
    pub fn get(&self, key: &str) -> Option<String> {
        self.0.lock().expect("session mutex").get(key).cloned()
    }
    /// 正常完了で得た再開 ID を更新する。
    pub fn insert(&self, key: String, id: String) {
        self.0.lock().expect("session mutex").insert(key, id);
    }
    /// 明示リセット時に再開 ID を破棄する。
    pub fn remove(&self, key: &str) {
        self.0.lock().expect("session mutex").remove(key);
    }
}
/// Connection の driver を選び、正常完了時の ID を cache する。
#[derive(Default)]
pub struct RuntimeDispatcher {
    pub sessions: Arc<SessionStateCache>,
    /// provider ID ごとの明示的なコマンド上書き。宣言による解決より優先する。
    /// 形は `[binary, "acp", ...]` を前提とする。モデル一覧は、最初の `"acp"` より前を実行ファイルの
    /// argv として使い (`"acp"` を含まない上書きは全体を使う)、その後ろに一覧の引数を足す。
    pub acp_commands: BTreeMap<String, Vec<String>>,
    /// Host ACP の tools を含むデータディレクトリ。None は HOME 配下の既定値。
    pub host_acp_data_dir: Option<std::path::PathBuf>,
}
impl RuntimeDispatcher {
    /// 既定の Host ACP 探索先を使い、コマンドは turn ごとに解決する。
    pub fn with_host_acp_discovery() -> Self {
        let mut dispatcher = Self::default();
        dispatcher.discover_host_acp_commands(None);
        dispatcher
    }

    /// Host ACP の探索先を設定する。実際の解決は model / surface が確定した turn ごとに行う。
    pub fn discover_host_acp_commands(&mut self, kotoyose_data_dir: Option<&std::path::Path>) {
        self.host_acp_data_dir = kotoyose_data_dir.map(std::path::Path::to_path_buf);
    }

    /// ローカル / 隔離接続を開始する。child は専用 executor へ委ねる。
    pub async fn run_turn(
        &self,
        connection: &Connection,
        req: TurnRequest,
    ) -> Result<TurnStream, RuntimeError> {
        self.run_turn_with_declarations(connection, req, &[]).await
    }

    /// Host 宣言を bundled 宣言より優先し、turn の model / surface で ACP コマンドを構築する。
    /// 宣言または実行ファイルを解決できない場合は ProviderError を返す。
    pub async fn run_turn_with_declarations(
        &self,
        connection: &Connection,
        mut req: TurnRequest,
        declarations: &[ProviderDeclaration],
    ) -> Result<TurnStream, RuntimeError> {
        let driver = self.build_driver(connection, &req, declarations)?;
        req.isolated |= connection.on == kotoyose_domain::Placement::Isolated;
        self.run_with_driver(driver.as_ref(), req).await
    }

    /// Host で動かす接続の driver を選ぶ。child など Host 外の接続は断る。
    fn build_driver(
        &self,
        connection: &Connection,
        req: &TurnRequest,
        declarations: &[ProviderDeclaration],
    ) -> Result<Box<dyn AgentDriver>, RuntimeError> {
        if !matches!(
            connection.on,
            kotoyose_domain::Placement::Local | kotoyose_domain::Placement::Isolated
        ) {
            return Err(RuntimeError::IsolationError(
                "non-local placement requires an external executor".into(),
            ));
        }
        Ok(match connection.driver {
            Driver::Openai => Box::new(OpenAiDriver::new(connection.auth.clone())),
            Driver::Claude => Box::new(
                ClaudeDriver::new(connection.auth.clone())
                    .with_env(connection.env.clone())
                    .with_artifacts(connection.artifacts),
            ),
            Driver::Codex => Box::new(CodexDriver::new(connection.auth.clone())),
            Driver::Acp => {
                let provider = connection.provider.as_deref().unwrap_or_default();
                let command = match self.acp_commands.get(provider) {
                    Some(command) => command.clone(),
                    None => crate::host_acp::resolve_command(
                        provider,
                        declarations,
                        &req.model,
                        req.approval.ceiling(),
                        self.host_acp_data_dir.as_deref(),
                    )?,
                };
                Box::new(AcpDriver::with_auth(command, connection.auth.clone()))
            }
        })
    }

    /// Host から 1 回だけモデルを呼ぶ。`run_with_driver` を通らないので、会話キーのセッション
    /// キャッシュを読まず書かない。常に新しいセッションで動く。
    pub async fn run_oneshot(
        &self,
        connection: &Connection,
        mut req: TurnRequest,
        declarations: &[ProviderDeclaration],
    ) -> Result<TurnStream, RuntimeError> {
        check_oneshot(&req)?;
        let driver = self.build_driver(connection, &req, declarations)?;
        req.isolated |= connection.on == kotoyose_domain::Placement::Isolated;
        driver.run_turn(req).await
    }

    /// 注入した driver で 1 回だけ動かす (試験用の差し替え口)。`run_oneshot` と同じ検査をし、
    /// セッションのキャッシュを通さず `driver.run_turn` を直接呼ぶ。
    pub async fn run_oneshot_with_driver(
        driver: &dyn AgentDriver,
        req: TurnRequest,
    ) -> Result<TurnStream, RuntimeError> {
        check_oneshot(&req)?;
        driver.run_turn(req).await
    }
    /// ACP の Host 接続について、agent が報告する model と thought level を読む。
    /// 宣言の argv が `{model}` を含む agent のため、`model_hint` に起動できる model を渡す。
    /// child 接続は専用 executor が要るため対象外 (ProviderError)。prompt は送らない。
    pub async fn discover_with_declarations(
        &self,
        connection: &Connection,
        model_hint: &str,
        declarations: &[ProviderDeclaration],
    ) -> Result<AgentCatalog, RuntimeError> {
        if connection.driver != Driver::Acp {
            return Err(RuntimeError::ProviderError(
                "model discovery needs an ACP connection".into(),
            ));
        }
        if !matches!(
            connection.on,
            kotoyose_domain::Placement::Local | kotoyose_domain::Placement::Isolated
        ) {
            return Err(RuntimeError::IsolationError(
                "discovery needs a host connection".into(),
            ));
        }
        let provider = connection.provider.as_deref().unwrap_or_default();
        let command = match self.acp_commands.get(provider) {
            Some(command) => command.clone(),
            None => crate::host_acp::resolve_command(
                provider,
                declarations,
                model_hint,
                kotoyose_domain::Surface::Read,
                self.host_acp_data_dir.as_deref(),
            )?,
        };
        AcpDriver::with_auth(command, connection.auth.clone())
            .discover(connection.on == kotoyose_domain::Placement::Isolated)
            .await
    }
    /// subscription 接続の CLI に、選べるモデルの一覧を尋ねる。Host 上の接続だけが対象。
    /// ACP 系は `acp_commands` の上書き、なければ宣言と PATH で実行ファイルを解決する。
    pub async fn list_cli_models(
        &self,
        connection: &Connection,
        declarations: &[ProviderDeclaration],
    ) -> Result<Vec<kotoyose_domain::CliModel>, crate::drivers::cli_models::CliListFailure> {
        use crate::drivers::cli_models::{CliListFailure, list_acp, list_claude, list_codex};
        if !crate::drivers::cli_models::lists_models(connection) {
            return Err(CliListFailure::Unavailable);
        }
        let isolated = connection.on == kotoyose_domain::Placement::Isolated;
        match connection.driver {
            Driver::Claude => list_claude("claude", &connection.auth, isolated).await,
            Driver::Codex => list_codex("codex", &connection.auth, isolated).await,
            Driver::Acp => {
                let provider = connection.provider.as_deref().unwrap_or_default();
                let base = match self.acp_commands.get(provider) {
                    // 上書きは `[binary, "acp", ...]` の形。`"acp"` より前が実行ファイルの argv。
                    Some(command) => command
                        .iter()
                        .take_while(|arg| arg.as_str() != "acp")
                        .cloned()
                        .collect(),
                    None => crate::host_acp::resolve_base_command(
                        provider,
                        declarations,
                        self.host_acp_data_dir.as_deref(),
                    )
                    .map_err(CliListFailure::from)?,
                };
                list_acp(base, connection.auth.clone(), provider, isolated, &[]).await
            }
            Driver::Openai => Err(CliListFailure::Unavailable),
        }
    }
    /// 注入した driver で実行し、Done を消費した時点で再開 ID を保存する。
    pub async fn run_with_driver(
        &self,
        driver: &dyn AgentDriver,
        mut req: TurnRequest,
    ) -> Result<TurnStream, RuntimeError> {
        if req.resume_session_id.is_none() && req.fork_from.is_none() {
            req.resume_session_id = self.sessions.get(&req.conversation_key);
        }
        let key = req.conversation_key.clone();
        let cache = self.sessions.clone();
        let mut stream = driver.run_turn(req).await?;
        Ok(Box::pin(async_stream::stream! {
            while let Some(event) = stream.next().await {
                if let TurnEvent::Done { runtime_session_id: Some(id), .. } = &event {
                    cache.insert(key.clone(), id.clone());
                }
                yield event;
            }
        }))
    }
}

/// 1 回呼び出しの前提。制御があり、再開も分岐も指定していないこと。
fn check_oneshot(req: &TurnRequest) -> Result<(), RuntimeError> {
    if req.oneshot.is_none() {
        return Err(RuntimeError::ProviderError(
            "one-shot request needs its control".into(),
        ));
    }
    if req.resume_session_id.is_some() || req.fork_from.is_some() {
        return Err(RuntimeError::ProviderError(
            "one-shot request cannot resume or fork a session".into(),
        ));
    }
    Ok(())
}
