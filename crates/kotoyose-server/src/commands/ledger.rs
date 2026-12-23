//! 台帳 (メモリ) と、表 `background_commands`・親の会話への通知の橋渡し。
//!
//! - 開始と終わりを表へ書く。どちらも冪等な書き込みで、前後しても終わった行が残る (`SessionRepository`)。
//! - 終わりは `Entry::finish` から `announce` を 1 度呼ぶだけ。親の会話へ `notify` し、表へ書いてから、
//!   起こせるものは `try_wake` する (連続の上限は委譲の起床と共有)。
//! - 再起動 (`recover`): 実行中のまま残った行を `lost` にし、残ったプロセスを止め、親へ渡っていない終わりを
//!   (起こさずに) 通知の待ち行列へ戻す。
use super::{Entry, Progress, Snapshot, Status, TAIL_MAX, shown};
use crate::{
    ADMIN_OWNER,
    delegation::{COMMAND_NOTICE_TAIL_CHARS, CommandNotice, Notice, NoticeKind, TaskStatus},
    state::AppState,
};
use chrono::{DateTime, Utc};
use kotoyose_storage::BackgroundCommand;
use std::{
    sync::{Arc, Weak, atomic::Ordering},
    time::Duration,
};

/// 表への 1 回の書き込みを待つ上限 (表が詰まっても終わりの処理を止めない)。
const WRITE_LIMIT: Duration = Duration::from_secs(10);

impl Entry {
    pub(super) fn is_stored_in(&self, key: &str) -> bool {
        self.key == key
    }

    fn removed_flag(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.removed.clone()
    }

    fn state(&self) -> Option<Arc<AppState>> {
        self.sink.get().and_then(Weak::upgrade)
    }

    /// 表の 1 行ぶん。終わっていれば、伏せ済みの出力の末尾も持つ。
    pub(super) fn record(&self) -> BackgroundCommand {
        let progress = self.progress.lock().unwrap();
        self.record_of(&progress)
    }

    /// 指定した進み具合から作る行 (終わりを台帳へ反映する前に、表へ書くために使う)。
    fn record_of(&self, progress: &Progress) -> BackgroundCommand {
        let (status, exit_code, signal, ended_at) = (
            progress.status,
            progress.exit_code,
            progress.signal,
            progress.ended_at,
        );
        let pid = self.pid.load(Ordering::SeqCst);
        BackgroundCommand {
            id: self.id.clone(),
            owner: self.owner.clone(),
            conversation_key: self.key.clone(),
            label: self.label.clone(),
            command: self.command.clone(),
            place: self.place.clone(),
            cwd: self.cwd.clone(),
            status: status.as_str().to_owned(),
            exit_code,
            signal,
            started_at: self.started_at,
            ended_at,
            delivered_at: None,
            output_tail: (status != Status::Running).then(|| self.tail_text(TAIL_MAX)),
            output_bytes: i64::try_from(self.output.total()).unwrap_or(i64::MAX),
            truncated: self.output.truncated(),
            pgid: (pid != 0).then(|| i32::try_from(pid).ok()).flatten(),
            proc_token: self.proc_token.get().cloned(),
            host: self.host.clone(),
            stopped_by: (status == Status::Killed)
                .then(|| self.stopped_by.get().map(|by| (*by).to_owned()))
                .flatten(),
        }
    }

    /// 開始した行を表へ書く (終わりの書き込みが先に着いても行は戻らない)。終わりの書き込みは、これが済むのを待つ。
    pub(super) fn persist_started(&self) {
        let Some(state) = self.state() else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let row = self.record();
        let removed = self.removed_flag();
        let handle = runtime.spawn(async move {
            // 書き込みが走る前に会話が消されたら、消した行を作り直さない。
            if removed.load(Ordering::SeqCst) {
                return;
            }
            if let Err(error) = state.sessions.insert_command(&row).await {
                tracing::warn!(%error, command = %row.id, "recording a started command failed");
            }
        });
        *self.started_write.lock().unwrap() = Some(handle);
    }

    /// 終わりを表へ書き、親の会話へ通知を積む。書き終わるまで返らない (`WorkGuard` はその後に手放す)。
    /// 起こすかどうかを返す (書いたあとで、呼び出し側が `done` を立ててから起こす)。
    ///
    /// 会話の削除と行き違ったときは、書かずに行を消す (消した行を戻さない)。
    pub(super) async fn announce(&self, ended: &Progress) -> bool {
        let Some(state) = self.state() else {
            return false;
        };
        // 開始の書き込みが先に済むのを待つ (削除のあとに挿入が着いて、行が復活しないように)。
        let started = self.started_write.lock().unwrap().take();
        if let Some(handle) = started {
            let _ = tokio::time::timeout(WRITE_LIMIT, handle).await;
        }
        let delete = async || {
            if let Err(error) = state
                .sessions
                .delete_commands(std::slice::from_ref(&self.id))
                .await
            {
                tracing::warn!(%error, command = %self.id, "removing a command row failed");
            }
        };
        if self.removed.load(Ordering::SeqCst) {
            delete().await;
            return false;
        }
        let row = self.record_of(ended);
        let wake = row.owner == ADMIN_OWNER
            && matches!(
                Status::parse(&row.status),
                Some(Status::Exited | Status::Timeout)
            );
        // 通知は、待っている側を起こす前に積む (結果を読んだ側の印が、通知より先に着かないように)。
        if row.owner == ADMIN_OWNER {
            state.delegation.notify(
                &row.owner,
                &row.conversation_key,
                command_notice(&row, wake),
            );
        }
        match tokio::time::timeout(WRITE_LIMIT, state.sessions.finish_command(&row)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(%error, command = %row.id, "recording a finished command failed");
            }
            Err(_) => tracing::warn!(command = %row.id, "recording a finished command timed out"),
        }
        // 書いている間に会話が消されていたら、書いた行も消す。
        if self.removed.load(Ordering::SeqCst) {
            delete().await;
            return false;
        }
        wake
    }

    /// 起こす。`announce` のあと、終わりを知らせてから呼ぶ。
    pub(super) fn wake_parent(&self) {
        let Some(state) = self.state() else { return };
        if !self.removed.load(Ordering::SeqCst) {
            state.delegation.try_wake(&state, &self.owner, &self.key);
        }
    }
}

/// 終わったコマンドの通知。`wake` は自動起床の対象にするか。
pub(crate) fn command_notice(row: &BackgroundCommand, wake: bool) -> Notice {
    let tail = row.output_tail.as_deref().unwrap_or_default();
    // 末尾の `COMMAND_NOTICE_TAIL_CHARS` 文字だけ。
    let skip = tail
        .chars()
        .count()
        .saturating_sub(COMMAND_NOTICE_TAIL_CHARS);
    let start = tail
        .char_indices()
        .nth(skip)
        .map_or(tail.len(), |(at, _)| at);
    let output = tail[start..].to_owned();
    let status = match (row.status.as_str(), row.exit_code) {
        ("exited", Some(0)) => TaskStatus::Completed,
        ("killed", _) => TaskStatus::Cancelled,
        _ => TaskStatus::Failed,
    };
    Notice {
        kind: NoticeKind::Command(CommandNotice {
            status: row.status.clone(),
            exit_code: row.exit_code,
            signal: row.signal,
            output,
            truncated: row.truncated || start > 0,
            stopped_by: row.stopped_by.clone(),
        }),
        task_id: row.id.clone(),
        label: row.label.clone().unwrap_or_else(|| row.id.clone()),
        conversation_id: String::new(),
        status,
        text: String::new(),
        earlier_text_omitted: false,
        error: None,
        worktree: None,
        wake,
    }
}

impl Snapshot {
    /// 表の行から。再起動後や台帳から外れたあとの `command_status` が使う。`tail` は末尾のバイト数 (`None` なら付けない)。
    pub(crate) fn from_row(row: &BackgroundCommand, tail: Option<usize>) -> Self {
        Self {
            id: row.id.clone(),
            label: row.label.clone(),
            command: shown(&row.command),
            status: Status::parse(&row.status).unwrap_or(Status::Lost),
            exit_code: row.exit_code,
            signal: row.signal,
            started_at: row.started_at,
            ended_at: row.ended_at,
            // 台帳の外の古い行でも、知っている名前だけを返す (`child:<名>` は Child の名前まで)。
            place: if row.place == "isolated" || row.place.starts_with("child:") {
                row.place.clone()
            } else {
                "local".to_owned()
            },
            cwd: row.cwd.clone(),
            output_bytes: u64::try_from(row.output_bytes).unwrap_or(0),
            truncated: row.truncated,
            tail: tail.map(|n| last_bytes(row.output_tail.as_deref().unwrap_or_default(), n)),
            stopped_by: row.stopped_by.clone(),
        }
    }
}

/// 末尾 `n` バイト以内 (文字の途中では切らない)。
fn last_bytes(text: &str, n: usize) -> String {
    if text.len() <= n {
        return text.to_owned();
    }
    text[text.ceil_char_boundary(text.len() - n)..].to_owned()
}

// ---- 再起動後に残ったプロセス ------------------------------------------------------------------

/// プロセス (プロセスグループの先頭) を見分ける印。boot id と起動時刻。pid の使い回しや、再起動後の別のプロセスと
/// 取り違えないために、起動の直後に表へ残す。Linux 以外では作れず、残ったプロセスは止めない。
#[cfg(target_os = "linux")]
pub(super) fn process_token(pid: u32) -> Option<String> {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(format!("{}:{}", boot.trim(), read_stat(pid)?.start))
}

#[cfg(not(target_os = "linux"))]
pub(super) fn process_token(_: u32) -> Option<String> {
    None
}

#[cfg(target_os = "linux")]
struct Stat {
    /// プロセスグループ。
    group: u32,
    /// 起動してからの時刻 (clock ticks)。
    start: u64,
}

/// `/proc/<pid>/stat` の 5 番目 (pgrp) と 22 番目 (starttime)。コマンド名は括弧の中に空白や括弧を含みうるので、最後の `) ` から数える。
#[cfg(target_os = "linux")]
fn read_stat(pid: u32) -> Option<Stat> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, rest) = text.rsplit_once(") ")?;
    let fields: Vec<&str> = rest.split(' ').collect();
    Some(Stat {
        group: fields.get(2)?.parse().ok()?,
        start: fields.get(19)?.parse().ok()?,
    })
}

/// 環境に、このコマンドの印 (`KOTOYOSE_COMMAND_ID=<id>`) があるか。実行 (`exec`) しても環境は引き継がれる。
#[cfg(target_os = "linux")]
fn has_marker(pid: u32, id: &str) -> bool {
    let expected = format!("{}={id}", kotoyose_runtime::isolation::COMMAND_ID_ENV);
    std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|bytes| {
        bytes
            .split(|b| *b == 0)
            .any(|var| var == expected.as_bytes())
    })
}

/// `kill_marked` が `/proc` を見直す上限。止めている間の fork を拾う。
#[cfg(target_os = "linux")]
const MARKED_ROUNDS: usize = 5;

/// 環境にこのコマンドの印があるプロセスを、プロセスグループに関係なく止める (`timeout` や `setsid` で離れたもの)。
/// 見つからなくなるまで繰り返し (上限 `MARKED_ROUNDS`)、止めた数を返す。Host 自身と pid 1 以下は対象にしない。
/// 環境を読めないプロセスと、環境を消して起動したプロセスは止めない。`/proc` を同期で読むので、async からは
/// `spawn_blocking` で呼ぶ。
#[cfg(target_os = "linux")]
pub(super) fn kill_marked(id: &str) -> usize {
    let me = std::process::id();
    let mut stopped = std::collections::HashSet::new();
    for _ in 0..MARKED_ROUNDS {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            break;
        };
        let mut found = false;
        for pid in entries
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        {
            if pid <= 1 || pid == me || !has_marker(pid, id) {
                continue;
            }
            if let Some(start) = kill_if_marked(pid, id) {
                found = true;
                stopped.insert((pid, start));
            }
        }
        if !found {
            break;
        }
        // KILL が効くまで少し待ってから見直す。
        std::thread::sleep(Duration::from_millis(5));
    }
    if !stopped.is_empty() {
        tracing::info!(
            command = %id,
            count = stopped.len(),
            "stopped processes a command left outside its process group"
        );
    }
    stopped.len()
}

#[cfg(not(target_os = "linux"))]
pub(super) fn kill_marked(_: &str) -> usize {
    0
}

/// 印を確かめ直して KILL を送る。送れたら、そのプロセスの起動時刻を返す。
/// 確かめてから送るまでに pid が別のプロセスへ使い回されないよう、先に pidfd を開く。
/// pidfd を使えないカーネルや seccomp では、送る直前に起動時刻を照合する。
#[cfg(target_os = "linux")]
fn kill_if_marked(pid: u32, id: &str) -> Option<u64> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    let raw = libc::pid_t::try_from(pid).ok()?;
    let start = read_stat(pid)?.start;
    // SAFETY: 引数は pid と flags (0) だけで、メモリを渡さない。
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, raw, 0) };
    let sent = if fd >= 0 {
        // SAFETY: `pidfd_open` が返した、自分が所有する fd。
        let fd = unsafe { OwnedFd::from_raw_fd(RawFd::try_from(fd).ok()?) };
        has_marker(pid, id) && {
            // SAFETY: 有効な pidfd へ signal を送る。siginfo は渡さない (null)。
            let result = unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    fd.as_raw_fd(),
                    libc::SIGKILL,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                )
            };
            result == 0
        }
    } else {
        matches!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ENOSYS | libc::EPERM)
        ) && has_marker(pid, id)
            && read_stat(pid).is_some_and(|stat| stat.start == start)
            // SAFETY: 1 より大きい pid への送信。直前に印と起動時刻を確かめた。
            && unsafe { libc::kill(raw, libc::SIGKILL) } == 0
    };
    sent.then_some(start)
}

/// Host の再起動の前に動いていた行のプロセスが、まだ生きていれば止める。止めたら真。
/// 元のプロセスグループは、他人のプロセスを止めないよう、次の全部が合うときだけ止める。Child の上のコマンドの行 (`place` が `child:`) は
/// Host のプロセスではないので、常に止めない (Child は Host との接続が切れたときに自分で止める)。
/// - 表に pgid と印がある (起動の直後に記録したもの)。pgid は 1 より大きい。
/// - 今の `/proc/<pgid>` の印 (boot id と起動時刻) が、記録したものと同じ。
/// - そのプロセスがプロセスグループの先頭 (`pgrp == pid`) である。
/// - 環境に、この行の ID の印がある (`exec` しても残る)。
///
/// そのあと、行の boot id が今と同じなら、先頭が既に居なくても、この行の ID の印があるプロセスを止める
/// (`kill_marked`)。ID は乱数 (UUID v4) なので、無関係のプロセスは持たない。
#[cfg(target_os = "linux")]
pub(crate) fn stop_leftover(row: &BackgroundCommand) -> bool {
    // Child の上のコマンドは Host のプロセスではない。pgid や印が (たまたま) 合っても、止めない。
    if row.place.starts_with("child:") {
        return false;
    }
    let (Some(pgid), Some(token)) = (row.pgid, row.proc_token.as_deref()) else {
        return false;
    };
    let Ok(pid) = u32::try_from(pgid) else {
        return false;
    };
    if pid <= 1 {
        return false;
    }
    let verified = process_token(pid).as_deref() == Some(token)
        && read_stat(pid).is_some_and(|stat| stat.group == pid)
        && has_marker(pid, &row.id);
    if verified {
        kotoyose_runtime::isolation::kill_tree(Some(pid));
    }
    let same_boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").is_ok_and(|boot| {
        token
            .split_once(':')
            .is_some_and(|(recorded, _)| recorded == boot.trim())
    });
    let marked = if same_boot { kill_marked(&row.id) } else { 0 };
    verified || marked > 0
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn stop_leftover(_: &BackgroundCommand) -> bool {
    false
}

/// 起動時に 1 度呼ぶ (待ち受けの前)。
pub async fn recover(state: &Arc<AppState>) {
    recover_with(state, &state.commands).await;
}

/// 実行中のまま残った行のうち、持ち主の Host がもういないものを `lost` にして、残りのプロセスを止める。
/// 生きている別の Host (同じ DB と出力の親を使う) の行には触らない。そのうえで、親へ渡っていない終わりを
/// 通知の待ち行列へ戻す (起こさない。次の送信で渡る)。
pub(super) async fn recover_with(state: &Arc<AppState>, commands: &super::Commands) {
    let now = Utc::now();
    match dead_hosts(state, commands).await {
        Some(dead) => match state.sessions.lose_running_commands(now, &dead).await {
            Ok(lost) if !lost.is_empty() => {
                let total = lost.len();
                let stopped = tokio::task::spawn_blocking(move || {
                    lost.iter().filter(|row| stop_leftover(row)).count()
                })
                .await
                .unwrap_or(0);
                tracing::info!(
                    total,
                    stopped,
                    "commands left running by the previous run are now lost"
                );
            }
            Ok(_) => {}
            Err(error) => tracing::error!(%error, "marking commands lost failed"),
        },
        None => tracing::warn!(
            "the command output folder is not usable, so running command rows are left as they are"
        ),
    }
    let since = now - chrono::Duration::from_std(commands.limits().retention).unwrap_or_default();
    match state
        .sessions
        .undelivered_commands(ADMIN_OWNER, since)
        .await
    {
        Ok(rows) => {
            for row in &rows {
                state.delegation.notify(
                    &row.owner,
                    &row.conversation_key,
                    command_notice(row, false),
                );
            }
        }
        Err(error) => tracing::error!(%error, "restoring command notices failed"),
    }
    if let Err(error) = state.sessions.purge_commands_ended_before(since).await {
        tracing::warn!(%error, "purging old command rows failed");
    }
}

/// 実行中の行を持つ Host のうち、もういないと言い切れるもの。出力の置き場を使えなければ判断できないので `None`。
async fn dead_hosts(state: &Arc<AppState>, commands: &super::Commands) -> Option<Vec<String>> {
    let store = commands.store().ok()?;
    let hosts = match state.sessions.running_command_hosts().await {
        Ok(hosts) => hosts,
        Err(error) => {
            tracing::error!(%error, "listing the hosts of running commands failed");
            return None;
        }
    };
    tokio::task::spawn_blocking(move || {
        hosts
            .into_iter()
            .filter(|host| store.host_is_gone(host))
            .collect()
    })
    .await
    .ok()
}

impl super::Commands {
    /// 保持の時間を過ぎた行を表から消す (再起動で台帳から外れた行も含む)。
    pub(super) async fn purge_expired_rows(&self, now: DateTime<Utc>) {
        let Some(state) = self.sink.get().and_then(Weak::upgrade) else {
            return;
        };
        let cutoff = now - chrono::Duration::from_std(self.limits.retention).unwrap_or_default();
        if let Err(error) = state.sessions.purge_commands_ended_before(cutoff).await {
            tracing::warn!(%error, "purging old command rows failed");
        }
    }
}
