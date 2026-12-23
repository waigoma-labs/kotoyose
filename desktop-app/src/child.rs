//! 同じ機械の Kotoyose Child の設定画面を、窓の中で開くための部分。
//!
//! 動いている Child は状態フォルダの `instance.endpoint` に、loopback の UDP の port と鍵を書く。鍵の HMAC で
//! `open-url` を頼むと、1 回だけ使える code の付いた設定画面の URL が返る (`child-app/src/instance.rs`、`ui`
//! コマンドと同じ道)。Child が動いていなければ、隣に入っている本体を起動して待つ。

use std::{
    fs, io,
    net::{Ipv4Addr, UdpSocket},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use ring::hmac;
use serde::Deserialize;
use url::{Host, Url};

/// 画面を出さずに常駐する Child の本体。デスクトップの本体と同じ `bin` に入る (`setup.nsi`)。
pub const BACKGROUND_FILE: &str = "kotoyose-child-background.exe";
const ENDPOINT_FILE: &str = "instance.endpoint";
/// 設定画面の server の起動を待つので、Child 側の返事の上限 (2 秒) より長くする。
const REPLY_TIMEOUT: Duration = Duration::from_millis(2500);
/// 起動した Child が返事をするまで待つ長さ。
const START_TIMEOUT: Duration = Duration::from_secs(20);
const RETRY: Duration = Duration::from_millis(250);
const TAG: usize = 32;
const MAX_REPLY: usize = 1024;

#[derive(Deserialize)]
struct Endpoint {
    port: u16,
    key: [u8; 32],
}

/// 開けなかった理由。ログと、ページの表示に使う。
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("Kotoyose Child is not installed next to this app")]
    NotInstalled,
    #[error("Kotoyose Child could not be started")]
    Start(#[source] io::Error),
    #[error("Kotoyose Child did not answer in time")]
    NoAnswer,
}

/// 窓が読み込んでよい Child の設定画面。受け取った URL の origin だけを指す。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildPage {
    base: Url,
}

impl ChildPage {
    /// Child が返した `http://127.0.0.1:<port>/#<code>` だけを受け付ける。
    pub fn parse(url: &str) -> Option<Self> {
        let mut url = Url::parse(url).ok()?;
        let expected = url.scheme() == "http"
            && url.host() == Some(Host::Ipv4(Ipv4Addr::LOCALHOST))
            && url.port().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_some_and(|code| !code.is_empty());
        if !expected {
            return None;
        }
        url.set_fragment(None);
        Some(Self { base: url })
    }

    /// この設定画面の中のページか。ほかの port (別のアプリ) は通さない。
    pub fn is_page(&self, target: &str) -> bool {
        Url::parse(target).is_ok_and(|url| {
            url.username().is_empty()
                && url.password().is_none()
                && url.origin() == self.base.origin()
        })
    }
}

/// デスクトップの本体 `app` の隣にある Child の本体。
pub fn background_for(app: &Path) -> Option<PathBuf> {
    Some(app.parent()?.join(BACKGROUND_FILE)).filter(|exe| exe.is_file())
}

/// 設定画面の URL を受け取る。返事が無ければ `start` で Child を起動し、返事があるまで待つ。
/// 動いている Child をもう 1 つ起動しても、2 つ目は何もせずに終わる。時間がかかるので、窓のスレッドで呼ばない。
pub fn open(
    home: &Path,
    start: impl FnOnce() -> Result<(), OpenError>,
) -> Result<String, OpenError> {
    open_within(home, start, REPLY_TIMEOUT, START_TIMEOUT)
}

fn open_within(
    home: &Path,
    start: impl FnOnce() -> Result<(), OpenError>,
    reply: Duration,
    limit: Duration,
) -> Result<String, OpenError> {
    if let Some(url) = request_url(home, reply) {
        return Ok(url);
    }
    start()?;
    let deadline = Instant::now() + limit;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(OpenError::NoAnswer);
        }
        if let Some(url) = request_url(home, reply.min(left)) {
            return Ok(url);
        }
        std::thread::sleep(RETRY.min(left));
    }
}

/// 起動。設定画面はこの窓で開くので、Child にはブラウザを開かせない。
pub fn start(background: Option<&Path>) -> Result<(), OpenError> {
    let background = background.ok_or(OpenError::NotInstalled)?;
    std::process::Command::new(background)
        .spawn()
        .map(drop)
        .map_err(OpenError::Start)
}

/// 動いている Child に URL を頼む。動いていない・古い記録・鍵の合わない返事は `None`。
fn request_url(home: &Path, timeout: Duration) -> Option<String> {
    let endpoint: Endpoint =
        serde_json::from_slice(&fs::read(home.join(ENDPOINT_FILE)).ok()?).ok()?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, &endpoint.key);
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
    socket.connect((Ipv4Addr::LOCALHOST, endpoint.port)).ok()?;
    socket
        .set_read_timeout(Some(timeout.max(Duration::from_millis(1))))
        .ok()?;
    socket.send(hmac::sign(&key, b"open-url").as_ref()).ok()?;
    let mut buffer = [0; MAX_REPLY];
    let size = socket.recv(&mut buffer).ok()?;
    let (tag, url) = buffer[..size].split_at_checked(TAG)?;
    hmac::verify(&key, &[b"url:", url].concat(), tag).ok()?;
    let url = String::from_utf8(url.to_vec()).ok()?;
    ChildPage::parse(&url).is_some().then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "http://127.0.0.1:4321/#code";

    /// Child の代わりに、1 回だけ `url` を返す。
    fn child(home: &Path, url: &'static str, reply_key: [u8; 32]) -> std::thread::JoinHandle<()> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let key = [7u8; 32];
        let endpoint =
            serde_json::json!({ "port": socket.local_addr().unwrap().port(), "key": key });
        fs::write(home.join(ENDPOINT_FILE), endpoint.to_string()).unwrap();
        std::thread::spawn(move || {
            let mut buffer = [0; 64];
            let (size, from) = socket.recv_from(&mut buffer).unwrap();
            let asked = hmac::Key::new(hmac::HMAC_SHA256, &key);
            hmac::verify(&asked, b"open-url", &buffer[..size]).unwrap();
            let signer = hmac::Key::new(hmac::HMAC_SHA256, &reply_key);
            let tag = hmac::sign(&signer, &[b"url:", url.as_bytes()].concat());
            socket
                .send_to(&[tag.as_ref(), url.as_bytes()].concat(), from)
                .unwrap();
        })
    }

    #[test]
    fn a_running_child_answers_and_is_not_started_again() {
        let home = tempfile::tempdir().unwrap();
        let running = child(home.path(), URL, [7; 32]);
        let url = open(home.path(), || panic!("must not start")).unwrap();
        assert_eq!(url, URL);
        running.join().unwrap();
    }

    #[test]
    fn a_stopped_child_is_started_and_waited_for() {
        let home = tempfile::tempdir().unwrap();
        let mut started = None;
        let url = open(home.path(), || {
            started = Some(child(home.path(), URL, [7; 32]));
            Ok(())
        });
        assert_eq!(url.unwrap(), URL);
        started.unwrap().join().unwrap();
    }

    #[test]
    fn a_reply_with_another_key_or_another_address_is_not_used() {
        for (url, key) in [(URL, [8; 32]), ("http://192.0.2.1:4321/#code", [7; 32])] {
            let home = tempfile::tempdir().unwrap();
            let running = child(home.path(), url, key);
            assert_eq!(request_url(home.path(), Duration::from_secs(5)), None);
            running.join().unwrap();
        }
    }

    #[test]
    fn a_missing_or_silent_child_ends_with_a_reason() {
        let home = tempfile::tempdir().unwrap();
        assert!(matches!(
            open(home.path(), || start(None)),
            Err(OpenError::NotInstalled)
        ));
        let short = Duration::from_millis(20);
        assert!(matches!(
            open_within(home.path(), || Ok(()), short, short),
            Err(OpenError::NoAnswer)
        ));
    }

    #[test]
    fn only_the_loopback_page_with_a_code_is_a_child_page() {
        let page = ChildPage::parse(URL).unwrap();
        assert!(page.is_page("http://127.0.0.1:4321/"));
        assert!(page.is_page("http://127.0.0.1:4321/#x"));
        for other in [
            "http://127.0.0.1:4322/",
            "https://127.0.0.1:4321/",
            "http://localhost:4321/",
            "http://user@127.0.0.1:4321/",
            "about:blank",
        ] {
            assert!(!page.is_page(other), "{other}");
        }
        for bad in [
            "http://127.0.0.1:4321/",
            "http://127.0.0.1/#code",
            "https://127.0.0.1:4321/#code",
            "http://localhost:4321/#code",
            "http://127.0.0.1:4321/x#code",
            "http://127.0.0.1:4321/?a=1#code",
            "http://example.com:4321/#code",
        ] {
            assert_eq!(ChildPage::parse(bad), None, "{bad}");
        }
    }
}
