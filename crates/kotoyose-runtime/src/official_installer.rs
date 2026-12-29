//! 提供元の公式インストーラーを実行する。Child は承認済みの宣言から、Host は同梱の宣言から使う。
use kotoyose_protocol::{InstallerShell, OfficialInstaller};
use std::{
    collections::VecDeque,
    ffi::{OsStr, OsString},
    io,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

const CAPTURE_LIMIT: usize = 64 * 1024;

/// どちらの端の出力を残すか。
#[derive(Clone, Copy)]
pub enum Capture {
    Head,
    Tail,
}

/// シェルの文に埋め込んでも別の意味にならない https の URL だけを通す。
fn validate_url(url: &str) -> io::Result<()> {
    let safe = url
        .strip_prefix("https://")
        .is_some_and(|rest| !rest.is_empty())
        && !url.contains(|ch: char| ch.is_whitespace() || ch.is_control())
        && !url.contains([';', '|', '&', '$', '`', '<', '>', '\\', '\'', '"']);
    safe.then_some(())
        .ok_or_else(|| io::Error::other("unsafe official installer URL"))
}

/// インストーラーに渡す環境変数。Kotoyose の設定と、知られた秘密の名前は除く。
pub fn env() -> impl Iterator<Item = (OsString, OsString)> {
    std::env::vars_os().filter(|(key, _)| env_key_allowed(key))
}

fn env_key_allowed(key: &OsStr) -> bool {
    let key = key.to_string_lossy().to_ascii_uppercase();
    ![
        "KOTOYOSE_",
        "HARNESS_",
        "DATABASE_",
        "POSTGRES_",
        "MEMORY_SERVICE_",
    ]
    .iter()
    .any(|prefix| key.starts_with(prefix))
        && !matches!(
            key.as_str(),
            "ANTHROPIC_API_KEY"
                | "OPENAI_API_KEY"
                | "CLAUDE_CODE_OAUTH_TOKEN"
                | "XAI_API_KEY"
                | "GEMINI_API_KEY"
                | "GOOGLE_API_KEY"
                | "AWS_SECRET_ACCESS_KEY"
                | "AWS_SESSION_TOKEN"
                | "GITHUB_TOKEN"
                | "GH_TOKEN"
        )
}

/// 終了コードと、出力の終わりの部分。出力の秘匿は呼び出し側で行う。
pub async fn run(
    official: &OfficialInstaller,
    deadline: Duration,
) -> io::Result<(ExitStatus, String)> {
    validate_url(&official.url)?;
    let mut command = match official.shell {
        InstallerShell::Powershell if cfg!(windows) => {
            let mut command = Command::new("powershell.exe");
            command.args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "ByPass",
                "-Command",
                &format!(
                    "$ErrorActionPreference='Stop'; irm '{}' | iex",
                    official.url
                ),
            ]);
            command
        }
        InstallerShell::Bash if cfg!(unix) => {
            let mut command = Command::new("bash");
            command.args([
                "-c",
                "set -euo pipefail; curl -fsSL --proto =https --tlsv1.2 -- \"$1\" | bash",
                "_",
                &official.url,
            ]);
            command
        }
        _ => {
            return Err(io::Error::other(
                "official installer shell is unsupported on this platform",
            ));
        }
    };
    command.env_clear().envs(env());
    capture(command, deadline, Capture::Tail).await
}

/// 窓も入力も無しで動かし、stdout と stderr を合わせて返す。
pub async fn capture(
    mut command: Command,
    deadline: Duration,
    mode: Capture,
) -> io::Result<(ExitStatus, String)> {
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("could not start provider process: {error}"),
            )
        })?;
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr = child.stderr.take().expect("stderr is piped");
    timeout(deadline, async {
        let mut output = VecDeque::new();
        let (mut out, mut err) = ([0; 4096], [0; 4096]);
        let (mut stdout_open, mut stderr_open) = (true, true);
        while stdout_open || stderr_open {
            let chunk = tokio::select! {
                n = stdout.read(&mut out), if stdout_open => {
                    let n = n?;
                    stdout_open = n != 0;
                    &out[..n]
                }
                n = stderr.read(&mut err), if stderr_open => {
                    let n = n?;
                    stderr_open = n != 0;
                    &err[..n]
                }
            };
            match mode {
                Capture::Head => output.extend(chunk.iter().take(CAPTURE_LIMIT - output.len())),
                Capture::Tail => {
                    output.drain(..(output.len() + chunk.len()).saturating_sub(CAPTURE_LIMIT));
                    output.extend(chunk);
                }
            }
        }
        let status = child.wait().await?;
        Ok((
            status,
            String::from_utf8_lossy(output.make_contiguous()).into_owned(),
        ))
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "provider process timed out"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installer_url_requires_https_and_refuses_shell_syntax() {
        assert!(validate_url("https://cursor.com/install?win32=true").is_ok());
        for url in [
            "http://example.com/install",
            "https://",
            " HTTPS://example.com",
            "https://example.com/日本 語",
        ] {
            assert!(validate_url(url).is_err(), "{url:?}");
        }
        for ch in [
            ';', '|', '&', '$', '`', '<', '>', '\n', '\r', '\t', '\0', '\\', '\'', '"',
        ] {
            assert!(validate_url(&format!("https://example.com/{ch}install")).is_err());
        }
    }

    #[test]
    fn installer_environment_strips_secrets_and_preserves_os_and_proxy_settings() {
        for secret in [
            "KOTOYOSE_SECRET",
            "harness_token",
            "DATABASE_URL",
            "POSTGRES_PASSWORD",
            "MEMORY_SERVICE_TOKEN",
            "Anthropic_Api_Key",
            "OPENAI_API_KEY",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "XAI_API_KEY",
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
            "GITHUB_TOKEN",
            "GH_TOKEN",
        ] {
            assert!(!env_key_allowed(OsStr::new(secret)), "{secret}");
        }
        for setting in [
            "HTTPS_PROXY",
            "http_proxy",
            "NO_PROXY",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
            "PROCESSOR_ARCHITECTURE",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "PSModulePath",
            "ALLUSERSPROFILE",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "SystemRoot",
            "ComSpec",
            "TEMP",
            "TMP",
            "PATH",
            "HOME",
            "XDG_CONFIG_HOME",
        ] {
            assert!(env_key_allowed(OsStr::new(setting)), "{setting}");
        }
    }
}
