//! 実行中の turn への途中指示 (steer) の側路。
//!
//! 送り手 (server) は `SteerHandle` を持ち、driver は `SteerInbox` から受け口 (`SteerReceiver`) を開く。
//! 送った 1 件ごとに `SteerTicket` が返り、次のどれになったかを知らせる。
//! - 渡った (`Delivered`): claude は `command_lifecycle` の `started`、codex は `turn/steer` の成功応答。
//! - 渡せなかった (`Undelivered`): 送り手は 3b のキューへ戻す。
//!
//! 渡したかどうかが決まる前に turn が終わった・取り消された・時間切れになった・driver が落ちたときも、
//! 受け取った steer は必ず `Undelivered` で終わる (`SteerAck` の `Drop` が保証する)。

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{mpsc, watch};

/// 受け口に溜められる steer の数。超えたら `Busy` で断る (キューへ戻す)。
const INBOX_CAPACITY: usize = 8;

/// claude が、最初の `result` の後に次の turn の `started` を待ってよい時間の既定 (空き時間の上限)。
pub const DEFAULT_START_GRACE: Duration = Duration::from_secs(15);

/// claude に steer を書いてから `queued` が届くまで待つ時間の既定。届かなければ、`command_lifecycle` を
/// 出さない CLI とみなす (確認した版は 2.1.353 で、書いた直後に `queued` が返る)。
pub const DEFAULT_QUEUED_WAIT: Duration = Duration::from_secs(5);

/// steer の本文の上限 (バイト)。超えたら送らず、呼び出し側がキューへ回す。
pub const TEXT_MAX_BYTES: usize = 64 * 1024;

/// 途中指示の待ち時間と上限。試験では短くする。
#[derive(Debug, Clone, Copy)]
pub struct SteerPolicy {
    pub start_grace: Duration,
    pub queued_wait: Duration,
    /// `SteerHandle::send` が受ける本文の上限。driver 側は常に `TEXT_MAX_BYTES` で断る。
    pub text_max: usize,
}

impl Default for SteerPolicy {
    fn default() -> Self {
        Self {
            start_grace: DEFAULT_START_GRACE,
            queued_wait: DEFAULT_QUEUED_WAIT,
            text_max: TEXT_MAX_BYTES,
        }
    }
}

/// 今は steer を受けられない理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotSteerable {
    /// driver がまだ受けられる状態にしていない (起動中、codex の `turn_id` が決まる前)。
    Starting,
    /// この driver / 配置は steer に対応しない (ACP・OpenAI・Child)。
    Unsupported,
    /// 承認 (または質問) の返事を待っている最中。
    ApprovalPending,
    /// codex の review / compact の turn (`activeTurnNotSteerable`)。
    NotSteerableTurn,
    /// turn の終わりに差しかかった。または終わった。
    Ended,
}

impl NotSteerable {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Unsupported => "unsupported",
            Self::ApprovalPending => "approval_pending",
            Self::NotSteerableTurn => "not_steerable_turn",
            Self::Ended => "ended",
        }
    }
}

/// driver が起動時と実行中に決める、steer を受けられるか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Steerable {
    Yes,
    No(NotSteerable),
}

/// steer が渡らなかった理由。送り手はどれでもキューへ戻す (`Unconfirmed` だけは、戻したうえで保留にする)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteerFailure {
    /// 送る前に受けられない状態だった。
    NotSteerable(NotSteerable),
    /// 受け口がいっぱい、または未処理が多すぎる。
    Busy,
    /// 本文が長すぎる (`TEXT_MAX_BYTES`)。
    TooLarge,
    /// CLI / app-server が断った (codex の応答の error、claude の `cancelled`)。
    Rejected,
    /// 書いたのに、待ちの上限までに `started` が来なかった。
    NeverStarted,
    /// 渡る前に turn が終わった・取り消された・時間切れになった。
    TurnEnded,
    /// 書いた (codex は `turn/steer` を打った) のに、渡ったかどうかの返事を受け取る前に終わった。
    /// 実際には渡っているかもしれない。送り手は自動で流さず、保留にして利用者に任せる。
    Unconfirmed,
}

impl SteerFailure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotSteerable(reason) => reason.as_str(),
            Self::Busy => "busy",
            Self::TooLarge => "too_large",
            Self::Rejected => "rejected",
            Self::NeverStarted => "never_started",
            Self::TurnEnded => "turn_ended",
            Self::Unconfirmed => "unconfirmed",
        }
    }
}

/// 1 件の steer の進み具合。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteerProgress {
    /// driver はまだ書いていない。
    Pending,
    /// CLI が受け取って内部のキューに積んだ (claude の `queued`)。モデルにはまだ見えない。
    Accepted,
    /// モデルに渡った。
    Delivered,
    /// 渡せなかった。
    Undelivered(SteerFailure),
}

impl SteerProgress {
    pub fn is_settled(self) -> bool {
        matches!(self, Self::Delivered | Self::Undelivered(_))
    }
}

/// 送り手が持つ、1 件の steer の追跡。複製しても同じ 1 件を指す。
#[derive(Clone)]
pub struct SteerTicket {
    rx: watch::Receiver<SteerProgress>,
}

impl SteerTicket {
    pub fn progress(&self) -> SteerProgress {
        *self.rx.borrow()
    }

    /// 書かれて `Pending` でなくなるまで待つ。`Accepted` / `Delivered` / `Undelivered` のどれかを返す。
    pub async fn accepted(&mut self) -> SteerProgress {
        self.wait(|p| p != SteerProgress::Pending).await
    }

    /// 渡ったか渡せなかったかが決まるまで待つ。
    pub async fn settled(&mut self) -> Result<(), SteerFailure> {
        match self.wait(SteerProgress::is_settled).await {
            SteerProgress::Undelivered(why) => Err(why),
            _ => Ok(()),
        }
    }

    async fn wait(&mut self, done: impl Fn(SteerProgress) -> bool) -> SteerProgress {
        match self.rx.wait_for(|p| done(*p)).await {
            Ok(progress) => *progress,
            // `SteerAck` の Drop が先に決着させるので通らないが、念のため渡せなかった扱いにする。
            Err(_) => SteerProgress::Undelivered(SteerFailure::TurnEnded),
        }
    }
}

/// driver が持つ、1 件の steer の返事の口。決着前に捨てられると `Undelivered(TurnEnded)` になる。
pub struct SteerAck {
    tx: watch::Sender<SteerProgress>,
}

impl SteerAck {
    pub fn accepted(&self) {
        self.tx.send_if_modified(|p| {
            let changed = *p == SteerProgress::Pending;
            if changed {
                *p = SteerProgress::Accepted;
            }
            changed
        });
    }

    pub fn delivered(self) {
        self.settle(SteerProgress::Delivered);
    }

    pub fn undelivered(self, why: SteerFailure) {
        self.settle(SteerProgress::Undelivered(why));
    }

    fn settle(&self, progress: SteerProgress) {
        self.tx.send_if_modified(|p| {
            let changed = !p.is_settled();
            if changed {
                *p = progress;
            }
            changed
        });
    }
}

impl Drop for SteerAck {
    fn drop(&mut self) {
        self.settle(SteerProgress::Undelivered(SteerFailure::TurnEnded));
    }
}

/// driver が受け取る 1 件の steer。
pub struct SteerRequest {
    pub text: String,
    pub ack: SteerAck,
}

struct Shared {
    rx: Mutex<Option<mpsc::Receiver<SteerRequest>>>,
    state: watch::Sender<Steerable>,
    policy: SteerPolicy,
}

/// `TurnRequest` に載せる、driver 側の受け口。`TurnRequest` が `Clone` なので複製できるが、
/// 受け口 (`open`) を開けるのは 1 回だけ。
#[derive(Clone)]
pub struct SteerInbox(Arc<Shared>);

impl SteerInbox {
    /// driver が受け口を開く。2 回目以降は None。
    pub fn open(&self) -> Option<SteerReceiver> {
        let rx = self.0.rx.lock().expect("steer inbox").take()?;
        Some(SteerReceiver {
            rx,
            shared: self.0.clone(),
        })
    }

    /// 受け口を開かない driver (ACP・OpenAI など) が、受けられないことを決める。
    pub fn decide(&self, steerable: Steerable) {
        self.0.state.send_replace(steerable);
    }

    pub fn policy(&self) -> SteerPolicy {
        self.0.policy
    }
}

/// driver が持つ受け口。捨てると、溜まっている steer は `Undelivered(TurnEnded)` になり、以後は受けない。
pub struct SteerReceiver {
    rx: mpsc::Receiver<SteerRequest>,
    shared: Arc<Shared>,
}

impl SteerReceiver {
    /// 次の steer。送り口がすべて無くなったら None。cancel safe。
    pub async fn recv(&mut self) -> Option<SteerRequest> {
        self.rx.recv().await
    }

    pub fn set(&self, steerable: Steerable) {
        self.shared.state.send_replace(steerable);
    }

    pub fn policy(&self) -> SteerPolicy {
        self.shared.policy
    }

    /// 以後は受けず、溜まっている分を渡せなかったことにする。
    pub fn close(&mut self, why: NotSteerable) {
        self.shared.state.send_replace(Steerable::No(why));
        self.rx.close();
        while let Ok(request) = self.rx.try_recv() {
            request.ack.undelivered(SteerFailure::NotSteerable(why));
        }
    }
}

impl Drop for SteerReceiver {
    fn drop(&mut self) {
        self.close(NotSteerable::Ended);
    }
}

/// 送り手が持つ送り口。
#[derive(Clone)]
pub struct SteerHandle {
    tx: mpsc::Sender<SteerRequest>,
    state: watch::Receiver<Steerable>,
    text_max: usize,
}

impl SteerHandle {
    pub fn steerable(&self) -> Steerable {
        *self.state.borrow()
    }

    /// steer を 1 件送る。受けられない状態・受け口がいっぱい・turn が終わった後は `Err` で、
    /// 呼び出し側はそのままキューへ戻す。`Ok` のときは、返った `SteerTicket` で結果を待つ。
    pub fn send(&self, text: String) -> Result<SteerTicket, SteerFailure> {
        if let Steerable::No(reason) = self.steerable() {
            return Err(SteerFailure::NotSteerable(reason));
        }
        if text.len() > self.text_max {
            return Err(SteerFailure::TooLarge);
        }
        let (tx, rx) = watch::channel(SteerProgress::Pending);
        self.tx
            .try_send(SteerRequest {
                text,
                ack: SteerAck { tx },
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => SteerFailure::Busy,
                mpsc::error::TrySendError::Closed(_) => SteerFailure::TurnEnded,
            })?;
        Ok(SteerTicket { rx })
    }
}

/// 送り口と受け口を作る。初期状態は `No(Starting)` (driver が `Yes` にするまで受けない)。
pub fn channel() -> (SteerHandle, SteerInbox) {
    channel_with(SteerPolicy::default())
}

/// `channel` に、待ち時間と本文の上限を指定する (試験用)。
pub fn channel_with(policy: SteerPolicy) -> (SteerHandle, SteerInbox) {
    let (tx, rx) = mpsc::channel(INBOX_CAPACITY);
    let (state, state_rx) = watch::channel(Steerable::No(NotSteerable::Starting));
    (
        SteerHandle {
            tx,
            state: state_rx,
            text_max: policy.text_max,
        },
        SteerInbox(Arc::new(Shared {
            rx: Mutex::new(Some(rx)),
            state,
            policy,
        })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn refuses_until_the_driver_says_yes() {
        let (handle, inbox) = channel();
        assert_eq!(
            handle.send("x".into()).err(),
            Some(SteerFailure::NotSteerable(NotSteerable::Starting))
        );
        let mut receiver = inbox.open().expect("first open");
        assert!(inbox.open().is_none(), "the receiver opens once");
        receiver.set(Steerable::Yes);
        let mut ticket = handle.send("x".into()).unwrap();
        let request = receiver.recv().await.unwrap();
        assert_eq!(request.text, "x");
        request.ack.accepted();
        assert_eq!(ticket.accepted().await, SteerProgress::Accepted);
        request.ack.delivered();
        assert_eq!(ticket.settled().await, Ok(()));
    }

    #[tokio::test]
    async fn dropping_an_ack_settles_it_as_undelivered() {
        let (handle, inbox) = channel();
        let receiver = inbox.open().unwrap();
        receiver.set(Steerable::Yes);
        let mut ticket = handle.send("x".into()).unwrap();
        drop(receiver);
        assert_eq!(
            ticket.settled().await,
            Err(SteerFailure::NotSteerable(NotSteerable::Ended))
        );
        assert_eq!(
            handle.send("y".into()).err(),
            Some(SteerFailure::NotSteerable(NotSteerable::Ended))
        );
    }

    #[tokio::test]
    async fn a_held_request_settles_when_its_owner_drops_it() {
        let (handle, inbox) = channel();
        let mut receiver = inbox.open().unwrap();
        receiver.set(Steerable::Yes);
        let mut ticket = handle.send("x".into()).unwrap();
        let request = receiver.recv().await.unwrap();
        drop(request);
        assert_eq!(ticket.settled().await, Err(SteerFailure::TurnEnded));
    }

    #[tokio::test]
    async fn a_full_inbox_is_busy() {
        let (handle, inbox) = channel();
        let receiver = inbox.open().unwrap();
        receiver.set(Steerable::Yes);
        let tickets: Vec<_> = (0..INBOX_CAPACITY)
            .map(|_| handle.send("x".into()).unwrap())
            .collect();
        assert_eq!(handle.send("x".into()).err(), Some(SteerFailure::Busy));
        drop(tickets);
    }

    #[tokio::test]
    async fn a_long_text_is_refused_before_it_is_queued() {
        let (handle, inbox) = channel();
        let receiver = inbox.open().unwrap();
        receiver.set(Steerable::Yes);
        assert_eq!(
            handle.send("a".repeat(TEXT_MAX_BYTES + 1)).err(),
            Some(SteerFailure::TooLarge)
        );
        assert!(handle.send("a".repeat(TEXT_MAX_BYTES)).is_ok());
    }

    #[tokio::test]
    async fn an_undecided_driver_never_accepts() {
        let (handle, inbox) = channel();
        inbox.decide(Steerable::No(NotSteerable::Unsupported));
        assert_eq!(
            handle.send("x".into()).err(),
            Some(SteerFailure::NotSteerable(NotSteerable::Unsupported))
        );
    }
}
