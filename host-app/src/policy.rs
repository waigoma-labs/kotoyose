//! サーバーが終わったあとに、いつ起動し直すか。
use std::time::Duration;

/// 更新と再起動の要求で、サーバーが自分から終わるときの終了コード (`crates/kotoyose-server/src/main.rs`)。
pub const RESTART_CODE: i32 = 75;
/// これだけ動いていたら、続けて落ちた数を数え直す。
const STEADY: Duration = Duration::from_secs(60);
const WAITS: [u64; 5] = [1, 3, 10, 30, 60];

#[derive(Debug, Default)]
pub struct Backoff {
    failures: usize,
}

impl Backoff {
    /// 終わったサーバーを起動し直すまでの待ち時間。
    pub fn after(&mut self, code: Option<i32>, ran: Duration) -> Duration {
        if code == Some(RESTART_CODE) {
            self.failures = 0;
            return Duration::ZERO;
        }
        if ran >= STEADY {
            self.failures = 0;
        }
        let wait = WAITS[self.failures.min(WAITS.len() - 1)];
        self.failures += 1;
        Duration::from_secs(wait)
    }

    pub fn reset(&mut self) {
        self.failures = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_requested_restart_is_immediate_and_crashes_wait_longer_each_time() {
        let mut backoff = Backoff::default();
        let short = Duration::from_secs(2);
        let waits: Vec<u64> = (0..7)
            .map(|_| backoff.after(Some(1), short).as_secs())
            .collect();
        assert_eq!(waits, [1, 3, 10, 30, 60, 60, 60]);
        assert_eq!(backoff.after(Some(RESTART_CODE), short), Duration::ZERO);
        assert_eq!(backoff.after(None, short).as_secs(), 1);
        assert_eq!(backoff.after(None, short).as_secs(), 3);
        // しばらく動いてから落ちたのは、続けて落ちたのとは違う。
        assert_eq!(backoff.after(Some(1), STEADY).as_secs(), 1);
    }
}
