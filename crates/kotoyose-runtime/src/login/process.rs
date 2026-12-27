//! ログインの CLI を動かす形。Windows の Antigravity だけは、端末につながっていないと認証 URL を出さない。
use super::{InteractiveLogin, LoginSpec};
use std::{io, process::ExitStatus};

#[cfg(windows)]
use super::conpty;

pub enum LoginProcess {
    Standard(Box<InteractiveLogin>),
    #[cfg(windows)]
    Terminal(conpty::Terminal),
}

#[cfg(any(windows, test))]
fn needs_windows_terminal(provider: &str) -> bool {
    provider == "antigravity"
}

impl LoginProcess {
    pub fn spawn(
        command: &[String],
        spec: &LoginSpec,
        env: &[(String, String)],
    ) -> io::Result<Self> {
        #[cfg(windows)]
        if needs_windows_terminal(spec.provider) {
            return conpty::Terminal::spawn(command, spec, env).map(Self::Terminal);
        }
        InteractiveLogin::spawn_command(command, spec, env)
            .map(Box::new)
            .map(Self::Standard)
    }

    pub async fn next_output(&mut self) -> Option<String> {
        match self {
            Self::Standard(process) => process.next_output().await,
            #[cfg(windows)]
            Self::Terminal(process) => process.output.recv().await,
        }
    }

    pub async fn submit_code(&mut self, code: &str) -> io::Result<()> {
        match self {
            Self::Standard(process) => process.submit_code(code).await,
            #[cfg(windows)]
            Self::Terminal(process) => process.submit_code(code).await,
        }
    }

    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        match self {
            Self::Standard(process) => process.wait().await,
            #[cfg(windows)]
            Self::Terminal(process) => process.wait().await,
        }
    }

    pub async fn cancel(&mut self) -> io::Result<()> {
        match self {
            Self::Standard(process) => process.cancel().await,
            #[cfg(windows)]
            Self::Terminal(process) => {
                process.stop();
                Ok(())
            }
        }
    }
}

#[cfg(test)]
#[test]
fn only_antigravity_needs_a_windows_terminal() {
    for provider in ["claude", "codex", "grok", "cursor", "antigravity"] {
        assert_eq!(needs_windows_terminal(provider), provider == "antigravity");
    }
}
