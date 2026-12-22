//! subscription CLI が答えるモデル一覧の取得。モデルを選ぶ前の読み取りだけで、prompt は送らない。
//!
//! - codex: `codex app-server` の JSON-RPC `model/list`
//! - claude: stream-json の `initialize` 応答に載る `models`
//! - cursor: `--list-models`、antigravity: `models`、grok: `models` (grok は実機で未検証)
//!
//! 起動する binary・環境・隔離は、各 driver が turn で使うものと同じ組み立てを通す。
//! 失敗の理由は 3 種類だけにし、コマンドライン・環境・標準エラーを含めない。
//! 出力の解釈は `kotoyose_domain::cli_models` の純粋関数が担う。

use super::{acp::AcpDriver, transport::JsonProcess};
use crate::{RuntimeError, isolation, isolation::ProcessGuard};
use kotoyose_domain::{
    AuthConfig, Connection, Driver, Placement, Surface,
    cli_models::{
        CliModel, parse_claude_models, parse_codex_models, parse_cursor_list, parse_tab_list,
    },
    normalize_provider,
};
use serde_json::{Value, json};
use std::time::Duration;

/// 1 回の取得にかける上限。
pub const LIST_TIMEOUT: Duration = Duration::from_secs(20);
/// 標準出力として読む上限。超えた分は捨てる。
const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
/// `model/list` のページ数の上限。
const MAX_PAGES: usize = 5;

/// 取得できなかった理由。メッセージは固定で、秘密や環境の値を含まない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliListFailure {
    /// 実行ファイルが無い・起動できない・隔離を作れない。
    Unavailable,
    /// 時間内に答えなかった。
    TimedOut,
    /// 終了コードが失敗、出力が空・解釈できない。
    Failed,
}

impl CliListFailure {
    pub fn message(self) -> &'static str {
        match self {
            Self::Unavailable => "CLI could not be started",
            Self::TimedOut => "CLI timed out listing models",
            Self::Failed => "CLI did not report its models",
        }
    }
}

impl From<RuntimeError> for CliListFailure {
    fn from(error: RuntimeError) -> Self {
        match error {
            RuntimeError::ProviderError(_) | RuntimeError::IsolationError(_) => Self::Unavailable,
            // 起動の失敗 (実行ファイルが無いなど) は I/O エラーとして届く。
            RuntimeError::ProcessFailed(message) if message == "I/O failure" => Self::Unavailable,
            _ => Self::Failed,
        }
    }
}

/// この接続の CLI から一覧を取れるか。Host 上の subscription 接続だけが対象。
pub fn lists_models(connection: &Connection) -> bool {
    matches!(connection.on, Placement::Local | Placement::Isolated)
        && matches!(connection.auth, AuthConfig::Subscription { .. })
        && match connection.driver {
            Driver::Claude | Driver::Codex => true,
            Driver::Acp => acp_lists_models(connection.provider.as_deref().unwrap_or_default()),
            Driver::Openai => false,
        }
}

/// この ACP provider に一覧コマンドがあるか。
pub fn acp_lists_models(provider: &str) -> bool {
    acp_list_args(provider).is_some()
}

/// 一覧コマンドの引数と、出力の解釈。
type ListCommand = (&'static [&'static str], fn(&str) -> Vec<CliModel>);

/// ACP 系 CLI の一覧コマンド。
fn acp_list_args(provider: &str) -> Option<ListCommand> {
    match normalize_provider(provider) {
        "cursor" => Some((&["--list-models"], parse_cursor_list)),
        "antigravity" => Some((&["models"], parse_tab_list)),
        // grok の `models` の出力形式は実機で確かめていない。タブ区切りとして読む。
        "grok" => Some((&["models"], parse_tab_list)),
        _ => None,
    }
}

/// 一覧コマンドに足す環境変数 (名前, 値)。呼び出し側が親から引き継ぐものを選ぶ。
pub type InheritedEnv = [(String, std::ffi::OsString)];

/// ACP 系 (cursor / antigravity / grok) の一覧コマンドを走らせる。
/// `base` は `"acp"` などの引数を含まない実行ファイルの argv で、全要素のまま使い、末尾に一覧の引数を足す
/// (Windows の `[node.exe, index.js]` のように複数要素のことがある)。
/// HOME などの隔離は ACP の turn と同じ組み立てを使う。
/// `inherited` は親から引き継ぐ環境で、`isolation::command` の標準の環境の上に足す。
/// 接続の認証ディレクトリが決めた値 (`HOME` など) は上書きしない。Host は空を渡す。
pub async fn list_acp(
    base: Vec<String>,
    auth: AuthConfig,
    provider: &str,
    isolated: bool,
    inherited: &InheritedEnv,
) -> Result<Vec<CliModel>, CliListFailure> {
    let (args, parse) = acp_list_args(provider).ok_or(CliListFailure::Unavailable)?;
    if base.is_empty() {
        return Err(CliListFailure::Unavailable);
    }
    let mut argv = base;
    argv.extend(args.iter().map(|arg| (*arg).to_owned()));
    let dir = tempfile::tempdir().map_err(|_| CliListFailure::Unavailable)?;
    let cwd = dir.path().to_string_lossy().into_owned();
    let owned_by_auth = isolation::auth_directory(&auth).is_some();
    let mut cmd = AcpDriver::with_auth(argv, auth).build_command(
        Some(&cwd),
        isolated,
        Surface::Read,
        &[],
        &Default::default(),
    )?;
    apply_inherited(&mut cmd, inherited, owned_by_auth);
    let output = run_to_end(cmd).await?;
    let text = String::from_utf8_lossy(&output[..output.len().min(MAX_OUTPUT_BYTES)]).into_owned();
    non_empty(parse(&text))
}

/// `AcpDriver::build_command` が認証ディレクトリから決める環境変数。
const AUTH_OWNED_ENV: [&str; 5] = [
    "HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "GROK_HOME",
    "CURSOR_CONFIG_DIR",
];

fn apply_inherited(
    cmd: &mut tokio::process::Command,
    inherited: &InheritedEnv,
    owned_by_auth: bool,
) {
    for (key, value) in inherited {
        if owned_by_auth
            && AUTH_OWNED_ENV
                .iter()
                .any(|owned| key.eq_ignore_ascii_case(owned))
        {
            continue;
        }
        cmd.env(key, value);
    }
}

/// 標準出力を `MAX_OUTPUT_BYTES` まで読み、終了コードが失敗なら一覧として扱わない。
/// 子はプロセスグループごと終わらせる: 時間切れや早期 return でも、孫プロセスを残さない。
/// 書き込みを終えた直後の実行ファイルは、別スレッドの fork と重なると ETXTBSY で起動できないことがある
/// (CLI の自己更新の直後など)。少し待って数回だけやり直す。
async fn spawn_retrying(
    cmd: &mut tokio::process::Command,
) -> std::io::Result<tokio::process::Child> {
    let mut attempt = 0u64;
    loop {
        match cmd.spawn() {
            Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 5 => {
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_millis(20 * attempt)).await;
            }
            other => return other,
        }
    }
}

async fn run_to_end(cmd: tokio::process::Command) -> Result<Vec<u8>, CliListFailure> {
    run_to_end_within(cmd, LIST_TIMEOUT, MAX_OUTPUT_BYTES).await
}

async fn run_to_end_within(
    mut cmd: tokio::process::Command,
    timeout: std::time::Duration,
    limit: usize,
) -> Result<Vec<u8>, CliListFailure> {
    use tokio::io::AsyncReadExt;
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let child = spawn_retrying(&mut cmd)
        .await
        .map_err(|_| CliListFailure::Unavailable)?;
    let pid = child.id();
    let mut guard = ProcessGuard(child, pid);
    let mut stdout = guard.0.stdout.take().ok_or(CliListFailure::Unavailable)?;
    let read = async {
        let mut bytes = Vec::new();
        (&mut stdout)
            .take(limit as u64)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| CliListFailure::Failed)?;
        Ok::<_, CliListFailure>(bytes)
    };
    let result = tokio::time::timeout(timeout, read).await;
    // 上限で読むのをやめた場合も含め、出力を受け終えたらグループごと止める。
    drop(stdout);
    let status = match &result {
        Ok(Ok(_)) => tokio::time::timeout(std::time::Duration::from_secs(2), guard.0.wait())
            .await
            .ok()
            .and_then(Result::ok),
        _ => None,
    };
    isolation::teardown(&mut guard.0).await;
    let bytes = result.map_err(|_| CliListFailure::TimedOut)??;
    match status {
        // 上限に達して読むのをやめた出力は、閉じた pipe への書き込みで子が落ちても採用する。
        _ if bytes.len() >= limit => Ok(bytes),
        Some(status) if status.success() => Ok(bytes),
        _ => Err(CliListFailure::Failed),
    }
}

fn non_empty(models: Vec<CliModel>) -> Result<Vec<CliModel>, CliListFailure> {
    if models.is_empty() {
        Err(CliListFailure::Failed)
    } else {
        Ok(models)
    }
}

/// codex の `model/list`。接続の `CODEX_HOME` を渡して app-server を起動する。
pub async fn list_codex(
    binary: &str,
    auth: &AuthConfig,
    isolated: bool,
) -> Result<Vec<CliModel>, CliListFailure> {
    let AuthConfig::Subscription { home, config_dir } = auth else {
        return Err(CliListFailure::Unavailable);
    };
    let auth_dir = home.as_deref().or(config_dir.as_deref());
    let args = ["app-server".to_owned()];
    let mut cmd = if isolated {
        isolation::isolated_command(binary, &args, None, Surface::Read, auth_dir)?
    } else {
        isolation::command(binary, &args, None)
    };
    if let Some(dir) = auth_dir {
        cmd.env("CODEX_HOME", dir);
    }
    let mut process = JsonProcess::spawn(cmd)?;
    let work = async {
        process
            .request(
                "initialize",
                json!({"clientInfo":{"name":"kotoyose","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}),
            )
            .await?;
        process
            .send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}))
            .await?;
        let mut models = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = cursor
                .as_ref()
                .map_or_else(|| json!({}), |cursor| json!({"cursor": cursor}));
            let result = process.request("model/list", params).await?;
            models.extend(parse_codex_models(&result));
            match result["nextCursor"].as_str() {
                Some(next) => cursor = Some(next.to_owned()),
                None => break,
            }
        }
        Ok::<_, RuntimeError>(models)
    };
    let result = tokio::time::timeout(LIST_TIMEOUT, work).await;
    process.close().await;
    let models = result
        .map_err(|_| CliListFailure::TimedOut)?
        .map_err(CliListFailure::from)?;
    non_empty(dedupe(models))
}

/// claude の `initialize` 応答の `models`。`CLAUDE_CONFIG_DIR` を接続の設定に合わせる。
pub async fn list_claude(
    binary: &str,
    auth: &AuthConfig,
    isolated: bool,
) -> Result<Vec<CliModel>, CliListFailure> {
    let AuthConfig::Subscription { config_dir, .. } = auth else {
        return Err(CliListFailure::Unavailable);
    };
    let dir = tempfile::tempdir().map_err(|_| CliListFailure::Unavailable)?;
    let cwd = dir.path().to_string_lossy().into_owned();
    let args: Vec<String> = [
        "--output-format",
        "stream-json",
        "--input-format",
        "stream-json",
        "--verbose",
        // 端末の hook / plugin / MCP を読ませない。認証は設定の読み込み元ではないので影響しない。
        "--setting-sources",
        "",
        "--strict-mcp-config",
    ]
    .map(String::from)
    .into();
    let mut cmd = if isolated {
        isolation::isolated_command(
            binary,
            &args,
            Some(&cwd),
            Surface::Read,
            config_dir.as_deref(),
        )?
    } else {
        isolation::command(binary, &args, Some(&cwd))
    };
    if let Some(config_dir) = config_dir {
        cmd.env("CLAUDE_CONFIG_DIR", config_dir);
    }
    let mut process = JsonProcess::spawn(cmd)?;
    let work = async {
        process
            .send(json!({"type":"control_request","request_id":"init","request":{"subtype":"initialize","hooks":{}}}))
            .await?;
        loop {
            let value = process.read().await?;
            if value["type"] == "control_response" && value["response"]["request_id"] == "init" {
                return Ok::<Value, RuntimeError>(value);
            }
        }
    };
    let result = tokio::time::timeout(LIST_TIMEOUT, work).await;
    process.close().await;
    let value = result
        .map_err(|_| CliListFailure::TimedOut)?
        .map_err(CliListFailure::from)?;
    if value["response"]["subtype"] != "success" {
        return Err(CliListFailure::Failed);
    }
    non_empty(parse_claude_models(
        &value["response"]["response"]["models"],
    ))
}

fn dedupe(models: Vec<CliModel>) -> Vec<CliModel> {
    let mut seen = std::collections::HashSet::new();
    models
        .into_iter()
        .filter(|entry| seen.insert(entry.id.clone()))
        .collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(dir: &std::path::Path, name: &str, body: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn subscription(dir: &std::path::Path) -> AuthConfig {
        AuthConfig::Subscription {
            config_dir: Some(dir.join("home").to_string_lossy().into_owned()),
            home: None,
        }
    }

    fn alive(pid: &str) -> bool {
        std::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    #[tokio::test]
    async fn a_timed_out_listing_leaves_no_grandchild_behind() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        let bin = script(
            dir.path(),
            "agent",
            &format!("sleep 30 &\necho $! > {}\nsleep 30", pidfile.display()),
        );
        let cmd = isolation::command(&bin, &[], None);
        let result = run_to_end_within(cmd, Duration::from_millis(500), 1024).await;
        assert!(matches!(result, Err(CliListFailure::TimedOut)));
        let pid = std::fs::read_to_string(&pidfile).unwrap().trim().to_owned();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!alive(&pid), "grandchild {pid} survived the timeout");
    }

    #[tokio::test]
    async fn output_is_bounded_while_it_is_read() {
        let dir = tempfile::tempdir().unwrap();
        // 上限の何倍も出し続ける CLI。全部を溜めずに打ち切る。
        let bin = script(dir.path(), "agent", "yes abcdefghij");
        let cmd = isolation::command(&bin, &[], None);
        let bytes = run_to_end_within(cmd, Duration::from_secs(5), 4096)
            .await
            .unwrap();
        assert_eq!(bytes.len(), 4096);
    }

    #[tokio::test]
    async fn cursor_lists_models_with_the_connection_home() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("home")).unwrap();
        // 引数と、接続の HOME が渡ったことを確かめる。
        let bin = script(
            dir.path(),
            "agent",
            "[ \"$1\" = --list-models ] && [ \"$CURSOR_CONFIG_DIR\" = \"$HOME\" ] || exit 3\nprintf 'Available models\\n\\ncomposer-2.5 - Composer 2.5 (default)\\ngrok-4.7-low - Grok 4.7 Low\\342\\200\\213\\n\\nTip: use --model <id>\\n'",
        );
        let models = list_acp(vec![bin], subscription(dir.path()), "cursor", false, &[])
            .await
            .unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["composer-2.5", "grok-4.7-low"]
        );
        assert_eq!(models[1].label.as_deref(), Some("Grok 4.7 Low"));
    }

    #[tokio::test]
    async fn a_multi_element_base_command_keeps_every_element() {
        let dir = tempfile::tempdir().unwrap();
        // Windows の `[node.exe, index.js]` 相当: 実行ファイルと、その第 1 引数のスクリプト。
        // スクリプトには一覧の引数だけが、ちょうど 1 つ渡る。
        let index = dir.path().join("index.js");
        std::fs::write(
            &index,
            "[ \"$#\" = 1 ] && [ \"$1\" = --list-models ] || exit 3\nprintf 'composer-2.5 - Composer 2.5\\n'\n",
        )
        .unwrap();
        let models = list_acp(
            vec!["/bin/sh".into(), index.to_string_lossy().into_owned()],
            subscription(dir.path()),
            "cursor-cli",
            false,
            &[],
        )
        .await
        .unwrap();
        assert_eq!(models[0].id, "composer-2.5");
        // 先頭だけを使う旧実装なら `sh --list-models` になって失敗する。
        let empty = list_acp(vec![], subscription(dir.path()), "cursor", false, &[])
            .await
            .unwrap_err();
        assert_eq!(empty, CliListFailure::Unavailable);
    }

    fn env_of(cmd: &tokio::process::Command, key: &str) -> Option<std::ffi::OsString> {
        cmd.as_std()
            .get_envs()
            .find(|(name, _)| *name == key)
            .and_then(|(_, value)| value.map(ToOwned::to_owned))
    }

    fn inherited(pairs: &[(&str, &str)]) -> Vec<(String, std::ffi::OsString)> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).into()))
            .collect()
    }

    #[test]
    fn inherited_env_is_added_but_never_overrides_what_the_auth_directory_set() {
        let env = inherited(&[
            ("HOME", "/profile"),
            ("CODEX_HOME", "/codex"),
            ("GROK_HOME", "/g"),
        ]);
        // 認証ディレクトリが無ければ、渡した値がそのまま入る (HOME も上書きされる)。
        let mut cmd = tokio::process::Command::new("agent");
        cmd.env("HOME", "/process");
        apply_inherited(&mut cmd, &env, false);
        assert_eq!(env_of(&cmd, "HOME").unwrap(), "/profile");
        assert_eq!(env_of(&cmd, "CODEX_HOME").unwrap(), "/codex");
        // 認証ディレクトリが決めた HOME / GROK_HOME は残り、それ以外は足される。
        let mut cmd = tokio::process::Command::new("agent");
        cmd.env("HOME", "/auth").env("GROK_HOME", "/auth");
        apply_inherited(&mut cmd, &env, true);
        assert_eq!(env_of(&cmd, "HOME").unwrap(), "/auth");
        assert_eq!(env_of(&cmd, "GROK_HOME").unwrap(), "/auth");
        assert_eq!(env_of(&cmd, "CODEX_HOME").unwrap(), "/codex");
    }

    #[tokio::test]
    async fn inherited_env_reaches_the_listing_process() {
        let dir = tempfile::tempdir().unwrap();
        let bin = script(
            dir.path(),
            "agent",
            "[ \"$CURSOR_CONFIG_DIR\" = /cursor ] && [ \"$HOME\" = /profile ] || exit 3\nprintf 'composer-2.5 - Composer 2.5\\n'",
        );
        let auth = AuthConfig::Subscription {
            config_dir: None,
            home: None,
        };
        let env = inherited(&[("CURSOR_CONFIG_DIR", "/cursor"), ("HOME", "/profile")]);
        let models = list_acp(vec![bin.clone()], auth, "cursor", false, &env)
            .await
            .unwrap();
        assert_eq!(models[0].id, "composer-2.5");
        // 接続の認証ディレクトリがあれば、その HOME / CURSOR_CONFIG_DIR が優先される。
        let error = list_acp(vec![bin], subscription(dir.path()), "cursor", false, &env)
            .await
            .unwrap_err();
        assert_eq!(error, CliListFailure::Failed);
    }

    #[tokio::test]
    async fn antigravity_reads_tab_separated_lines() {
        let dir = tempfile::tempdir().unwrap();
        let bin = script(
            dir.path(),
            "agy",
            "[ \"$1\" = models ] || exit 3\nprintf 'Fetching available models...\\ngemini-4-hydrogen-high\\tGemini 4 Hydrogen (High)\\n'",
        );
        let models = list_acp(vec![bin], subscription(dir.path()), "agy", false, &[])
            .await
            .unwrap();
        assert_eq!(models[0].id, "gemini-4-hydrogen-high");
    }

    #[tokio::test]
    async fn failures_are_classified_without_leaking_output() {
        let dir = tempfile::tempdir().unwrap();
        let failing = script(dir.path(), "bad", "echo secret-token >&2; exit 1");
        let error = list_acp(
            vec![failing],
            subscription(dir.path()),
            "cursor",
            false,
            &[],
        )
        .await
        .unwrap_err();
        assert_eq!(error, CliListFailure::Failed);
        assert!(!error.message().contains("secret"));
        let empty = script(dir.path(), "empty", "echo 'Error: not logged in'");
        assert_eq!(
            list_acp(vec![empty], subscription(dir.path()), "cursor", false, &[])
                .await
                .unwrap_err(),
            CliListFailure::Failed
        );
        let missing = list_acp(
            vec!["/nonexistent/agent".into()],
            subscription(dir.path()),
            "cursor",
            false,
            &[],
        )
        .await
        .unwrap_err();
        assert_eq!(missing, CliListFailure::Unavailable);
    }

    #[tokio::test]
    async fn codex_speaks_app_server_model_list() {
        let dir = tempfile::tempdir().unwrap();
        // initialize → initialized → model/list の順に答える最小の app-server。
        let bin = script(
            dir.path(),
            "codex",
            "[ \"$1\" = app-server ] && [ -n \"$CODEX_HOME\" ] || exit 3\nread l\necho '{\"id\":1,\"result\":{}}'\nread l\nread l\necho '{\"id\":2,\"result\":{\"data\":[{\"id\":\"gpt-6.3-astra\",\"displayName\":\"GPT-6.3-Astra\",\"hidden\":false},{\"id\":\"gpt-hidden\",\"hidden\":true}],\"nextCursor\":null}}'\nsleep 1",
        );
        let models = list_codex(&bin, &subscription(dir.path()), false)
            .await
            .unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "gpt-6.3-astra");
    }

    #[tokio::test]
    async fn claude_reads_models_from_the_initialize_response() {
        let dir = tempfile::tempdir().unwrap();
        let bin = script(
            dir.path(),
            "claude",
            "[ -n \"$CLAUDE_CONFIG_DIR\" ] || exit 3\n[ \"$*\" = \"--output-format stream-json --input-format stream-json --verbose --setting-sources  --strict-mcp-config\" ] || exit 4\nread l\necho '{\"type\":\"system\"}'\necho '{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"init\",\"response\":{\"models\":[{\"value\":\"default\",\"resolvedModel\":\"claude-opus-5-5\"},{\"value\":\"opus\",\"resolvedModel\":\"claude-opus-5-5\",\"displayName\":\"Opus 5.5\"}]}}}'\nsleep 1",
        );
        let models = list_claude(&bin, &subscription(dir.path()), false)
            .await
            .unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "claude-opus-5-5");
    }

    #[test]
    fn only_host_subscription_connections_of_known_clis_are_listable() {
        let mut connection: Connection = serde_json::from_value(json!({
            "driver":"codex","provider":"codex","on":"local","auth":{"kind":"subscription"}
        }))
        .unwrap();
        assert!(lists_models(&connection));
        connection.on = Placement::Child("win".into());
        assert!(!lists_models(&connection));
        let api: Connection = serde_json::from_value(json!({
            "driver":"claude","provider":"claude","on":"local","auth":{"kind":"api_key","env":"K"}
        }))
        .unwrap();
        assert!(!lists_models(&api));
        let unknown: Connection = serde_json::from_value(json!({
            "driver":"acp","provider":"mystery","on":"local","auth":{"kind":"subscription"}
        }))
        .unwrap();
        assert!(!lists_models(&unknown));
    }
}
