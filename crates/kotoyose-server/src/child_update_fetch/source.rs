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
/// SHA 形式のコミット応答は 40 文字だけ。
const SHA_BODY_CAP: u64 = 128;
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

/// リダイレクト先として許す宛先。本番は GitHub の配布ホスト、試験はローカルの同一オリジンだけ。
fn redirect_allowed(local: Option<&(String, u16)>, url: &Url) -> bool {
    match local {
        Some((host, port)) => {
            url.scheme() == "http"
                && url.host_str() == Some(host.as_str())
                && url.port() == Some(*port)
        }
        None => github_host(url),
    }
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
            if attempt.previous().len() >= MAX_REDIRECTS
                || !redirect_allowed(local.as_ref(), attempt.url())
            {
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

    /// タグが指すコミットの 40 桁 SHA。ブランチ名と衝突しないよう `refs/tags/` で明示し、
    /// 注釈付きタグはコミットまで辿られる。
    pub async fn commit_sha(&self, repo: &str, version: &str) -> Result<String, FetchError> {
        let url = self.endpoint(&format!("repos/{repo}/commits/refs/tags/v{version}"))?;
        let mut response = self
            .get(url, "application/vnd.github.sha", API_TIMEOUT)
            .await?;
        let body = read_capped(&mut response, SHA_BODY_CAP).await?;
        let sha = String::from_utf8_lossy(&body).trim().to_owned();
        if sha.len() == 40
            && sha
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            Ok(sha)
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
        // 接頭辞の後ろは資産名 1 つだけ。`..` やエンコードされた区切りは通さない。
        let tail = url.as_str().strip_prefix(&prefix);
        let valid = tail.is_some_and(|tail| {
            tail == asset.name
                && !tail.is_empty()
                && !tail.contains(['/', '\\', '%', '?', '#'])
                && !matches!(tail, "." | "..")
        });
        if valid {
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

#[cfg(test)]
mod policy_tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn asset(name: &str, link: &str) -> Asset {
        Asset {
            name: name.into(),
            url: link.into(),
            size: 0,
        }
    }

    const BASE: &str = "https://github.com/waigoma-labs/kotoyose/releases/download/v2.5.2/";

    #[test]
    fn github_hosts_are_https_and_exact() {
        for ok in [
            "https://github.com/x",
            "https://api.github.com/x",
            "https://objects.githubusercontent.com/x",
            "https://release-assets.githubusercontent.com/x",
        ] {
            assert!(github_host(&url(ok)), "{ok}");
        }
        for bad in [
            "http://github.com/x",
            "https://evil.example/x",
            "https://github.com.evil.example/x",
            "https://evilgithubusercontent.com/x",
            "https://githubusercontent.com.evil.example/x",
            "https://github.com@evil.example/x",
            "ftp://github.com/x",
        ] {
            assert!(!github_host(&url(bad)), "{bad}");
        }
    }

    #[test]
    fn asset_urls_must_be_this_releases_download_folder() {
        let source = Source::github();
        let name = "pkg.tar.gz";
        let check =
            |link: &str| source.asset_url("waigoma-labs/kotoyose", "2.5.2", &asset(name, link));
        assert!(check(&format!("{BASE}{name}")).is_ok());
        for bad in [
            // 別のリポジトリ、バージョン、ホスト、スキーム
            "https://github.com/evil/kotoyose/releases/download/v2.5.2/pkg.tar.gz",
            "https://github.com/waigoma-labs/kotoyose/releases/download/v2.5.1/pkg.tar.gz",
            "https://evil.example/waigoma-labs/kotoyose/releases/download/v2.5.2/pkg.tar.gz",
            "http://github.com/waigoma-labs/kotoyose/releases/download/v2.5.2/pkg.tar.gz",
            "https://github.com@evil.example/waigoma-labs/kotoyose/releases/download/v2.5.2/pkg.tar.gz",
            // フォルダの外へ出す、またはエンコードで隠す
            "https://github.com/waigoma-labs/kotoyose/releases/download/v2.5.2/../v2.5.1/pkg.tar.gz",
            "https://github.com/waigoma-labs/kotoyose/releases/download/v2.5.2/%2e%2e/v2.5.1/pkg.tar.gz",
            "https://github.com/waigoma-labs/kotoyose/releases/download/v2.5.2/%2E%2E%2Fpkg.tar.gz",
            "https://github.com/waigoma-labs/kotoyose/releases/download/v2.5.2/sub/pkg.tar.gz",
            "https://github.com/waigoma-labs/kotoyose/releases/download/v2.5.2/pkg.tar.gz?x=1",
            "https://github.com/waigoma-labs/kotoyose/releases/download/v2.5.2/pkg.tar.gz#frag",
            // 資産名と一致しない
            "https://github.com/waigoma-labs/kotoyose/releases/download/v2.5.2/other.tar.gz",
            "not a url",
        ] {
            assert!(check(bad).is_err(), "{bad}");
        }
        assert!(
            source
                .asset_url(
                    "waigoma-labs/kotoyose",
                    "2.5.2",
                    &asset("..", &format!("{BASE}.."))
                )
                .is_err()
        );
    }

    #[test]
    fn redirects_follow_the_same_policy() {
        assert!(redirect_allowed(
            None,
            &url("https://objects.githubusercontent.com/a")
        ));
        assert!(!redirect_allowed(None, &url("https://evil.example/a")));
        assert!(!redirect_allowed(
            None,
            &url("http://objects.githubusercontent.com/a")
        ));
        let local = ("127.0.0.1".to_owned(), 8080);
        assert!(redirect_allowed(
            Some(&local),
            &url("http://127.0.0.1:8080/a")
        ));
        assert!(!redirect_allowed(
            Some(&local),
            &url("http://127.0.0.1:9/a")
        ));
        assert!(!redirect_allowed(
            Some(&local),
            &url("https://127.0.0.1:8080/a")
        ));
        assert!(!redirect_allowed(
            Some(&local),
            &url("http://evil.example:8080/a")
        ));
    }
}
