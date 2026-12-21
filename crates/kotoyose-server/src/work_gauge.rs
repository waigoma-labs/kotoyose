use std::sync::{Arc, Mutex};
use tokio::sync::watch;

/// 更新時の受付と実行中の作業を同じロックで管理する。
pub struct WorkGauge {
    state: Arc<Mutex<State>>,
    /// drain の切り替えを待つ側への通知。値は `State::draining` と同じで、ロックの中で更新する。
    draining: watch::Sender<bool>,
}

impl Default for WorkGauge {
    fn default() -> Self {
        Self {
            state: Arc::default(),
            draining: watch::channel(false).0,
        }
    }
}

#[derive(Default)]
struct State {
    count: usize,
    draining: bool,
    /// 通常の Host の更新が、実行中の作業の終わりを待っている。
    update_waiting: bool,
}

/// 作業の終了または破棄でカウントを解放する。
pub struct WorkGuard(Arc<Mutex<State>>);

/// 更新のために新しい作業を受け付けられない。
#[derive(Debug)]
pub struct Draining;

impl WorkGauge {
    /// アイドル判定に含める作業を予約する。
    pub fn enter(&self) -> Result<WorkGuard, Draining> {
        let mut state = self.state.lock().unwrap();
        if state.draining {
            return Err(Draining);
        }
        state.count += 1;
        Ok(WorkGuard(self.state.clone()))
    }

    /// 予約中の作業数を返す。
    pub fn count(&self) -> usize {
        self.state.lock().unwrap().count
    }

    /// 新しい作業の受付を切り替える。
    pub fn drain(&self, on: bool) {
        let mut state = self.state.lock().unwrap();
        state.draining = on;
        self.draining.send_replace(on);
    }

    /// 通常の Host の更新が作業の終わりを待っているかを切り替える (`HostUpdate` が持つ)。
    /// 待っている間は、長く続く作業 (バックグラウンドのコマンド) を新しく始めない。
    pub fn set_update_waiting(&self, waiting: bool) {
        self.state.lock().unwrap().update_waiting = waiting;
    }

    pub fn update_waiting(&self) -> bool {
        self.state.lock().unwrap().update_waiting
    }

    pub(crate) fn is_draining(&self) -> bool {
        self.state.lock().unwrap().draining
    }

    /// drain の切り替えを待つ受け口。値が `true` の間は drain 中。
    pub(crate) fn watch_draining(&self) -> watch::Receiver<bool> {
        self.draining.subscribe()
    }

    pub(crate) fn drain_if_idle(&self, registry_idle: impl FnOnce() -> bool) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.count == 0 && registry_idle() {
            state.draining = true;
            self.draining.send_replace(true);
            return true;
        }
        false
    }
}

impl Drop for WorkGuard {
    fn drop(&mut self) {
        self.0.lock().unwrap().count -= 1;
    }
}

impl Draining {
    pub(crate) const MESSAGE: &'static str = "Kotoyose is restarting for an update.";

    pub(crate) fn http(self) -> crate::error::AppError {
        crate::error::AppError::new(axum::http::StatusCode::SERVICE_UNAVAILABLE, Self::MESSAGE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_gauge_counts_guards_and_refuses_while_draining() {
        let work = WorkGauge::default();
        let guard = work.enter().unwrap();
        work.drain(true);
        assert!(work.enter().is_err());
        assert_eq!(work.count(), 1);
        drop(guard);
        assert_eq!(work.count(), 0);
        work.drain(false);
        assert!(work.enter().is_ok());
    }
}
