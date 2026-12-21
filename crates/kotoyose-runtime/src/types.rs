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

/// 再開できずにセッションを作り直したかの印。driver が書き、呼び出し側が turn の記録に残す。
pub type SessionRestarted = Arc<std::sync::atomic::AtomicBool>;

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
    /// 応答ヘッダーの残量の受け取り口。openai driver だけが使う。直列化されず、イベントにも流れない。
    pub rate_limits: Option<Arc<dyn crate::rate_limits::RateLimitSink>>,
    /// claude driver だけが使う。Some かつ非空なら `--tools` で組み込みツールを絞る。
    pub claude_tools: Option<Vec<String>>,
    /// claude driver だけが使う。非空なら `--disallowedTools` で使えない道具を渡す。
    pub claude_disallowed_tools: Vec<String>,
    /// 隔離した claude driver が `CLAUDE_CONFIG_DIR` として使う、会話ごとの永続ディレクトリ。
    /// 認証ディレクトリを持たない接続だけに設定される。隔離実行ではこのパスだけを書込可能で公開する。
    pub claude_config_dir: Option<std::path::PathBuf>,
    /// 保存済みセッションの再開に失敗して、再開なしでやり直した turn で立つ (claude driver が書く)。
    pub session_restarted: SessionRestarted,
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
        if !matches!(
            connection.on,
            kotoyose_domain::Placement::Local | kotoyose_domain::Placement::Isolated
        ) {
            return Err(RuntimeError::IsolationError(
                "non-local placement requires an external executor".into(),
            ));
        }
        req.isolated |= connection.on == kotoyose_domain::Placement::Isolated;
        let driver: Box<dyn AgentDriver> = match connection.driver {
            Driver::Openai => Box::new(OpenAiDriver::new(connection.auth.clone())),
            Driver::Claude => Box::new(
                ClaudeDriver::new(connection.auth.clone()).with_env(connection.env.clone()),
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
        };
        self.run_with_driver(driver.as_ref(), req).await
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
