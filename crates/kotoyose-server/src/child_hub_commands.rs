//! Child の上のバックグラウンドのコマンド (`kotoyose_protocol::command`) の、Host 側の窓口。
//!
//! 1 本のコマンドが 1 つの stream を持つ。`open_command` が `command_start` を送り、その stream へ届く
//! `command_status` / `command_output` / `command_exit` / `command_error` を `CommandRelay` が順に渡す。
//! Child が切れる・つなぎ直す・管理者が消すと、窓口の受け取り口が閉じる (`recv` が `None`)。
//! hello に `commands/1` が無い Child へは何も送らない。
use crate::child_hub::{ChildFeature, ChildHub};
use kotoyose_protocol::{
    Frame,
    command::{self, Exit, Status},
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::sync::mpsc;

/// Child から窓口へ届く 1 件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CommandMessage {
    /// 起動できた。
    Started(Status),
    Output(Vec<u8>),
    /// 終わり (終端)。
    Exit(Exit),
    /// 起動できなかった、または Child 側の都合で続けられない (終端)。
    Error(String),
    /// 形が読めない frame。続けられないので、受け取った側が取り消す。
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OpenError {
    /// Child が接続していない。
    Offline(String),
    /// Child の hello に `commands/1` が無い。
    Unsupported(String),
    /// 送れなかった (つなぎ直しなど)。
    Unavailable(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Offline(name) => write!(f, "The Child '{name}' is not connected"),
            Self::Unsupported(name) => write!(
                f,
                "The Child '{name}' does not offer background commands (it does not advertise {}): its app is too old, or its policy turns them off (background_commands in the Child's policy)",
                command::FEATURE
            ),
            Self::Unavailable(name) => write!(
                f,
                "The Child '{name}' did not accept the command; try again"
            ),
        }
    }
}

/// 窓口の待ち行列の大きさ。出力が詰まったときは受け取り側の処理を待つ (上限は下の待ち時間)。
const MAILBOX: usize = 64;
/// 窓口へ渡すのを待つ上限。超えたら窓口を閉じる (Child の接続の全体を詰まらせない)。
const DELIVER_LIMIT: Duration = Duration::from_secs(5);
/// 取消を Child へ送るのを待つ上限。
const CANCEL_SEND_LIMIT: Duration = Duration::from_secs(5);
/// 取消が詰まった送信口に入らなかったとき、あとから送り直す回数 (間隔は `CANCEL_SEND_LIMIT`)。
const CANCEL_RETRIES: usize = 12;

/// 取消を送り直す。つなぎ直しや切断なら (送信口が閉じる) そこで終わる。Child 側も時間の上限で止めるので、
/// 取消が最後まで届かなくても、コマンドは時間の上限で止まる。
fn resend_cancel(outbox: mpsc::Sender<Frame>, stream: u64) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    runtime.spawn(async move {
        for _ in 0..CANCEL_RETRIES {
            let frame = Frame {
                stream,
                kind: command::CANCEL.into(),
                payload: json!({}),
            };
            match outbox.send_timeout(frame, CANCEL_SEND_LIMIT).await {
                Ok(()) | Err(mpsc::error::SendTimeoutError::Closed(_)) => return,
                Err(mpsc::error::SendTimeoutError::Timeout(_)) => {}
            }
        }
    });
}

impl ChildHub {
    /// `name` の Child に `command_start` を送り、その stream の窓口を返す。
    pub(crate) async fn open_command(
        self: &Arc<Self>,
        name: &str,
        request: &command::StartRequest,
    ) -> Result<CommandRelay, OpenError> {
        let stream = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 2;
        if stream > kotoyose_protocol::MAX_STREAM {
            return Err(OpenError::Unavailable(name.to_owned()));
        }
        let payload =
            serde_json::to_value(request).map_err(|_| OpenError::Unavailable(name.to_owned()))?;
        let (tx, rx) = mpsc::channel(MAILBOX);
        let (generation, outbox) = {
            // 登録と世代の取得を一緒に行い、つなぎ直しで古い窓口が確実に閉じるようにする。
            match self.child_feature(name, command::FEATURE) {
                ChildFeature::Offline => return Err(OpenError::Offline(name.to_owned())),
                ChildFeature::Unsupported => return Err(OpenError::Unsupported(name.to_owned())),
                ChildFeature::Supported => {}
            }
            let (generation, outbox) = self
                .feature_target(name, command::FEATURE)
                .ok_or_else(|| OpenError::Offline(name.to_owned()))?;
            self.command_mailboxes
                .lock()
                .expect("command mailboxes")
                .insert((name.to_owned(), stream), tx);
            (generation, outbox)
        };
        let relay = CommandRelay {
            hub: self.clone(),
            name: name.to_owned(),
            generation,
            stream,
            outbox,
            rx,
            terminal: false,
            cancelled: false,
        };
        // 送れなければ、窓口を捨てる (`Drop` が登録を外す。終端でないので取消も試みるが、送れない)。
        relay
            .outbox
            .send(Frame {
                stream,
                kind: command::START.into(),
                payload,
            })
            .await
            .map_err(|_| OpenError::Unavailable(name.to_owned()))?;
        Ok(relay)
    }

    /// Child から届いた command 系の frame を、その stream の窓口へ渡す。窓口が無ければ読み捨てる。
    pub(crate) async fn deliver_command_frame(&self, name: &str, frame: Frame) {
        let key = (name.to_owned(), frame.stream);
        let terminal = matches!(frame.kind.as_str(), command::EXIT | command::ERROR);
        let tx = self
            .command_mailboxes
            .lock()
            .expect("command mailboxes")
            .get(&key)
            .cloned();
        let Some(tx) = tx else { return };
        let delivered = tx.send_timeout(frame, DELIVER_LIMIT).await.is_ok();
        if terminal || !delivered {
            // 終端のあとの frame は無い。渡せなかったときは窓口を閉じて、受け取り側に切れたと伝える。
            self.command_mailboxes
                .lock()
                .expect("command mailboxes")
                .remove(&key);
        }
    }
}

/// 1 本のコマンドの stream。終端を受け取る前に捨てると、Child へ取消を送る (取れなければ Child が切れたときに止まる)。
pub(crate) struct CommandRelay {
    hub: Arc<ChildHub>,
    name: String,
    generation: String,
    stream: u64,
    outbox: mpsc::Sender<Frame>,
    rx: mpsc::Receiver<Frame>,
    terminal: bool,
    cancelled: bool,
}

impl CommandRelay {
    /// 次の 1 件。Child が切れた・つなぎ直した・終端のあとなら `None`。知らない kind は読み飛ばす。
    pub(crate) async fn recv(&mut self) -> Option<CommandMessage> {
        loop {
            if self.terminal {
                return None;
            }
            let frame = self.rx.recv().await?;
            if let Some(message) = parse(frame) {
                self.terminal =
                    matches!(message, CommandMessage::Exit(_) | CommandMessage::Error(_));
                return Some(message);
            }
        }
    }

    /// 待たずに、すでに着いている次の 1 件 (取消のあとの、取りこぼしの回収に使う)。終端のあと・空なら `None`。
    pub(crate) fn try_recv(&mut self) -> Option<CommandMessage> {
        loop {
            if self.terminal {
                return None;
            }
            let frame = self.rx.try_recv().ok()?;
            if let Some(message) = parse(frame) {
                self.terminal =
                    matches!(message, CommandMessage::Exit(_) | CommandMessage::Error(_));
                return Some(message);
            }
        }
    }

    /// Child に取消を送る (プロセスツリーごと止まる。取消のあとの出力は Child が捨てる)。送れなくても良い。
    pub(crate) async fn cancel(&mut self) {
        if self.terminal || self.cancelled {
            return;
        }
        self.cancelled = true;
        self.close();
        if self.hub.is_current(&self.name, &self.generation) {
            let sent = self
                .outbox
                .send_timeout(
                    Frame {
                        stream: self.stream,
                        kind: command::CANCEL.into(),
                        payload: json!({}),
                    },
                    CANCEL_SEND_LIMIT,
                )
                .await;
            // 詰まって入らなかったら、あとから送り直す (Child が止めそこねたコマンドを残さない)。
            if matches!(sent, Err(mpsc::error::SendTimeoutError::Timeout(_))) {
                resend_cancel(self.outbox.clone(), self.stream);
            }
        }
    }

    fn close(&self) {
        self.hub
            .command_mailboxes
            .lock()
            .expect("command mailboxes")
            .remove(&(self.name.clone(), self.stream));
    }
}

impl Drop for CommandRelay {
    fn drop(&mut self) {
        self.close();
        if !self.terminal && !self.cancelled && self.hub.is_current(&self.name, &self.generation) {
            // 保存済みの送信口を使い、同名の新しい Child の同じ番号の stream を止めない (世代を確かめている)。
            let sent = self.outbox.try_send(Frame {
                stream: self.stream,
                kind: command::CANCEL.into(),
                payload: json!({}),
            });
            if matches!(sent, Err(mpsc::error::TrySendError::Full(_))) {
                resend_cancel(self.outbox.clone(), self.stream);
            }
        }
    }
}

fn error_message(payload: &Value) -> String {
    payload
        .get("message")
        .and_then(Value::as_str)
        .map(|message| {
            message
                .chars()
                .filter(|c| !c.is_control())
                .take(300)
                .collect()
        })
        .filter(|message: &String| !message.is_empty())
        .unwrap_or_else(|| "The Child could not run the command".to_owned())
}

/// frame を 1 件に読む。知らない kind は `None` (読み飛ばす)。
fn parse(frame: Frame) -> Option<CommandMessage> {
    Some(match frame.kind.as_str() {
        command::STATUS => serde_json::from_value(frame.payload)
            .map_or(CommandMessage::Invalid, CommandMessage::Started),
        command::OUTPUT => serde_json::from_value::<command::Output>(frame.payload)
            .ok()
            .and_then(|output| output.decode())
            .map_or(CommandMessage::Invalid, CommandMessage::Output),
        // 知らない終わり方は「失われた」として扱う。
        command::EXIT => {
            CommandMessage::Exit(serde_json::from_value(frame.payload).unwrap_or(Exit {
                status: command::ExitStatus::Lost,
                exit_code: None,
                signal: None,
                dropped_bytes: 0,
                reason: None,
            }))
        }
        command::ERROR => CommandMessage::Error(error_message(&frame.payload)),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::child_hub::ChildHelloInfo;
    use serde_json::json;

    fn request() -> command::StartRequest {
        command::StartRequest {
            command_id: "cmd_0000000000000001".into(),
            command: "true".into(),
            root: "/work".into(),
            cwd: None,
            timeout_seconds: 60,
            output_limit_bytes: 1024,
        }
    }

    fn connect(
        hub: &Arc<ChildHub>,
        name: &str,
        features: &[&str],
    ) -> (String, mpsc::Receiver<Frame>) {
        let (tx, rx) = mpsc::channel(16);
        let generation = hub.register_child_with_info(
            name,
            tx,
            Some(ChildHelloInfo {
                features: features.iter().map(|f| (*f).to_owned()).collect(),
                ..ChildHelloInfo::default()
            }),
        );
        (generation, rx)
    }

    fn mailboxes(hub: &ChildHub) -> usize {
        hub.command_mailboxes.lock().unwrap().len()
    }

    #[tokio::test]
    async fn only_a_child_that_advertises_commands_is_opened_and_each_refusal_has_a_reason() {
        let hub = Arc::new(ChildHub::default());
        assert_eq!(
            hub.open_command("none", &request()).await.err(),
            Some(OpenError::Offline("none".into()))
        );
        let (_, mut old) = connect(&hub, "old", &["folders/1"]);
        let error = hub.open_command("old", &request()).await.err().unwrap();
        assert_eq!(error, OpenError::Unsupported("old".into()));
        assert!(error.to_string().contains("policy turns them off"));
        assert!(old.try_recv().is_err(), "nothing is sent to an old Child");
        assert_eq!(mailboxes(&hub), 0);
        let (_, mut new) = connect(&hub, "new", &[command::FEATURE]);
        let relay = hub.open_command("new", &request()).await.unwrap();
        let start = new.try_recv().unwrap();
        assert_eq!(start.kind, command::START);
        assert_eq!(start.payload["root"], "/work");
        assert!(start.stream >= 2);
        assert_eq!(mailboxes(&hub), 1);
        drop(relay);
        assert_eq!(mailboxes(&hub), 0);
        // 終端でない窓口を捨てると、同じ stream へ取消を送る。
        let cancel = new.try_recv().unwrap();
        assert_eq!(
            (cancel.kind.as_str(), cancel.stream),
            (command::CANCEL, start.stream)
        );
    }

    #[tokio::test]
    async fn a_terminal_frame_closes_the_mailbox_and_later_frames_are_dropped() {
        let hub = Arc::new(ChildHub::default());
        let (_, mut child) = connect(&hub, "c", &[command::FEATURE]);
        let mut relay = hub.open_command("c", &request()).await.unwrap();
        let stream = child.try_recv().unwrap().stream;
        let send = |kind: &str, payload: Value| Frame {
            stream,
            kind: kind.into(),
            payload,
        };
        hub.handle_incoming_frame(
            "c",
            send(
                command::STATUS,
                json!({"state":"started","cwd":"/work","shell":"sh"}),
            ),
        )
        .await
        .unwrap();
        hub.handle_incoming_frame("c", send("command_unheard_of", json!({})))
            .await
            .unwrap();
        hub.handle_incoming_frame(
            "c",
            send(command::EXIT, json!({"status":"exited","exit_code":0})),
        )
        .await
        .unwrap();
        hub.handle_incoming_frame(
            "c",
            send(
                command::OUTPUT,
                serde_json::to_value(command::Output::new(b"late")).unwrap(),
            ),
        )
        .await
        .unwrap();
        assert_eq!(mailboxes(&hub), 0, "the terminal frame closed the mailbox");
        assert!(matches!(
            relay.recv().await,
            Some(CommandMessage::Started(_))
        ));
        assert!(
            matches!(relay.recv().await, Some(CommandMessage::Exit(exit)) if exit.exit_code == Some(0))
        );
        assert_eq!(relay.recv().await, None);
        // 終端のあとの捨ては、取消を送らない。
        drop(relay);
        assert!(child.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_dropped_link_or_a_reconnect_closes_the_relay_and_a_stale_relay_sends_nothing() {
        let hub = Arc::new(ChildHub::default());
        let (generation, mut first) = connect(&hub, "c", &[command::FEATURE]);
        let mut relay = hub.open_command("c", &request()).await.unwrap();
        let _ = first.try_recv().unwrap();
        hub.disconnect("c", &generation);
        assert_eq!(relay.recv().await, None);
        assert_eq!(mailboxes(&hub), 0);

        // つなぎ直した新しい Child へ、古い窓口の取消が紛れ込まない。
        let (_, mut second) = connect(&hub, "c", &[command::FEATURE]);
        let mut stale = hub.open_command("c", &request()).await.unwrap();
        let stale_stream = second.try_recv().unwrap().stream;
        let (_, mut third) = connect(&hub, "c", &[command::FEATURE]);
        assert_eq!(stale.recv().await, None);
        stale.cancel().await;
        drop(stale);
        drop(relay);
        assert!(
            third.try_recv().is_err(),
            "stream {stale_stream} belonged to the old link"
        );
    }

    /// 取消が、詰まった送信口に入らなくても、あとから送り直されて Child に届く。
    #[tokio::test(start_paused = true)]
    async fn a_cancel_that_did_not_fit_is_resent_until_the_child_reads_it() {
        let hub = Arc::new(ChildHub::default());
        let (tx, mut child) = mpsc::channel(1);
        hub.register_child_with_info(
            "c",
            tx,
            Some(ChildHelloInfo {
                features: vec![command::FEATURE.to_owned()],
                ..ChildHelloInfo::default()
            }),
        );
        // 開始の frame が送信口を埋めたままなので、取消は入らず、時間切れになる。
        let mut relay = hub.open_command("c", &request()).await.unwrap();
        relay.cancel().await;
        let start = child.recv().await.unwrap();
        assert_eq!(start.kind, command::START);
        // Child が読み始めたので、送り直しが届く。
        let cancel = tokio::time::timeout(Duration::from_secs(30), child.recv())
            .await
            .expect("the cancel was never resent")
            .unwrap();
        assert_eq!(
            (cancel.kind.as_str(), cancel.stream),
            (command::CANCEL, start.stream)
        );
    }
}
