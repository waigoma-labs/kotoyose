//! Web Push (VAPID = RFC 8292、本文の暗号化 = RFC 8291)。承認待ち・質問・完了を、登録した端末へ知らせる。
//!
//! - 中継は持たない。端末のブラウザが指定した push サービス (`endpoint` で絞る) へ、Host が直接送る。
//! - 本文は種類と会話のキー・題名だけ。文言は service worker が種類から選ぶ。依頼・返答・承認の中身は入れない。
//! - 送る条件は `watch`。

mod crypto;
mod delivery;
mod device;
mod endpoint;
mod key;
#[cfg(test)]
mod tests;
mod watch;

pub(crate) use delivery::{PushRequest, PushTransport};
pub(crate) use device::name as device_name;
pub(crate) use watch::{install, remind};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use crypto::VapidKey;
use delivery::{HttpTransport, SEND_TIMEOUT};
use kotoyose_storage::{
    NewPushSubscription, PushSubscription, PushSubscriptionStore, StorageError,
};
use ring::rand::{SecureRandom, SystemRandom};
use sha2::{Digest, Sha256};
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::sync::Semaphore;

/// 同時に送る数。
const CONCURRENCY: usize = 4;
/// 429 と 5xx のやり直しまでの待ち。要素の数がやり直しの回数。
const RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(3)];
/// 送ったことを覚えておく項目の数。
const MAX_REMEMBERED: usize = 1024;
/// これより長い会話のキーは本文に入れない (本文の上限を超えないように)。
const MAX_KEY_BYTES: usize = 512;
/// 端末の識別子の長さ (endpoint の SHA-256 の先頭の 16 進)。ブラウザ側も同じ式で作る。
const ID_LENGTH: usize = 32;

#[derive(Debug, thiserror::Error)]
pub(crate) enum PushError {
    #[error("endpoint must be an https URL of a known push service")]
    Endpoint,
    #[error("the subscription keys are not valid")]
    Keys,
    #[error("the maximum number of devices is registered; remove one first")]
    Full,
    #[error("the push key file cannot be used")]
    KeyFile(#[source] std::io::Error),
    #[error(transparent)]
    Storage(#[from] StorageError),
}

/// 1 件の通知。
pub(crate) struct Notification {
    kind: &'static str,
    conversation_key: Option<String>,
    conversation_title: Option<String>,
}

impl Notification {
    pub(crate) fn new(kind: &'static str, key: &str, title: Option<String>) -> Self {
        Self {
            kind,
            conversation_key: (key.len() <= MAX_KEY_BYTES).then(|| key.to_owned()),
            conversation_title: title,
        }
    }

    /// 端末の「試しの通知」。
    fn test() -> Self {
        Self {
            kind: "test",
            conversation_key: None,
            conversation_title: None,
        }
    }

    /// 同じ会話の同じ種類をまとめる鍵。`Topic` ヘッダーの形 (32 文字以内の base64url) にする。
    fn tag(&self) -> String {
        let key = self.conversation_key.as_deref().unwrap_or_default();
        let digest = Sha256::digest(format!("{}\0{key}", self.kind));
        URL_SAFE_NO_PAD.encode(&digest[..24])
    }

    fn payload(&self) -> Vec<u8> {
        let mut payload = serde_json::json!({"kind": self.kind, "tag": self.tag()});
        if let Some(key) = &self.conversation_key {
            payload["conversation_key"] = key.as_str().into();
        }
        if let Some(title) = &self.conversation_title {
            payload["conversation_title"] = title.as_str().into();
        }
        payload.to_string().into_bytes()
    }

    /// 承認・質問はすぐ要る。完了は後で見ても意味がある。
    fn ttl_and_urgency(&self) -> (u32, &'static str) {
        match self.kind {
            "completed" | "failed" => (86_400, "normal"),
            _ => (600, "high"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    Sent,
    /// 端末の購読が無くなっていたので消した。
    Gone,
    Failed(Option<u16>),
}

#[derive(Default)]
struct Remembered {
    items: HashSet<String>,
    order: VecDeque<String>,
}

pub(crate) struct Push {
    store: PushSubscriptionStore,
    transport: RwLock<Arc<dyn PushTransport>>,
    key_path: RwLock<PathBuf>,
    key: Mutex<Option<Arc<VapidKey>>>,
    /// 購読の数。turn の進行の中で、DB を読まずに「送り先があるか」を見る。
    subscribers: AtomicUsize,
    /// 購読の増減と `subscribers` の更新を直列にする。
    changes: tokio::sync::Mutex<()>,
    slots: Semaphore,
    remembered: Mutex<Remembered>,
}

impl Push {
    pub(crate) fn new(store: PushSubscriptionStore) -> Self {
        Self {
            store,
            transport: RwLock::new(Arc::new(HttpTransport::default())),
            key_path: RwLock::new(key::default_path()),
            key: Mutex::default(),
            subscribers: AtomicUsize::new(0),
            changes: Default::default(),
            slots: Semaphore::new(CONCURRENCY),
            remembered: Mutex::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_key_path(&self, path: PathBuf) {
        *self.key_path.write().unwrap() = path;
    }

    #[cfg(test)]
    pub(crate) fn set_transport(&self, transport: Arc<dyn PushTransport>) {
        *self.transport.write().unwrap() = transport;
    }

    /// 保存済みの購読を数える。起動時に 1 度呼ぶ (呼ぶまで、前の起動で登録した端末へは送らない)。
    pub(crate) async fn load(&self) {
        let _guard = self.changes.lock().await;
        self.recount().await;
    }

    async fn recount(&self) {
        match self.store.count().await {
            Ok(count) => self.subscribers.store(count, Ordering::SeqCst),
            Err(error) => tracing::warn!(%error, "could not count the push subscriptions"),
        }
    }

    pub(crate) fn has_subscribers(&self) -> bool {
        self.subscribers.load(Ordering::SeqCst) > 0
    }

    /// 初めての項目なら true。同じ項目は 1 回しか知らせない。
    fn first_time(&self, item: String) -> bool {
        let mut remembered = self.remembered.lock().unwrap();
        if !remembered.items.insert(item.clone()) {
            return false;
        }
        remembered.order.push_back(item);
        if remembered.order.len() > MAX_REMEMBERED
            && let Some(oldest) = remembered.order.pop_front()
        {
            remembered.items.remove(&oldest);
        }
        true
    }

    fn vapid(&self) -> Result<Arc<VapidKey>, PushError> {
        let mut cached = self.key.lock().unwrap();
        if let Some(key) = &*cached {
            return Ok(key.clone());
        }
        let path = self.key_path.read().unwrap().clone();
        let key = Arc::new(key::load_or_create(&path).map_err(|error| {
            tracing::error!(%error, path = %path.display(), "the push key file cannot be used");
            PushError::KeyFile(error)
        })?);
        *cached = Some(key.clone());
        Ok(key)
    }

    /// ブラウザの `applicationServerKey`。鍵は最初に使うときに作る。
    pub(crate) fn public_key(&self) -> Result<String, PushError> {
        Ok(self.vapid()?.public_key())
    }

    pub(crate) async fn list(&self) -> Result<Vec<PushSubscription>, PushError> {
        Ok(self.store.list().await?)
    }

    /// 端末を登録する。同じ endpoint は上書きする。
    pub(crate) async fn register(
        &self,
        endpoint: String,
        p256dh: String,
        auth: String,
        device: String,
    ) -> Result<PushSubscription, PushError> {
        if endpoint::audience(&endpoint).is_none() {
            return Err(PushError::Endpoint);
        }
        // 送れない鍵は、ここで試しに暗号化して断る。
        encrypt(&p256dh, &auth, b"").ok_or(PushError::Keys)?;
        let id = hex::encode(Sha256::digest(&endpoint))[..ID_LENGTH].to_owned();
        let _guard = self.changes.lock().await;
        let row = self
            .store
            .register(NewPushSubscription {
                id,
                endpoint,
                p256dh,
                auth,
                device,
            })
            .await?;
        self.recount().await;
        row.ok_or(PushError::Full)
    }

    pub(crate) async fn remove(&self, id: &str) -> Result<bool, PushError> {
        let _guard = self.changes.lock().await;
        let removed = self.store.delete(id).await?;
        self.recount().await;
        Ok(removed)
    }

    /// その端末へ試しの通知を送る。端末が無ければ None。
    pub(crate) async fn test(&self, id: &str) -> Result<Option<Delivery>, PushError> {
        let Some(row) = self.store.get(id).await? else {
            return Ok(None);
        };
        self.vapid()?;
        Ok(Some(self.deliver(&row, &Notification::test()).await))
    }

    async fn send_all(&self, notification: Notification) {
        match self.store.list().await {
            Ok(rows) => {
                let sends = rows.iter().map(|row| self.deliver(row, &notification));
                futures_util::future::join_all(sends).await;
            }
            Err(error) => tracing::warn!(%error, "could not read the push subscriptions"),
        }
    }

    fn request(&self, row: &PushSubscription, notification: &Notification) -> Option<PushRequest> {
        let audience = endpoint::audience(&row.endpoint)?;
        let authorization = self
            .vapid()
            .ok()?
            .authorization(&audience, Utc::now())
            .ok()?;
        let (ttl, urgency) = notification.ttl_and_urgency();
        Some(PushRequest {
            url: row.endpoint.clone(),
            headers: vec![
                ("Authorization", authorization),
                ("Content-Encoding", "aes128gcm".into()),
                ("Content-Type", "application/octet-stream".into()),
                ("TTL", ttl.to_string()),
                ("Urgency", urgency.into()),
                ("Topic", notification.tag()),
            ],
            body: encrypt(&row.p256dh, &row.auth, &notification.payload())?,
        })
    }

    /// 1 台へ送る。404 / 410 は購読を消し、429 と 5xx は短くやり直す。
    /// ログには端末の識別子だけを出す (endpoint と鍵は出さない)。
    async fn deliver(&self, row: &PushSubscription, notification: &Notification) -> Delivery {
        let id = row.id.as_str();
        let Some(request) = self.request(row, notification) else {
            tracing::warn!(subscription = id, "the notification could not be prepared");
            return Delivery::Failed(None);
        };
        let mut delays = RETRY_DELAYS.iter();
        loop {
            let transport = self.transport.read().unwrap().clone();
            let answer = {
                let _slot = self.slots.acquire().await.expect("never closed");
                tokio::time::timeout(SEND_TIMEOUT, transport.post(request.clone()))
                    .await
                    .unwrap_or_else(|_| Err("timed out".into()))
            };
            match answer {
                Ok(200..=299) => {
                    if let Err(error) = self.store.mark_success(id).await {
                        tracing::warn!(%error, subscription = id, "could not record the delivery");
                    }
                    return Delivery::Sent;
                }
                Ok(404 | 410) => {
                    if let Err(error) = self.remove(id).await {
                        tracing::warn!(%error, subscription = id, "could not remove an expired subscription");
                    }
                    return Delivery::Gone;
                }
                Ok(status @ (429 | 500..=599)) => {
                    if let Some(delay) = delays.next() {
                        tokio::time::sleep(*delay).await;
                        continue;
                    }
                    tracing::warn!(
                        subscription = id,
                        status,
                        "the push service stayed busy; giving up"
                    );
                    return Delivery::Failed(Some(status));
                }
                Ok(status) => {
                    tracing::warn!(
                        subscription = id,
                        status,
                        "the push service refused the notification"
                    );
                    return Delivery::Failed(Some(status));
                }
                Err(error) => {
                    tracing::warn!(subscription = id, %error, "the push service could not be reached");
                    return Delivery::Failed(None);
                }
            }
        }
    }
}

/// 購読の鍵 (base64url) 宛てに、新しい salt と一時鍵で暗号化する。鍵の形が違えば None。
fn encrypt(p256dh: &str, auth: &str, plaintext: &[u8]) -> Option<Vec<u8>> {
    let rng = SystemRandom::new();
    let mut salt = [0; 16];
    rng.fill(&mut salt).ok()?;
    let public = URL_SAFE_NO_PAD.decode(p256dh.trim_end_matches('=')).ok()?;
    let auth = URL_SAFE_NO_PAD.decode(auth.trim_end_matches('=')).ok()?;
    crypto::encrypt(&rng, salt, &public, &auth, plaintext).ok()
}
