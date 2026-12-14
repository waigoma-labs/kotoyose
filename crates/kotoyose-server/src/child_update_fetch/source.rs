//! GitHub Release からの匿名取得。トークンは送らず、サイズと宛先を制限する。
use super::FetchError;
use serde::{Deserialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};
use tokio::io::AsyncWriteExt;
use url::Url;

const USER_AGENT: &str = "kotoyose-host";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const API_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_REDIRECTS: usize = 5;
/// コミット API の応答は変更ファイル一覧を含むため、メタデータより大きく取る。
const COMMIT_BODY_CAP: u64 = 16 * 1024 * 1024;
const META_BODY_CAP: u64 = 4 * 1024 * 1024;

#[derive(Debug, Deserialize)]
pub(super) struct Release {
    pub tag_name: String,
    pub assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
pub(super) struct Asset {
    pub name: String,
    #[serde(rename = "browser_download_url")]
    pub url: String,
    #[serde(default)]
    pub size: u64,
}

pub(super) struct Source {
    client: reqwest::Client,
    api: Url,
    download_base: String,
}

fn github_host(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str().is_some_and(|host| {
            matches!(host, "github.com" | "api.github.com")
                || host.ends_with(".githubusercontent.com")
        })
}

impl Source {
    /// 公開 GitHub。リダイレクト先も GitHub の配布ホストに限る。
    pub fn github() -> Self {
        Self::build(
            Url::parse("https://api.github.com/").unwrap(),
            "https://github.com".into(),
            None,
        )
    }

    /// 試験用。接続先とリダイレクト先を `origin` の http に限る。
    #[cfg(test)]
    pub fn loopback(origin: &Url) -> Self {
        let base = origin.as_str().trim_end_matches('/').to_owned();
        Self::build(
            origin.join("/api/").unwrap(),
            base,
            Some((
                origin.host_str().unwrap().to_owned(),
                origin.port().unwrap(),
            )),
        )
    }

    fn build(api: Url, download_base: String, local: Option<(String, u16)>) -> Self {
        let policy = reqwest::redirect::Policy::custom(move |attempt| {
            let url = attempt.url();
            let allowed = match &local {
                Some((host, port)) => {
                    url.scheme() == "http"
                        && url.host_str() == Some(host.as_str())
                        && url.port() == Some(*port)
                }
                None => github_host(url),
            };
            if attempt.previous().len() >= MAX_REDIRECTS || !allowed {
                attempt.error("redirect refused")
            } else {
                attempt.follow()
            }
        });
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .no_proxy()
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(policy)
            .build()
            .expect("static client configuration");
        Self {
            client,
            api,
            download_base,
        }
    }

    pub async fn release(&self, repo: &str, version: &str) -> Result<Release, FetchError> {
        let url = self.endpoint(&format!("repos/{repo}/releases/tags/v{version}"))?;
        let release: Release = self.json(url, META_BODY_CAP).await?;
        if release.tag_name != format!("v{version}") {
            return Err(FetchError::Invalid);
        }
        Ok(release)
    }

    /// タグが指すコミットの 40 桁 SHA。
    pub async fn commit_sha(&self, repo: &str, version: &str) -> Result<String, FetchError> {
        #[derive(Deserialize)]
        struct Commit {
            sha: String,
        }
        let url = self.endpoint(&format!("repos/{repo}/commits/v{version}"))?;
        let commit: Commit = self.json(url, COMMIT_BODY_CAP).await?;
        if commit.sha.len() == 40
            && commit
                .sha
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            Ok(commit.sha)
        } else {
            Err(FetchError::Invalid)
        }
    }

    /// 資産の URL がこのリリースの配布先であることを確かめてから返す。
    pub fn asset_url(&self, repo: &str, version: &str, asset: &Asset) -> Result<Url, FetchError> {
        let prefix = format!(
            "{}/{repo}/releases/download/v{version}/",
            self.download_base
        );
        let url = Url::parse(&asset.url).map_err(|_| FetchError::Invalid)?;
        if url.as_str().starts_with(&prefix) && url.fragment().is_none() {
            Ok(url)
        } else {
            Err(FetchError::Invalid)
        }
    }

    fn endpoint(&self, path: &str) -> Result<Url, FetchError> {
        self.api.join(path).map_err(|_| FetchError::Invalid)
    }

    async fn get(
        &self,
        url: Url,
        accept: &str,
        timeout: Duration,
    ) -> Result<reqwest::Response, FetchError> {
        let response = self
            .client
            .get(url)
            .header(reqwest::header::ACCEPT, accept)
            .timeout(timeout)
            .send()
            .await
            .map_err(|_| FetchError::Network)?;
        let status = response.status();
        match status.as_u16() {
            200..=299 => Ok(response),
            404 => Err(FetchError::NotFound),
            403 | 429 => Err(FetchError::RateLimited),
            code => Err(FetchError::Status(code)),
        }
    }

    pub async fn bytes(&self, url: Url, cap: u64) -> Result<Vec<u8>, FetchError> {
        let mut response = self
            .get(url, "application/octet-stream", API_TIMEOUT)
            .await?;
        read_capped(&mut response, cap).await
    }

    async fn json<T: DeserializeOwned>(&self, url: Url, cap: u64) -> Result<T, FetchError> {
        let mut response = self
            .get(url, "application/vnd.github+json", API_TIMEOUT)
            .await?;
        let body = read_capped(&mut response, cap).await?;
        serde_json::from_slice(&body).map_err(|_| FetchError::Invalid)
    }

    /// `destination` を新規作成して書き、`(sha256 の 16 進, サイズ)` を返す。失敗時はファイルを消す。
    pub async fn download(
        &self,
        url: Url,
        destination: &Path,
        cap: u64,
    ) -> Result<(String, u64), FetchError> {
        let result = self.download_inner(url, destination, cap).await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(destination).await;
        }
        result
    }

    async fn download_inner(
        &self,
        url: Url,
        destination: &Path,
        cap: u64,
    ) -> Result<(String, u64), FetchError> {
        let mut response = self
            .get(url, "application/octet-stream", DOWNLOAD_TIMEOUT)
            .await?;
        if response.content_length().is_some_and(|length| length > cap) {
            return Err(FetchError::TooLarge);
        }
        let io = |error: std::io::Error| {
            tracing::warn!(%error, "child update download write failed");
            FetchError::Io
        };
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(destination)
            .await
            .map_err(io)?;
        let mut hash = Sha256::new();
        let mut written = 0u64;
        while let Some(chunk) = response.chunk().await.map_err(|_| FetchError::Network)? {
            written += chunk.len() as u64;
            if written > cap {
                return Err(FetchError::TooLarge);
            }
            hash.update(&chunk);
            file.write_all(&chunk).await.map_err(io)?;
        }
        file.flush().await.map_err(io)?;
        file.sync_all().await.map_err(io)?;
        Ok((hex::encode(hash.finalize()), written))
    }
}

async fn read_capped(response: &mut reqwest::Response, cap: u64) -> Result<Vec<u8>, FetchError> {
    if response.content_length().is_some_and(|length| length > cap) {
        return Err(FetchError::TooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| FetchError::Network)? {
        if (body.len() + chunk.len()) as u64 > cap {
            return Err(FetchError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
