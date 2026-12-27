//! Get started から、この機械に AI の CLI を入れる。同梱の宣言にある、提供元の公式インストーラーだけを動かす。
use crate::work_gauge::WorkGuard;
use kotoyose_protocol::OfficialInstaller;
use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};

/// CLI は大きいので、遅い回線でも終わる長さ。
const LIMIT: Duration = Duration::from_secs(15 * 60);
const OUTPUT_TAIL: usize = 2 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Install {
    Running,
    /// 終わりの出力か、始められなかった理由。
    Failed(String),
}

/// 動いているものと、最後の失敗 (メモリだけ)。成功は、CLI が見つかることで分かるので残さない。
#[derive(Default)]
pub(crate) struct CliInstalls(Mutex<BTreeMap<&'static str, Install>>);

impl CliInstalls {
    pub(crate) fn get(&self, provider: &str) -> Option<Install> {
        self.0.lock().unwrap().get(provider).cloned()
    }

    /// `run` を裏で動かす。同じものが動いていれば始めず、`false` を返す。`_work` は、終わるまで Host の更新を待たせる。
    pub(crate) fn start(
        self: &Arc<Self>,
        provider: &'static str,
        _work: WorkGuard,
        run: impl Future<Output = Result<(), String>> + Send + 'static,
    ) -> bool {
        {
            let mut installs = self.0.lock().unwrap();
            if installs.get(provider) == Some(&Install::Running) {
                return false;
            }
            installs.insert(provider, Install::Running);
        }
        let installs = self.clone();
        tokio::spawn(async move {
            let _work = _work;
            // panic でも、動いている印を残さない。
            let result = tokio::spawn(run)
                .await
                .unwrap_or_else(|_| Err("The installer stopped unexpectedly.".into()));
            let mut installs = installs.0.lock().unwrap();
            match result {
                Ok(()) => installs.remove(provider),
                Err(reason) => {
                    tracing::warn!(provider, "the CLI was not installed");
                    installs.insert(provider, Install::Failed(reason))
                }
            };
        });
        true
    }
}

/// 公式インストーラーを動かし、`found` で CLI が使えるようになったのを確かめる。
pub(crate) async fn install(
    official: OfficialInstaller,
    found: impl Fn() -> bool + Send,
) -> Result<(), String> {
    let (status, output) = kotoyose_runtime::official_installer::run(&official, LIMIT)
        .await
        .map_err(|error| error.to_string())?;
    if status.success() && found() {
        return Ok(());
    }
    let output = kotoyose_runtime::redact::redact(output.trim(), &[]);
    let tail = &output[output.ceil_char_boundary(output.len().saturating_sub(OUTPUT_TAIL))..];
    Err(if status.success() {
        format!(
            "The installer finished, but Kotoyose cannot find {}. Restart Kotoyose, then check again.\n{tail}",
            official.binary_name
        )
    } else {
        format!("The installer failed ({status}).\n{tail}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::work_gauge::WorkGauge;

    async fn settled(installs: &CliInstalls, work: &WorkGauge) {
        for _ in 0..200 {
            if installs.get("codex") != Some(Install::Running) && work.count() == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("still running");
    }

    #[tokio::test]
    async fn one_install_runs_at_a_time_and_holds_back_a_host_update() {
        let (installs, work) = (Arc::new(CliInstalls::default()), WorkGauge::default());
        let (finish, wait) = tokio::sync::oneshot::channel::<()>();
        assert!(installs.start("codex", work.enter().unwrap(), async {
            wait.await.map_err(|error| error.to_string())
        }));
        assert_eq!(installs.get("codex"), Some(Install::Running));
        assert_eq!(work.count(), 1);
        assert!(!installs.start("codex", work.enter().unwrap(), async { Ok(()) }));
        assert_eq!(installs.get("claude"), None);
        finish.send(()).unwrap();
        settled(&installs, &work).await;
        assert_eq!(installs.get("codex"), None);
    }

    #[tokio::test]
    async fn a_failure_is_kept_until_the_next_try() {
        let (installs, work) = (Arc::new(CliInstalls::default()), WorkGauge::default());
        installs.start("codex", work.enter().unwrap(), async {
            Err("no network".into())
        });
        settled(&installs, &work).await;
        assert_eq!(
            installs.get("codex"),
            Some(Install::Failed("no network".into()))
        );
        installs.start("codex", work.enter().unwrap(), async {
            panic!("installer bug")
        });
        settled(&installs, &work).await;
        assert!(matches!(installs.get("codex"), Some(Install::Failed(_))));
        installs.start("codex", work.enter().unwrap(), async { Ok(()) });
        settled(&installs, &work).await;
        assert_eq!(installs.get("codex"), None);
    }
}
