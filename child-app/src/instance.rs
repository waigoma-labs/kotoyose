use std::{
    fs::{self, File},
    io,
    net::{Ipv4Addr, UdpSocket},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use ring::hmac;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
};

use crate::{desktop::Request, state};

const RETRY: Duration = Duration::from_millis(100);
const OPEN_TIMEOUT: Duration = Duration::from_secs(3);
const QUIT_TIMEOUT: Duration = Duration::from_secs(15);
// Starting the settings server can take longer than RETRY, so the URL request waits longer.
// Keep it above URL_REPLY_TIMEOUT so a slow reply is not mistaken for an old service.
const URL_TIMEOUT: Duration = Duration::from_millis(2500);
const URL_REPLY_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_URL: usize = 512;
const TAG: usize = 32;

#[derive(Clone, Deserialize, Serialize)]
struct Endpoint {
    port: u16,
    key: [u8; 32],
}

impl Endpoint {
    fn tag(&self, message: &[u8]) -> hmac::Tag {
        hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &self.key), message)
    }

    fn forward(&self, request: &[u8], ack: &[u8]) -> io::Result<bool> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        socket.connect((Ipv4Addr::LOCALHOST, self.port))?;
        socket.set_read_timeout(Some(RETRY))?;
        socket.send(self.tag(request).as_ref())?;
        let mut reply = [0; 33];
        let size = socket.recv(&mut reply)?;
        Ok(bool::from(reply[..size].ct_eq(self.tag(ack).as_ref())))
    }

    /// 実行中のインスタンスに設定画面の URL を問い合わせる。
    /// 応答は HMAC(key, "url:" + url) の後ろに url を続けた形で、検証に失敗したら None。
    fn request_url(&self, timeout: Duration) -> io::Result<Option<String>> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        socket.connect((Ipv4Addr::LOCALHOST, self.port))?;
        socket.set_read_timeout(Some(timeout.max(Duration::from_millis(1))))?;
        socket.send(self.tag(b"open-url").as_ref())?;
        let mut reply = [0; TAG + MAX_URL];
        let size = socket.recv(&mut reply)?;
        Ok(self.verified_url(&reply[..size]))
    }

    fn url_reply(&self, url: &str) -> Option<Vec<u8>> {
        (url.len() <= MAX_URL).then(|| {
            let mut reply = self
                .tag(&[b"url:", url.as_bytes()].concat())
                .as_ref()
                .to_vec();
            reply.extend_from_slice(url.as_bytes());
            reply
        })
    }

    fn verified_url(&self, reply: &[u8]) -> Option<String> {
        let (tag, url) = reply.split_at_checked(TAG)?;
        bool::from(tag.ct_eq(self.tag(&[b"url:", url].concat()).as_ref()))
            .then(|| String::from_utf8(url.to_vec()).ok())
            .flatten()
    }
}

/// 既存インスタンスへの依頼結果。
pub enum Claimed {
    Primary(Primary, Listener),
    /// 既存インスタンスがある。URL は新しい版のインスタンスだけが返す。
    Existing(Option<String>),
}

pub struct Primary {
    path: PathBuf,
    _lock: File,
}

pub struct Listener {
    socket: UdpSocket,
    endpoint: Endpoint,
}

impl Primary {
    fn start(path: PathBuf, lock: File) -> Result<(Self, Listener)> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        socket.set_nonblocking(true)?;
        let mut key = [0; 32];
        getrandom::fill(&mut key).map_err(io::Error::other)?;
        let endpoint = Endpoint {
            port: socket.local_addr()?.port(),
            key,
        };
        state::replace_checked(
            &path,
            &serde_json::to_vec(&endpoint)?,
            state::protect_secret,
            || Ok(()),
        )
        .context("cannot publish instance endpoint")?;
        Ok((Self { path, _lock: lock }, Listener { socket, endpoint }))
    }
}

impl Listener {
    pub fn listen(
        self,
        commands: mpsc::Sender<Request>,
        stop: watch::Sender<bool>,
    ) -> io::Result<JoinHandle<()>> {
        let socket = Arc::new(tokio::net::UdpSocket::from_std(self.socket)?);
        let endpoint = Arc::new(self.endpoint.clone());
        let open = self.endpoint.tag(b"open");
        let open_ack = self.endpoint.tag(b"ack");
        let open_url = self.endpoint.tag(b"open-url");
        let quit = self.endpoint.tag(b"quit");
        let quit_ack = self.endpoint.tag(b"quit-ack");
        Ok(tokio::spawn(async move {
            let mut buf = [0; 33];
            loop {
                match socket.recv_from(&mut buf).await {
                    Ok((size, addr)) => {
                        if bool::from(buf[..size].ct_eq(quit.as_ref())) {
                            stop.send_replace(true);
                            let _ = socket.send_to(quit_ack.as_ref(), addr).await;
                        } else if bool::from(buf[..size].ct_eq(open_url.as_ref())) {
                            let (reply, url) = oneshot::channel();
                            if commands.try_send(Request::OpenUrl { reply }).is_ok() {
                                let (socket, endpoint) = (socket.clone(), endpoint.clone());
                                tokio::spawn(async move {
                                    let url = tokio::time::timeout(URL_REPLY_TIMEOUT, url).await;
                                    if let Ok(Ok(url)) = url
                                        && let Some(reply) = endpoint.url_reply(&url)
                                    {
                                        let _ = socket.send_to(&reply, addr).await;
                                    }
                                });
                            }
                        } else if bool::from(buf[..size].ct_eq(open.as_ref()))
                            && commands
                                .try_send(Request::Open("duplicate_instance"))
                                .is_ok()
                        {
                            let _ = socket.send_to(open_ack.as_ref(), addr).await;
                        }
                    }
                    #[cfg(windows)]
                    Err(error)
                        if matches!(
                            error.raw_os_error(),
                            Some(
                                windows_sys::Win32::Networking::WinSock::WSAEMSGSIZE
                                    | windows_sys::Win32::Networking::WinSock::WSAECONNRESET
                            )
                        ) => {}
                    Err(error) => {
                        tracing::warn!("instance listener stopped: {}", error.kind());
                        break;
                    }
                }
            }
        }))
    }
}

impl Drop for Primary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub fn claim(home: &Path) -> Result<Option<(Primary, Listener)>> {
    claim_with_open(home, true)
}

/// 主インスタンスを取得し、既存なら open_existing に応じて設定画面を要求する。
/// 既存インスタンスがある場合は None、ロックや通知に失敗した場合はエラーを返す。
pub fn claim_with_open(home: &Path, open_existing: bool) -> Result<Option<(Primary, Listener)>> {
    Ok(match claim_inner(home, open_existing, false)? {
        Claimed::Primary(primary, listener) => Some((primary, listener)),
        Claimed::Existing(_) => None,
    })
}

/// `ui` 用。既存インスタンスがあれば、その設定画面の URL を受け取って返す。
pub fn claim_for_ui(home: &Path) -> Result<Claimed> {
    claim_inner(home, true, true)
}

fn claim_inner(home: &Path, open_existing: bool, want_url: bool) -> Result<Claimed> {
    state::private_dir(home).context("cannot create child state directory")?;
    let path = home.join("instance.endpoint");
    let deadline = Instant::now() + OPEN_TIMEOUT;
    loop {
        if let Some(lock) = state::lock(home)? {
            let (primary, listener) = Primary::start(path, lock)?;
            return Ok(Claimed::Primary(primary, listener));
        }
        if !open_existing {
            return Ok(Claimed::Existing(None));
        }
        let next = Instant::now() + RETRY;
        if let Ok(endpoint) = state::read_json::<Endpoint>(&path) {
            if want_url {
                let wait = URL_TIMEOUT.min(deadline.saturating_duration_since(Instant::now()));
                if let Ok(Some(url)) = endpoint.request_url(wait) {
                    return Ok(Claimed::Existing(Some(url)));
                }
            }
            // 古いインスタンスは open-url を無視するので、従来の open にフォールバックする。
            if endpoint.forward(b"open", b"ack").unwrap_or(false) {
                return Ok(Claimed::Existing(None));
            }
        }
        if Instant::now() >= deadline {
            bail!("child is already running; settings signal was not acknowledged");
        }
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}

pub fn quit(home: &Path) -> Result<()> {
    wait_for_quit(home, QUIT_TIMEOUT)
}

fn wait_for_quit(home: &Path, timeout: Duration) -> Result<()> {
    let path = home.join("instance.endpoint");
    let deadline = Instant::now() + timeout;
    let mut acknowledged = false;
    while state::instance_running(home)? {
        let now = Instant::now();
        if now >= deadline {
            bail!("child did not release the instance lock after a quit request");
        }
        let next = (now + RETRY).min(deadline);
        if !acknowledged && let Ok(endpoint) = state::read_json::<Endpoint>(&path) {
            acknowledged = endpoint.forward(b"quit", b"quit-ack").unwrap_or(false);
        }
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn instance_listener_acknowledges_only_authenticated_requests() {
        let dir = tempfile::tempdir().unwrap();
        let (primary, listener) = claim(dir.path()).unwrap().unwrap();
        let addr = listener.socket.local_addr().unwrap();
        let (send, mut requests) = mpsc::channel(1);
        let (stop, stopping) = watch::channel(false);
        let listener = listener.listen(send, stop).unwrap();
        let socket = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        socket.send_to(&[0; 32], addr).await.unwrap();
        let mut reply = [0; 33];
        assert!(
            tokio::time::timeout(RETRY, socket.recv_from(&mut reply))
                .await
                .is_err()
        );
        assert!(requests.try_recv().is_err());
        assert!(!*stopping.borrow());

        let home = dir.path().to_owned();
        assert!(
            tokio::task::spawn_blocking(move || claim(&home))
                .await
                .unwrap()
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            requests.try_recv().unwrap(),
            Request::Open("duplicate_instance")
        ));
        assert!(!*stopping.borrow());
        listener.abort();
        let _ = listener.await;
        drop(primary);
        assert!(!dir.path().join("instance.endpoint").exists());
    }

    #[tokio::test]
    async fn duplicate_background_claim_is_silent_but_explicit_open_is_forwarded() {
        let dir = tempfile::tempdir().unwrap();
        let (_primary, listener) = claim_with_open(dir.path(), false).unwrap().unwrap();
        let (send, mut requests) = mpsc::channel(1);
        let (stop, _stopping) = watch::channel(false);
        let listener = listener.listen(send, stop).unwrap();
        assert!(claim_with_open(dir.path(), false).unwrap().is_none());
        assert!(tokio::time::timeout(RETRY, requests.recv()).await.is_err());
        let home = dir.path().to_owned();
        assert!(
            tokio::task::spawn_blocking(move || claim_with_open(&home, true))
                .await
                .unwrap()
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            requests.try_recv().unwrap(),
            Request::Open("duplicate_instance")
        ));
        listener.abort();
        let _ = listener.await;
    }

    #[tokio::test]
    async fn open_url_returns_the_authenticated_settings_url() {
        let dir = tempfile::tempdir().unwrap();
        let (_primary, listener) = claim(dir.path()).unwrap().unwrap();
        let (send, mut requests) = mpsc::channel(2);
        let (stop, _stopping) = watch::channel(false);
        let listener = listener.listen(send, stop).unwrap();
        let answer = tokio::spawn(async move {
            match requests.recv().await.unwrap() {
                Request::OpenUrl { reply } => reply.send("http://127.0.0.1:1/#t".into()).unwrap(),
                _ => panic!("unexpected request"),
            }
        });
        let home = dir.path().to_owned();
        let claimed = tokio::task::spawn_blocking(move || claim_for_ui(&home))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            claimed,
            Claimed::Existing(Some(url)) if url == "http://127.0.0.1:1/#t"
        ));
        answer.await.unwrap();
        listener.abort();
        let _ = listener.await;
    }

    #[tokio::test]
    async fn the_desktop_app_gets_the_settings_url_from_a_running_child() {
        let dir = tempfile::tempdir().unwrap();
        let (_primary, listener) = claim(dir.path()).unwrap().unwrap();
        let (send, mut requests) = mpsc::channel(2);
        let (stop, _stopping) = watch::channel(false);
        let listener = listener.listen(send, stop).unwrap();
        let answer = tokio::spawn(async move {
            match requests.recv().await.unwrap() {
                Request::OpenUrl { reply } => {
                    reply.send("http://127.0.0.1:4321/#code".into()).unwrap();
                }
                _ => panic!("unexpected request"),
            }
        });
        let home = dir.path().to_owned();
        let url = tokio::task::spawn_blocking(move || {
            kotoyose_desktop::child::open(&home, || panic!("the child is running"))
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(url, "http://127.0.0.1:4321/#code");
        answer.await.unwrap();
        listener.abort();
        let _ = listener.await;
    }

    #[test]
    fn url_replies_are_verified_with_the_shared_key() {
        let endpoint = Endpoint {
            port: 0,
            key: [7; 32],
        };
        let other = Endpoint {
            port: 0,
            key: [8; 32],
        };
        let reply = endpoint.url_reply("http://127.0.0.1:1/#t").unwrap();
        assert_eq!(
            endpoint.verified_url(&reply).as_deref(),
            Some("http://127.0.0.1:1/#t")
        );
        assert!(other.verified_url(&reply).is_none());
        let mut tampered = reply.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(endpoint.verified_url(&tampered).is_none());
        assert!(endpoint.verified_url(&reply[..10]).is_none());
        assert!(endpoint.url_reply(&"x".repeat(MAX_URL + 1)).is_none());
    }

    #[tokio::test]
    async fn old_instances_fall_back_to_the_plain_open() {
        let dir = tempfile::tempdir().unwrap();
        let (_primary, listener) = claim(dir.path()).unwrap().unwrap();
        // 古い版相当: open-url には答えず open にだけ ack を返す。
        let socket = listener.socket;
        let endpoint = listener.endpoint;
        let open = endpoint.tag(b"open");
        let ack = endpoint.tag(b"ack");
        let old = tokio::spawn(async move {
            socket.set_nonblocking(false).unwrap();
            let mut buf = [0; 33];
            for _ in 0..2 {
                let (size, addr) = socket.recv_from(&mut buf).unwrap();
                if buf[..size].ct_eq(open.as_ref()).into() {
                    socket.send_to(ack.as_ref(), addr).unwrap();
                    return;
                }
            }
        });
        let home = dir.path().to_owned();
        let claimed = tokio::task::spawn_blocking(move || claim_for_ui(&home))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(claimed, Claimed::Existing(None)));
        old.await.unwrap();
    }

    #[tokio::test]
    async fn quit_signals_with_a_full_command_queue_and_waits_for_unlock() {
        let dir = tempfile::tempdir().unwrap();
        let (primary, listener) = claim(dir.path()).unwrap().unwrap();
        let (send, _requests) = mpsc::channel(1);
        send.try_send(Request::Open("test")).unwrap();
        let (stop, mut stopping) = watch::channel(false);
        let listener = listener.listen(send, stop).unwrap();

        let home = dir.path().to_owned();
        let quitting = tokio::task::spawn_blocking(move || quit(&home));
        tokio::time::timeout(OPEN_TIMEOUT, stopping.wait_for(|stop| *stop))
            .await
            .unwrap()
            .unwrap();
        assert!(state::instance_running(dir.path()).unwrap());
        assert!(!quitting.is_finished());
        listener.abort();
        let _ = listener.await;
        drop(primary);
        quitting.await.unwrap().unwrap();
    }

    #[test]
    fn quit_is_idempotent_and_times_out_for_a_lock_without_a_listener() {
        let dir = tempfile::tempdir().unwrap();
        quit(dir.path()).unwrap();
        assert!(!dir.path().join("instance.lock").exists());

        let lock = state::lock(dir.path()).unwrap().unwrap();
        let error = wait_for_quit(dir.path(), RETRY).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("did not release the instance lock")
        );
        drop(lock);
        quit(dir.path()).unwrap();
    }
}
