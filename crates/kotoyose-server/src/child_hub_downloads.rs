//! Child のファイルを chunk で引く (`file-download/1`)。要求は、始めたときの接続の世代にだけ送る。
//! 名前だけで送ると、途中で同じ名前の別の機械につなぎ替わったときに、2 台の中身が混ざる。
use super::{ChildFeature, ChildHub, Control, ControlGuard};
use kotoyose_protocol::{
    Frame,
    file_transfer::{self as wire, ChunkFailure, ChunkRequest, ChunkResult, MAX_DOWNLOADS},
};
use std::{sync::Arc, time::Duration};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};

/// 1 chunk の応答を待つ長さ。
const CHUNK_TIMEOUT: Duration = Duration::from_secs(30);
/// 空きが無いときに待つ長さ。直前にやめた download の枠が返るまでの間を吸収する。
const SLOT_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub(crate) enum DownloadError {
    Offline,
    Unsupported,
    /// この Child への download が上限まで動いている。
    Busy,
    Timeout,
    Refused(ChunkFailure),
    /// 応答の形がおかしい。
    Invalid(String),
}

/// 進行中の download 1 件。drop で枠を返す。
pub(crate) struct ChildDownload {
    hub: Arc<ChildHub>,
    name: String,
    generation: String,
    outbox: mpsc::Sender<Frame>,
    _slot: OwnedSemaphorePermit,
}

impl ChildHub {
    pub(crate) async fn start_download(
        self: &Arc<Self>,
        name: &str,
    ) -> Result<ChildDownload, DownloadError> {
        let supported = || match self.child_feature(name, wire::DOWNLOAD_FEATURE) {
            ChildFeature::Offline => Err(DownloadError::Offline),
            ChildFeature::Unsupported => Err(DownloadError::Unsupported),
            ChildFeature::Supported => Ok(()),
        };
        supported()?;
        let slots = self
            .downloads
            .lock()
            .expect("downloads")
            .entry(name.into())
            .or_insert_with(|| Arc::new(Semaphore::new(MAX_DOWNLOADS)))
            .clone();
        let slot = tokio::time::timeout(SLOT_WAIT, slots.acquire_owned())
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(DownloadError::Busy)?;
        // 枠を待つ間に接続が替わりうるので、世代は取った後で決める。
        let Some((generation, outbox)) = self.feature_target(name, wire::DOWNLOAD_FEATURE) else {
            supported()?;
            return Err(DownloadError::Offline);
        };
        Ok(ChildDownload {
            hub: self.clone(),
            name: name.into(),
            generation,
            outbox,
            _slot: slot,
        })
    }
}

impl ChildDownload {
    pub(crate) async fn chunk(&self, request: &ChunkRequest) -> Result<ChunkResult, DownloadError> {
        let payload = serde_json::to_value(request)
            .map_err(|error| DownloadError::Invalid(error.to_string()))?;
        let stream = self
            .hub
            .next
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 2;
        if stream > kotoyose_protocol::MAX_STREAM {
            return Err(DownloadError::Busy);
        }
        let (reply, answer) = oneshot::channel();
        {
            // 世代の確認と待ち受けの登録を `children` を持ったまま行い、間に入れ替わらないようにする。
            let children = self.hub.children.lock().expect("children");
            if children
                .get(&self.name)
                .is_none_or(|child| child.id != self.generation)
            {
                return Err(DownloadError::Offline);
            }
            self.hub.controls.lock().expect("controls").insert(
                (self.name.clone(), stream),
                Control {
                    reply,
                    batches: Vec::new(),
                },
            );
        }
        let _guard = ControlGuard {
            hub: self.hub.clone(),
            name: self.name.clone(),
            stream,
        };
        let frame = |kind: &str, payload| Frame {
            stream,
            kind: kind.into(),
            payload,
        };
        let exchange = async {
            self.outbox.send(frame(wire::CHUNK, payload)).await.ok()?;
            answer.await.ok()
        };
        let (kind, reply) = match tokio::time::timeout(CHUNK_TIMEOUT, exchange).await {
            Ok(reply) => reply.ok_or(DownloadError::Offline)?,
            Err(_) => {
                let _ = self
                    .outbox
                    .try_send(frame(wire::CHUNK_CANCEL, serde_json::json!({})));
                return Err(DownloadError::Timeout);
            }
        };
        let invalid = |error: serde_json::Error| DownloadError::Invalid(error.to_string());
        match kind.as_str() {
            wire::CHUNK_RESULT => serde_json::from_value(reply).map_err(invalid),
            wire::CHUNK_ERROR => Err(DownloadError::Refused(
                serde_json::from_value(reply).map_err(invalid)?,
            )),
            _ => Err(DownloadError::Invalid(format!("unexpected reply {kind}"))),
        }
    }
}
