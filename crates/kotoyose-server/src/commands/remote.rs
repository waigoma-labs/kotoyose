//! Child の上で動くコマンドの見張り。実行は Child (`child-app`) が行い、Host は台帳・出力の保存・通知・取消を扱う。
//!
//! Host の上のコマンド (`run.rs`) と同じ `Entry` と `Entry::finish` を使うので、表・通知・起床・Console の一覧と取消は
//! 同じ経路に載る。違いは次のとおり。
//!
//! - 出力は Child が `command_output` で送る。Host が保存し、伏せるのは Host の `Redactor` (Child は伏せない)。
//! - 取消・時間切れ・drain は `command_cancel` を送る。Child はツリーごと止め、**そのあとの frame は返さない**ので、
//!   Host は送った時点で終わりの状態を決める。
//! - 時間は Child も数える (`timeout` を返す)。Host は少し余裕を持って自分でも数え、Child が応えなければ取り消す。
//! - Child が切れる・つなぎ直す・窓口が詰まると、`lost`。Child も切れたときにツリーごと止める。
//! - pid・プロセスの印は持たない (Host のプロセスではない)。再起動の後の残りの掃除 (`stop_leftover`) は pid の無い行には何もしない。
use super::{Entry, Status, Stop};
use crate::{
    child_hub::ChildHub,
    child_hub_commands::{CommandMessage, CommandRelay},
    work_gauge::WorkGuard,
};
use kotoyose_protocol::command::{self, ExitStatus};
use std::{sync::Arc, time::Duration};
use tokio::{sync::watch, time::Instant};

/// Child が検査して起動するまで待つ上限。
const START_WAIT: Duration = Duration::from_secs(20);
/// Child が時間切れを自分で返すのを待つ余裕。超えたら Host が取り消す。
const TIMEOUT_GRACE: Duration = Duration::from_secs(15);

pub(super) async fn open(
    hub: &Arc<ChildHub>,
    name: &str,
    request: &command::StartRequest,
) -> Result<CommandRelay, String> {
    hub.open_command(name, request)
        .await
        .map_err(|error| error.to_string())
}

/// Child の「起動した」(`command_status`) を待つ。断られたら、その理由を返す。
pub(super) async fn await_started(mut relay: CommandRelay) -> Result<CommandRelay, String> {
    match tokio::time::timeout(START_WAIT, relay.recv()).await {
        Ok(Some(CommandMessage::Started(_))) => Ok(relay),
        Ok(Some(CommandMessage::Error(message))) => Err(message),
        Ok(Some(CommandMessage::Output(_) | CommandMessage::Exit(_) | CommandMessage::Invalid)) => {
            relay.cancel().await;
            Err("The Child answered the command in an unexpected way".into())
        }
        Ok(None) => Err("The Child disconnected before it started the command".into()),
        Err(_) => {
            relay.cancel().await;
            Err("The Child did not start the command in time".into())
        }
    }
}

enum End {
    /// Child が終わりを返した。
    Reported(command::Exit),
    /// Host が止めた (取消・利用者の取消・drain)。Child へ取消を送った。
    Stopped(Stop),
    /// Host の持つ時間を過ぎた。Child へ取消を送った。
    Timeout,
    /// Child が起動後に続けられないと返した (利用者に見せる理由つき)。
    Failed(String),
    /// Child が切れた・つなぎ直した・窓口が詰まった。
    Disconnected,
}

/// コマンドを終わるまで見張り、状態を確定する。
pub(super) async fn supervise(
    entry: Arc<Entry>,
    work: WorkGuard,
    mut draining: watch::Receiver<bool>,
    mut relay: CommandRelay,
    mut stop: watch::Receiver<Option<Stop>>,
) {
    let deadline = Instant::now() + entry.timeout + TIMEOUT_GRACE;
    let mut watching = true;
    // 起動の前に drain が始まっていたら、すぐ止める。
    let drained = *draining.borrow_and_update();
    let end = loop {
        if drained {
            relay.cancel().await;
            break End::Stopped(Stop::Lost);
        }
        tokio::select! {
            biased;
            changed = stop.changed() => match changed {
                Ok(()) => {
                    // 値を取り出してから待つ (`Ref` を持ったまま `await` しない)。
                    let requested = *stop.borrow_and_update();
                    if let Some(reason) = requested {
                        relay.cancel().await;
                        break End::Stopped(reason);
                    }
                }
                // 取消の送り口が無くなった (起きない)。放っておくと空回りするので止める。
                Err(_) => {
                    relay.cancel().await;
                    break End::Stopped(Stop::Lost);
                }
            },
            () = tokio::time::sleep_until(deadline) => {
                relay.cancel().await;
                break End::Timeout;
            },
            changed = draining.changed(), if watching => match changed {
                Ok(()) => {
                    if *draining.borrow_and_update() {
                        relay.cancel().await;
                        break End::Stopped(Stop::Lost);
                    }
                }
                Err(_) => watching = false,
            },
            message = relay.recv() => match message {
                Some(CommandMessage::Output(data)) => store(&entry, &data),
                // 起動の確認は済んでいる。重ねて来ても何もしない。
                Some(CommandMessage::Started(_)) => {}
                Some(CommandMessage::Exit(exit)) => break End::Reported(exit),
                Some(CommandMessage::Error(message)) => {
                    tracing::warn!(command = %entry.id, %message, "the Child could not keep the command running");
                    break End::Failed(message);
                }
                Some(CommandMessage::Invalid) => {
                    tracing::warn!(command = %entry.id, "the Child sent an unreadable command frame");
                    relay.cancel().await;
                    break End::Failed("The Child sent an unreadable frame".into());
                }
                None => {
                    tracing::warn!(command = %entry.id, "the Child link closed while the command was running");
                    break End::Disconnected;
                }
            },
        }
    };
    // 止める前に着いていた出力は残す (取消の合図と同時に届いたものを落とさない)。取消と終わりが行き違い、
    // 終わりの frame が先に着いていたら、Host が決めた状態ではなく Child が見た本当の終わりを使う。
    let end = if matches!(end, End::Reported(_) | End::Disconnected) {
        end
    } else {
        let mut late = None;
        while let Some(message) = relay.try_recv() {
            match message {
                CommandMessage::Output(data) => store(&entry, &data),
                CommandMessage::Exit(exit) => late = Some(exit),
                _ => {}
            }
        }
        late.map_or(end, End::Reported)
    };
    let (status, code, signal) = match end {
        End::Reported(exit) => {
            entry
                .output
                .note_dropped(exit.dropped_bytes.min(MAX_DROPPED_BYTES));
            if let Some(reason) = exit.reason.as_deref() {
                note(&entry, reason);
            }
            match exit.status {
                ExitStatus::Exited => (Status::Exited, exit.exit_code, exit.signal),
                ExitStatus::Timeout => (Status::Timeout, None, None),
                ExitStatus::Lost => (Status::Lost, None, None),
            }
        }
        End::Stopped(Stop::Cancelled | Stop::User) => (Status::Killed, None, None),
        End::Failed(message) => {
            note(&entry, &message);
            (Status::Lost, None, None)
        }
        End::Stopped(Stop::Lost) | End::Disconnected => (Status::Lost, None, None),
        End::Timeout => (Status::Timeout, None, None),
    };
    entry.finish(status, code, signal).await;
    // 終わりを確定してから `WorkGuard` を手放す (更新はそのあとに進める)。
    drop(work);
}

/// Child が申告した、捨てた出力のバイト数の上限 (1 PiB)。これより大きい値は壊れた値で、合計をあふれさせない。
const MAX_DROPPED_BYTES: u64 = 1 << 50;

/// 利用者と agent が出力の末尾で読めるよう、Child が示した理由を 1 行で添える (制御文字は除き、長さを切る)。
fn note(entry: &Entry, reason: &str) {
    let reason: String = reason
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(300)
        .collect();
    if !reason.trim().is_empty() {
        store(entry, format!("\n[{}]\n", reason.trim()).as_bytes());
    }
}

fn store(entry: &Entry, data: &[u8]) {
    if let Err(error) = entry.output.write(data) {
        // 保存できなくても、読み捨てて続ける (止めると Child の送りが詰まる)。
        tracing::warn!(command = %entry.id, %error, "could not store the command output");
    }
}
