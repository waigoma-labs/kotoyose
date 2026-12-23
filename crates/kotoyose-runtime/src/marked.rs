//! 環境に付けた印 (`<変数>=<値>`) で、Kotoyose が起動したプロセスの子孫を探して止める。
//!
//! プロセスグループだけを止めると、`timeout` や `setsid` などで別のグループへ移ったものが残る。環境は `fork` と `exec` で
//! 引き継がれるので、起動するときに乱数の ID を付けておけば、離れたものも見分けられる。環境を消して起動したもの
//! (`env -i` など) と、環境を読めないプロセスは見分けられず、止めない。Linux 以外では何もしない。

#[cfg(target_os = "linux")]
mod imp {
    use std::time::Duration;

    pub struct Stat {
        /// プロセスグループ。
        pub group: u32,
        /// 起動してからの時刻 (clock ticks)。
        pub start: u64,
    }

    /// `/proc/<pid>/stat` の 5 番目 (pgrp) と 22 番目 (starttime)。コマンド名は括弧の中に空白や括弧を含みうるので、最後の `) ` から数える。
    pub fn read_stat(pid: u32) -> Option<Stat> {
        let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let (_, rest) = text.rsplit_once(") ")?;
        let fields: Vec<&str> = rest.split(' ').collect();
        Some(Stat {
            group: fields.get(2)?.parse().ok()?,
            start: fields.get(19)?.parse().ok()?,
        })
    }

    /// 環境に印 (`<var>=<value>`) があるか。
    pub fn has_marker(pid: u32, var: &str, value: &str) -> bool {
        let expected = format!("{var}={value}");
        std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|bytes| {
            bytes
                .split(|b| *b == 0)
                .any(|entry| entry == expected.as_bytes())
        })
    }

    /// `/proc` を見直す上限。止めている間の fork を拾う。
    const ROUNDS: usize = 5;

    /// 環境に印があるプロセスを、プロセスグループに関係なく止める。見つからなくなるまで繰り返し (上限 `ROUNDS`)、
    /// 止めた数を返す。自分自身と pid 1 以下は対象にしない。値が空なら何もしない。
    /// `/proc` を同期で読むので、async からは `spawn_blocking` で呼ぶ。
    pub fn kill_marked(var: &str, value: &str) -> usize {
        if value.is_empty() {
            return 0;
        }
        let me = std::process::id();
        let mut stopped = std::collections::HashSet::new();
        for _ in 0..ROUNDS {
            let Ok(entries) = std::fs::read_dir("/proc") else {
                break;
            };
            let mut found = false;
            for pid in entries
                .flatten()
                .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
            {
                if pid <= 1 || pid == me || !has_marker(pid, var, value) {
                    continue;
                }
                if let Some(start) = kill_if_marked(pid, var, value) {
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
                marker = %var,
                id = %value,
                count = stopped.len(),
                "stopped processes left outside their process group"
            );
        }
        stopped.len()
    }

    /// 印を確かめ直して KILL を送る。送れたら、そのプロセスの起動時刻を返す。
    /// 確かめてから送るまでに pid が別のプロセスへ使い回されないよう、先に pidfd を開く。
    /// pidfd を使えないカーネルや seccomp では、送る直前に起動時刻を照合する。
    fn kill_if_marked(pid: u32, var: &str, value: &str) -> Option<u64> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
        let raw = libc::pid_t::try_from(pid).ok()?;
        let start = read_stat(pid)?.start;
        // SAFETY: 引数は pid と flags (0) だけで、メモリを渡さない。
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, raw, 0) };
        let sent = if fd >= 0 {
            // SAFETY: `pidfd_open` が返した、自分が所有する fd。
            let fd = unsafe { OwnedFd::from_raw_fd(RawFd::try_from(fd).ok()?) };
            has_marker(pid, var, value) && {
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
            ) && has_marker(pid, var, value)
                && read_stat(pid).is_some_and(|stat| stat.start == start)
                // SAFETY: 1 より大きい pid への送信。直前に印と起動時刻を確かめた。
                && unsafe { libc::kill(raw, libc::SIGKILL) } == 0
        };
        sent.then_some(start)
    }
}

#[cfg(target_os = "linux")]
pub use imp::{Stat, has_marker, kill_marked, read_stat};

#[cfg(not(target_os = "linux"))]
pub fn kill_marked(_: &str, _: &str) -> usize {
    0
}
