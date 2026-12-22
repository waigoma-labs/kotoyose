//! 実行中の turn への途中指示 (steer) の側路。
//!
//! 送り手 (server) は `SteerHandle` を持ち、driver は `SteerInbox` から受け口 (`SteerReceiver`) を開く。
//! 送った 1 件ごとに `SteerTicket` が返り、次のどれになったかを知らせる。
//! - 渡った (`Delivered`): claude は `command_lifecycle` の `started`、codex は `turn/steer` の成功応答。
//! - 渡せなかった (`Undelivered`): 送り手は 3b のキューへ戻す。
//!
//! 送り手は `SteerTicket::withdraw` で取り下げを頼める (対応する driver は claude だけ)。結果も同じ口で返り、
//! 取り下がれば `Undelivered(Withdrawn)`、間に合わなければ `Delivered` になる。
//!
//! 渡したかどうかが決まる前に turn が終わった・取り消された・時間切れになった・driver が落ちたときも、
//! 受け取った steer は必ず `Undelivered` で終わる (`SteerAck` の `Drop` が保証する)。

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, mpsc, watch};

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

/// steer が渡らなかった理由。送り手はキューへ戻す (`Unconfirmed` は、戻したうえで保留にする。
/// `Withdrawn` は利用者が取り下げた分なので戻さない)。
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
    /// 利用者が取り下げた。モデルには届かない。CLI が自分で断った `Rejected` とは分ける。
    Withdrawn,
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
            Self::Withdrawn => "withdrawn",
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

/// 受け口に溜まっている。
const IN_INBOX: u8 = 0;
/// driver が引き取った。取り下げるには CLI へ頼む必要がある。
const CLAIMED: u8 = 1;
/// driver が引き取る前に取り下げた。書かれない。
const DROPPED: u8 = 2;

/// 1 件の steer を、送り手と driver で分け合う状態。
struct Track {
    progress: watch::Sender<SteerProgress>,
    claim: AtomicU8,
    withdraw: AtomicBool,
    /// CLI が取り下げの要求そのものを受け付けなかった。steer の決着は変わらない。
    refused: watch::Sender<bool>,
}

impl Track {
    fn settle(&self, progress: SteerProgress) {
        self.progress.send_if_modified(|p| {
            let changed = !p.is_settled();
            if changed {
                *p = progress;
            }
            changed
        });
    }
}

/// 取り下げを送り手から driver へ知らせる口。受け口の channel を通さないので、いっぱいでも落ちない。
#[derive(Default)]
struct Withdrawals {
    /// driver が取り下げに対応する。
    supported: AtomicBool,
    /// 引き取り済みの steer に取り下げが来た。`notify_one` は待ち手が居なければ覚えておくので取りこぼさない。
    wake: Notify,
}

/// 送り手が持つ、1 件の steer の追跡。複製しても同じ 1 件を指す。
#[derive(Clone)]
pub struct SteerTicket {
    rx: watch::Receiver<SteerProgress>,
    track: Arc<Track>,
    withdrawals: Arc<Withdrawals>,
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

    /// この driver が取り下げに対応するか。
    pub fn withdrawable(&self) -> bool {
        self.withdrawals.supported.load(Ordering::SeqCst)
    }

    /// 取り下げを頼む。対応しない driver では何もせず false。
    /// driver がまだ引き取っていなければ、その場で `Withdrawn` に決まる。引き取った後は driver が CLI へ頼み、
    /// 結果は `settled` で分かる (間に合わなければ `Delivered`)。
    pub fn withdraw(&self) -> bool {
        if !self.withdrawable() {
            return false;
        }
        self.track.withdraw.store(true, Ordering::SeqCst);
        let in_inbox = self
            .track
            .claim
            .compare_exchange(IN_INBOX, DROPPED, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok();
        if in_inbox {
            self.track
                .settle(SteerProgress::Undelivered(SteerFailure::Withdrawn));
        } else {
            self.withdrawals.wake.notify_one();
        }
        true
    }

    /// CLI が取り下げの要求を受け付けなかったと分かるまで待つ (分からなければ返らない)。
    pub async fn withdraw_refused(&self) {
        let mut refused = self.track.refused.subscribe();
        // 送り口は `track` が持つので閉じない。
        let _ = refused.wait_for(|refused| *refused).await;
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
    track: Arc<Track>,
}

impl SteerAck {
    /// 書く前に引き取る。false なら送り手が先に取り下げたので、書かずに捨てる。
    /// 取り下げに対応する driver は、書く前に必ず呼ぶ。
    pub fn claim(&self) -> bool {
        self.track
            .claim
            .compare_exchange(IN_INBOX, CLAIMED, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// 送り手が取り下げを頼んでいる。
    pub fn withdraw_requested(&self) -> bool {
        self.track.withdraw.load(Ordering::SeqCst)
    }

    pub fn accepted(&self) {
        self.track.progress.send_if_modified(|p| {
            let changed = *p == SteerProgress::Pending;
            if changed {
                *p = SteerProgress::Accepted;
            }
            changed
        });
    }

    pub fn delivered(self) {
        self.track.settle(SteerProgress::Delivered);
    }

    /// 取り下げを CLI が受け付けなかった (対応しない版)。待っている取り下げは、結果が分からないと返せる。
    pub fn withdraw_refused(&self) {
        self.track.refused.send_replace(true);
    }

    pub fn undelivered(self, why: SteerFailure) {
        self.track.settle(SteerProgress::Undelivered(why));
    }
}

impl Drop for SteerAck {
    fn drop(&mut self) {
        self.track
            .settle(SteerProgress::Undelivered(SteerFailure::TurnEnded));
    }
}

/// driver が受け取る 1 件の steer。
pub struct SteerRequest {
    pub text: String,
    pub ack: SteerAck,
}

/// 取り下げに対応する driver が `SteerReceiver::next` で受けるもの。
pub enum SteerInput {
    Request(SteerRequest),
    /// 引き取り済みのどれかに取り下げが来た (`SteerAck::withdraw_requested` で見分ける)。
    Withdraw,
}

struct Shared {
    rx: Mutex<Option<mpsc::Receiver<SteerRequest>>>,
    state: watch::Sender<Steerable>,
    policy: SteerPolicy,
    withdrawals: Arc<Withdrawals>,
    /// 渡ったと決めたが、本文をまだ流していない分 (driver の鍵と本文)。渡った順。取り出した側だけが流す。
    unsent: Mutex<Vec<(String, String)>>,
}

impl Shared {
    fn take_unsent(&self) -> Vec<String> {
        let unsent = std::mem::take(&mut *self.unsent.lock().expect("unsent steers"));
        unsent.into_iter().map(|(_, text)| text).collect()
    }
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

    /// 渡ったのに driver がまだ流していない本文。送り手が driver のストリームを捨てて終わらせるときに、
    /// 代わりに流すために受け取る。
    pub fn take_unsent(&self) -> Vec<String> {
        self.0.take_unsent()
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

    /// 次の steer か取り下げ。受け口を閉じた後も取り下げは返る。cancel safe。
    pub async fn next(&mut self) -> SteerInput {
        let withdrawals = self.shared.withdrawals.clone();
        tokio::select! {
            biased;
            () = withdrawals.wake.notified() => SteerInput::Withdraw,
            Some(request) = self.rx.recv() => SteerInput::Request(request),
        }
    }

    /// この driver が取り下げに対応すると決める。`Steerable::Yes` にする前に呼ぶ。
    pub fn allow_withdraw(&self) {
        self.shared
            .withdrawals
            .supported
            .store(true, Ordering::SeqCst);
    }

    pub fn set(&self, steerable: Steerable) {
        self.shared.state.send_replace(steerable);
    }

    pub fn policy(&self) -> SteerPolicy {
        self.shared.policy
    }

    /// 渡ったと決めて、本文は後で流す。`key` は後で `claim_unsent` に渡す。
    pub fn deliver_ahead(&self, ack: &SteerAck, key: &str, text: String) {
        // 先に覚える (決着を見た側が取り出すときには、載っているように)。
        self.shared
            .unsent
            .lock()
            .expect("unsent steers")
            .push((key.to_owned(), text));
        ack.track.settle(SteerProgress::Delivered);
    }

    /// `deliver_ahead` した本文を流してよいか。false なら、ほかの側が受け取った。
    pub fn claim_unsent(&self, key: &str) -> bool {
        let mut unsent = self.shared.unsent.lock().expect("unsent steers");
        let Some(at) = unsent.iter().position(|(held, _)| held == key) else {
            return false;
        };
        unsent.remove(at);
        true
    }

    /// まだ流していない本文を全部受け取る。
    pub fn take_unsent(&self) -> Vec<String> {
        self.shared.take_unsent()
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
    withdrawals: Arc<Withdrawals>,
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
        let (progress, rx) = watch::channel(SteerProgress::Pending);
        let track = Arc::new(Track {
            progress,
            claim: AtomicU8::new(IN_INBOX),
            withdraw: AtomicBool::new(false),
            refused: watch::channel(false).0,
        });
        self.tx
            .try_send(SteerRequest {
                text,
                ack: SteerAck {
                    track: track.clone(),
                },
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => SteerFailure::Busy,
                mpsc::error::TrySendError::Closed(_) => SteerFailure::TurnEnded,
            })?;
        Ok(SteerTicket {
            rx,
            track,
            withdrawals: self.withdrawals.clone(),
        })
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
    let withdrawals = Arc::new(Withdrawals::default());
    (
        SteerHandle {
            tx,
            state: state_rx,
            text_max: policy.text_max,
            withdrawals: withdrawals.clone(),
        },
        SteerInbox(Arc::new(Shared {
            rx: Mutex::new(Some(rx)),
            state,
            policy,
            withdrawals,
            unsent: Mutex::default(),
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
    async fn a_request_still_in_the_inbox_is_withdrawn_without_the_driver() {
        let (handle, inbox) = channel();
        let mut receiver = inbox.open().unwrap();
        receiver.allow_withdraw();
        receiver.set(Steerable::Yes);
        // 受け口がいっぱいでも、取り下げは届く。
        let mut tickets: Vec<_> = (0..INBOX_CAPACITY)
            .map(|_| handle.send("x".into()).unwrap())
            .collect();
        assert!(tickets[0].withdraw());
        assert_eq!(tickets[0].settled().await, Err(SteerFailure::Withdrawn));
        let request = receiver.recv().await.unwrap();
        assert!(!request.ack.claim(), "a withdrawn request is never written");
    }

    #[tokio::test]
    async fn withdrawing_a_claimed_request_wakes_the_driver() {
        let (handle, inbox) = channel();
        let mut receiver = inbox.open().unwrap();
        receiver.allow_withdraw();
        receiver.set(Steerable::Yes);
        let ticket = handle.send("x".into()).unwrap();
        let request = receiver.recv().await.unwrap();
        assert!(request.ack.claim());
        receiver.close(NotSteerable::Ended);
        // 待ち手が居ないうちに頼んでも、後の `next` に届く。
        assert!(ticket.withdraw());
        assert!(matches!(receiver.next().await, SteerInput::Withdraw));
        assert!(request.ack.withdraw_requested());
        assert_eq!(ticket.progress(), SteerProgress::Pending);
    }

    #[tokio::test]
    async fn a_driver_without_withdrawal_ignores_the_request() {
        let (handle, inbox) = channel();
        let receiver = inbox.open().unwrap();
        receiver.set(Steerable::Yes);
        let ticket = handle.send("x".into()).unwrap();
        assert!(!ticket.withdrawable());
        assert!(!ticket.withdraw());
        assert_eq!(ticket.progress(), SteerProgress::Pending);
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
