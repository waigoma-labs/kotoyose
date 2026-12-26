//! Host が GitHub Release から Child 更新パッケージを取り込み、公開レイアウトに置く。
//!
//! 信頼モデルは手動公開と同じ。Host が sha256 を検証して公開し、Child は mTLS の Child 回線だけで
//! 受け取る。取り込むのは Host 自身のバージョンだけで、Host と Child の版を揃える。
mod publish;
mod source;
#[cfg(test)]
mod tests;

use crate::child_update::{MAX_SIZE, Offer, PLATFORMS, Publication, package_name};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use source::Source;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

pub(crate) const DEFAULT_REPO: &str = "waigoma-labs/kotoyose";
const RETRY_SECONDS: [u64; 4] = [60, 300, 1800, 3600];
/// 資産がまだ Release に無いだけのときに再確認する回数 (1 分、5 分、30 分)。
const WAITING_RECHECKS: usize = 3;
const CHECKSUM_CAP: u64 = 4096;
const OFFER_CAP: u64 = 1024;

/// 取り込みの失敗。画面に出すので、URL などを含まない固定文にする。
#[derive(Debug, thiserror::Error)]
pub(crate) enum FetchError {
    #[error("Could not reach the release server.")]
    Network,
    #[error("The release was not found.")]
    NotFound,
    #[error("The release server is rate limiting requests.")]
    RateLimited,
    #[error("The release server answered with status {0}.")]
    Status(u16),
    #[error("Not in the release yet.")]
    NotInRelease,
    #[error("The release metadata is invalid.")]
    Invalid,
    #[error("The package is larger than the allowed size.")]
    TooLarge,
    #[error("The package does not match its checksum.")]
    Digest,
    #[error("{0}")]
    Rejected(&'static str),
    #[error("Could not write the package to disk.")]
    Io,
    #[error("Publishing child updates is not supported on this platform.")]
    #[cfg_attr(unix, allow(dead_code))]
    Unsupported,
}

/// 取り込みが実行中。
#[derive(Debug)]
pub(crate) struct Busy;

#[derive(Default)]
struct Inner {
    running: bool,
    attempts: HashMap<&'static str, Attempt>,
}

#[derive(Default, Clone)]
struct Attempt {
    at: Option<DateTime<Utc>>,
    error: Option<String>,
}

/// 1 回の取り込みの結果。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pass {
    Done,
    /// 失敗はないが、資産がまだ Release に無いプラットフォームがある。
    Waiting,
    Failed,
}

enum Step {
    Published,
    /// 取得中により新しい版が公開された。
    Newer,
    Absent,
}

/// 公開状態と Host のバージョンの関係。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Standing {
    Current,
    Older,
    Missing,
    Newer,
}

impl Standing {
    fn name(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Older => "older",
            Self::Missing => "missing",
            Self::Newer => "newer",
        }
    }
}

pub(crate) struct ChildUpdateFetch {
    source: Source,
    repo: String,
    version: semver::Version,
    auto: bool,
    max_size: u64,
    retry: Vec<Duration>,
    state: Mutex<Inner>,
}

/// `KOTOYOSE_CHILD_UPDATES_FETCH` と `KOTOYOSE_RELEASE_REPO` の解釈。
fn settings(fetch: Option<&str>, repo: Option<&str>) -> (bool, String) {
    let auto = !fetch.is_some_and(|v| v.trim().eq_ignore_ascii_case("off"));
    let repo = repo.map(str::trim).filter(|r| !r.is_empty()).map_or_else(
        || DEFAULT_REPO.to_owned(),
        |repo| {
            if valid_repo(repo) {
                repo.to_owned()
            } else {
                tracing::warn!("invalid KOTOYOSE_RELEASE_REPO; using the default repository");
                DEFAULT_REPO.to_owned()
            }
        },
    );
    (auto, repo)
}

fn valid_repo(repo: &str) -> bool {
    let part = |s: &str| {
        !s.is_empty()
            && !matches!(s, "." | "..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    repo.split_once('/')
        .is_some_and(|(owner, name)| part(owner) && part(name))
}

/// Host と同じ版の Child を入れる 1 行の、スクリプトの場所と版。
/// スクリプトは既定のリポジトリから取るので、別の取得元を指定した Host では出さない。
pub(crate) fn installer() -> Option<serde_json::Value> {
    let (_, repo) = settings(None, std::env::var("KOTOYOSE_RELEASE_REPO").ok().as_deref());
    let version = env!("CARGO_PKG_VERSION");
    (repo == DEFAULT_REPO).then(|| {
        serde_json::json!({
            "url": format!("https://raw.githubusercontent.com/{repo}/v{version}/scripts/get.sh"),
            "version": version,
        })
    })
}

impl ChildUpdateFetch {
    pub(crate) fn from_env() -> Self {
        let (auto, repo) = settings(
            std::env::var("KOTOYOSE_CHILD_UPDATES_FETCH")
                .ok()
                .as_deref(),
            std::env::var("KOTOYOSE_RELEASE_REPO").ok().as_deref(),
        );
        Self::new(
            Source::github(),
            repo,
            semver::Version::parse(env!("CARGO_PKG_VERSION")).expect("workspace version"),
            auto,
        )
    }

    fn new(source: Source, repo: String, version: semver::Version, auto: bool) -> Self {
        Self {
            source,
            repo,
            version,
            auto,
            max_size: MAX_SIZE,
            retry: RETRY_SECONDS.map(Duration::from_secs).into(),
            state: Mutex::default(),
        }
    }

    async fn standing(&self, dir: &Path, platform: &str) -> (Standing, Option<String>) {
        let Some(publication) = Publication::current(dir, platform).await else {
            return (Standing::Missing, None);
        };
        let published = publication.offer.version;
        let standing = match semver::Version::parse(&published) {
            Ok(v) if v == self.version => Standing::Current,
            Ok(v) if v < self.version => Standing::Older,
            Ok(_) => Standing::Newer,
            Err(_) => Standing::Missing,
        };
        (standing, Some(published))
    }

    /// 管理 API の状態。
    pub(crate) async fn view(&self, dir: &Path) -> Value {
        let (attempts, running) = {
            let state = self.state.lock().unwrap();
            (state.attempts.clone(), state.running)
        };
        let mut platforms = Vec::new();
        for platform in PLATFORMS {
            let (standing, published) = self.standing(dir, platform).await;
            let attempt = attempts.get(platform).cloned().unwrap_or_default();
            platforms.push(json!({
                "platform": platform,
                "published_version": published,
                "status": standing.name(),
                "last_attempt_at": attempt.at,
                "last_error": attempt.error,
            }));
        }
        json!({
            "host_version": self.version.to_string(),
            "auto_fetch": self.auto_enabled(),
            "running": running,
            "platforms": platforms,
        })
    }

    /// 自動取り込みが実際に動く設定か。Console はこれだけを「自動」と表示する。
    fn auto_enabled(&self) -> bool {
        self.auto && cfg!(unix)
    }

    fn acquire(self: &Arc<Self>) -> Option<RunGuard> {
        let mut state = self.state.lock().unwrap();
        if state.running {
            return None;
        }
        state.running = true;
        Some(RunGuard(self.clone()))
    }

    /// 手動の取り込みを裏で始める。実行中なら `Busy`。
    pub(crate) fn start(self: &Arc<Self>, dir: PathBuf) -> Result<(), Busy> {
        let guard = self.acquire().ok_or(Busy)?;
        let this = self.clone();
        tokio::spawn(async move {
            this.run(&dir).await;
            drop(guard);
        });
        Ok(())
    }

    /// 起動時の自動取り込み。完了するまで間隔を広げて再試行する。無効なら何もしない。
    pub(crate) fn spawn_auto(
        self: &Arc<Self>,
        dir: PathBuf,
    ) -> Option<tokio::task::JoinHandle<()>> {
        if !self.auto_enabled() {
            return None;
        }
        let this = self.clone();
        Some(tokio::spawn(async move {
            let mut step = 0;
            loop {
                let Some(guard) = this.acquire() else {
                    // 手動の取り込みが実行中。間隔の段階は進めず、短く待ち直す。
                    tokio::time::sleep(this.retry[0]).await;
                    continue;
                };
                let pass = this.run(&dir).await;
                drop(guard);
                match pass {
                    Pass::Done => break,
                    // 資産の遅れは有限回だけ待つ。以後は再起動かボタンまで止める。
                    Pass::Waiting if step >= WAITING_RECHECKS => break,
                    _ => {}
                }
                let delay = this.retry[step.min(this.retry.len() - 1)];
                step += 1;
                tokio::time::sleep(delay).await;
            }
        }))
    }

    fn record(&self, platform: &'static str, error: Option<&FetchError>) {
        self.state.lock().unwrap().attempts.insert(
            platform,
            Attempt {
                at: Some(Utc::now()),
                error: error.map(ToString::to_string),
            },
        );
    }

    /// 足りない公開を 1 回取り込む。
    async fn run(&self, dir: &Path) -> Pass {
        let mut needed = Vec::new();
        for platform in PLATFORMS {
            if matches!(
                self.standing(dir, platform).await.0,
                Standing::Missing | Standing::Older
            ) {
                needed.push(platform);
            }
        }
        if needed.is_empty() {
            return Pass::Done;
        }
        let version = self.version.to_string();
        let release = match self.source.release(&self.repo, &version).await {
            Ok(release) => release,
            Err(error) => {
                tracing::warn!(%error, "child update release lookup failed");
                for platform in needed {
                    self.record(platform, Some(&error));
                }
                return Pass::Failed;
            }
        };
        let mut commit = None;
        let mut pass = Pass::Done;
        for platform in needed {
            match self
                .fetch_platform(dir, platform, &release, &mut commit)
                .await
            {
                Ok(Step::Published) => {
                    tracing::info!(platform, version = %version, "child update published");
                    self.record(platform, None);
                }
                Ok(Step::Newer) => self.record(platform, None),
                Ok(Step::Absent) => {
                    self.record(platform, Some(&FetchError::NotInRelease));
                    if pass == Pass::Done {
                        pass = Pass::Waiting;
                    }
                }
                Err(error) => {
                    tracing::warn!(platform, %error, "child update fetch failed");
                    self.record(platform, Some(&error));
                    pass = Pass::Failed;
                }
            }
        }
        pass
    }

    async fn fetch_platform(
        &self,
        dir: &Path,
        platform: &str,
        release: &source::Release,
        commit: &mut Option<String>,
    ) -> Result<Step, FetchError> {
        let version = self.version.to_string();
        let name = package_name(platform, &version);
        let find = |wanted: &str| release.assets.iter().find(|a| a.name == wanted);
        let Some(package) = find(&name) else {
            return Ok(Step::Absent);
        };
        if package.size > self.max_size {
            return Err(FetchError::TooLarge);
        }
        let checksum = find(&format!("{name}.sha256"))
            .ok_or(FetchError::Rejected("The checksum asset is missing."))?;
        let url = |asset: &source::Asset| self.source.asset_url(&self.repo, &version, asset);
        let expected = parse_checksum(&self.source.bytes(url(checksum)?, CHECKSUM_CAP).await?)?;
        let declared = match find(&format!("{name}.json")) {
            Some(asset) => {
                let raw = self.source.bytes(url(asset)?, OFFER_CAP).await?;
                let offer: Offer = serde_json::from_slice(&raw)
                    .map_err(|_| FetchError::Rejected("The offer asset is invalid."))?;
                offer
                    .validate()
                    .map_err(|_| FetchError::Rejected("The offer asset is invalid."))?;
                if offer.version != version {
                    return Err(FetchError::Rejected(
                        "The offer is for a different version.",
                    ));
                }
                if offer.sha256 != expected {
                    return Err(FetchError::Rejected(
                        "The offer does not match the checksum.",
                    ));
                }
                Some(offer)
            }
            None => None,
        };

        let platform_dir = dir.join(platform);
        let snapshot = Snapshot(
            blocking({
                let platform_dir = platform_dir.clone();
                move || publish::new_snapshot(&platform_dir)
            })
            .await?,
        );
        let part = snapshot.0.join(format!("{name}.part"));
        let (digest, size) = self
            .source
            .download(url(package)?, &part, self.max_size)
            .await?;
        if digest != expected {
            return Err(FetchError::Digest);
        }
        if (package.size != 0 && package.size != size)
            || declared.as_ref().is_some_and(|o| o.size != size)
        {
            return Err(FetchError::Rejected("The package size does not match."));
        }
        let offer = match declared {
            Some(offer) => offer,
            None => {
                if commit.is_none() {
                    *commit = Some(self.source.commit_sha(&self.repo, &version).await?);
                }
                let offer = Offer {
                    version: version.clone(),
                    build_id: commit.clone().unwrap_or_default(),
                    sha256: digest,
                    size,
                };
                offer
                    .validate()
                    .map_err(|_| FetchError::Rejected("The offer could not be built."))?;
                offer
            }
        };
        let finalize = {
            let snapshot = snapshot.0.clone();
            move || -> std::io::Result<()> {
                std::fs::rename(
                    snapshot.join(format!("{}.part", name)),
                    snapshot.join(&name),
                )?;
                let mut text = serde_json::to_string(&offer).map_err(std::io::Error::other)?;
                text.push('\n');
                std::fs::write(snapshot.join("offer.json"), text)
            }
        };
        tokio::task::spawn_blocking(finalize)
            .await
            .map_err(|_| FetchError::Io)?
            .map_err(|error| {
                tracing::warn!(%error, "child update snapshot could not be finalized");
                FetchError::Io
            })?;

        // 取得中に別の経路でより新しい版が公開されたら、下げない。
        if matches!(self.standing(dir, platform).await.0, Standing::Newer) {
            return Ok(Step::Newer);
        }
        let path = snapshot.0.clone();
        blocking(move || publish::publish(&path)).await?;
        snapshot.keep();
        Ok(Step::Published)
    }
}

fn parse_checksum(raw: &[u8]) -> Result<String, FetchError> {
    raw.split(u8::is_ascii_whitespace)
        .find(|token| !token.is_empty())
        .filter(|token| {
            token.len() == 64
                && token
                    .iter()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
        })
        .map(|token| String::from_utf8_lossy(token).into_owned())
        .ok_or(FetchError::Rejected("The checksum asset is invalid."))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, FetchError> + Send + 'static,
) -> Result<T, FetchError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| FetchError::Io)?
}

/// 作りかけの snapshot。公開に成功するまでは、失敗でもパニックでも消す。
struct Snapshot(PathBuf);

impl Snapshot {
    fn keep(mut self) {
        self.0 = PathBuf::new();
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

struct RunGuard(Arc<ChildUpdateFetch>);

impl Drop for RunGuard {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().running = false;
    }
}
