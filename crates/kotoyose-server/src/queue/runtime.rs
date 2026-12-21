//! turn の終わりと追加メッセージの挿入が競合しても、取りこぼしも誤送信もしないための、メモリ上の目印。
//!
//! 管理者の親 turn は必ず `settle` を持つ。`settle` は turn の終了を待ち、結末 (完了 / 保留) をキューへ反映する。
//! 反映の前に別の送信が割り込む窓は次のとおり。
//!
//! 1. 追加が「実行中」の確認を通ったあと、turn が終わって `settle` も終わってから挿入が済む。
//! 2. 挿入が `settle` の反映と最後の見直しの間に済む。
//!
//! 追加の側は、確認の前後で `epoch` を比べ、間に終わった `settle` の結末を自分でも反映する (1)。
//! `settle` の側は、目印を外した (`finish`) 後にもう一度反映する (2)。反映はどちらも冪等。

use crate::ADMIN_OWNER;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

type Conversation = (String, String);

/// 直近の結末を覚えておく時間。追加の確認と挿入の間に終わった `settle` を見つけるためだけなので短くてよい。
const MEMORY: Duration = Duration::from_secs(300);

/// 親 turn の結末のうち、キューに関わるもの。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// 正常に終わった。溜まった分を流す。
    Completed,
    /// 流さずに保留にする。理由は `failed` / `stopped` / `timeout` / `approval_denied` / `host_restart`。
    Held(&'static str),
}

struct Settled {
    epoch: u64,
    outcome: Outcome,
    at: Instant,
}

#[derive(Default)]
struct Inner {
    /// `settle` が終わるごとに増える。
    epoch: u64,
    /// 会話ごとの、実行中 (予約から `finish` まで) の `settle` の数。
    settling: HashMap<Conversation, u32>,
    last: HashMap<Conversation, Settled>,
    /// 追加の再確認が要る会話。会話の予約が解放されたときに、溜まった分を流し直す。
    recheck: HashSet<String>,
}

#[derive(Default)]
pub(crate) struct QueueRuntime {
    inner: Arc<Mutex<Inner>>,
    /// 途中指示 (steer) の `request_id` の覚え。
    pub(super) steers: super::steer::SteerRequests,
}

/// 追加の確認の前に取る印。
#[derive(Clone, Copy)]
pub(crate) struct Epoch(u64);

impl QueueRuntime {
    /// 親 turn を起動する前 (会話の予約を持っているうち) に呼ぶ。`finish` か破棄まで、会話は「決着待ち」になる。
    pub(crate) fn begin(&self, owner: &str, key: &str) -> SettleGuard {
        let conversation = (owner.to_owned(), key.to_owned());
        *self
            .inner
            .lock()
            .unwrap()
            .settling
            .entry(conversation.clone())
            .or_default() += 1;
        SettleGuard {
            inner: self.inner.clone(),
            conversation,
            finished: false,
        }
    }

    pub(crate) fn epoch(&self) -> Epoch {
        Epoch(self.inner.lock().unwrap().epoch)
    }

    /// `since` より後に終わった `settle` があれば、その結末。
    pub(crate) fn settled_since(&self, key: &str, since: Epoch) -> Option<Outcome> {
        let inner = self.inner.lock().unwrap();
        inner
            .last
            .get(&(ADMIN_OWNER.to_owned(), key.to_owned()))
            .filter(|settled| settled.epoch > since.0 && settled.at.elapsed() < MEMORY)
            .map(|settled| settled.outcome.clone())
    }

    /// 決着待ちの `settle` の数。呼び出し側が自分で持つ分を引いて、他に居るかを見る。
    pub(crate) fn settling_count(&self, key: &str) -> u32 {
        self.inner
            .lock()
            .unwrap()
            .settling
            .get(&(ADMIN_OWNER.to_owned(), key.to_owned()))
            .copied()
            .unwrap_or(0)
    }

    /// 次に会話の予約が解放されたとき、溜まった分を流し直すよう印を立てる。
    pub(crate) fn request_recheck(&self, key: &str) {
        self.inner.lock().unwrap().recheck.insert(key.to_owned());
    }

    /// 印があれば外して true。
    pub(crate) fn take_recheck(&self, key: &str) -> bool {
        self.inner.lock().unwrap().recheck.remove(key)
    }

    /// `settle` が決着待ちか。
    pub(crate) fn is_settling(&self, key: &str) -> bool {
        self.inner
            .lock()
            .unwrap()
            .settling
            .contains_key(&(ADMIN_OWNER.to_owned(), key.to_owned()))
    }
}

/// 決着待ちの印。`finish` を呼ばずに捨てても (起動の失敗など) 印は外れる。
pub(crate) struct SettleGuard {
    inner: Arc<Mutex<Inner>>,
    conversation: Conversation,
    finished: bool,
}

impl SettleGuard {
    /// 結末をキューへ反映したあとに呼ぶ。目印を外し、結末を覚える。
    pub(crate) fn finish(mut self, outcome: Outcome) {
        self.finished = true;
        let mut inner = self.inner.lock().unwrap();
        inner.epoch += 1;
        let epoch = inner.epoch;
        inner
            .last
            .retain(|_, settled| settled.at.elapsed() < MEMORY);
        inner.last.insert(
            self.conversation.clone(),
            Settled {
                epoch,
                outcome,
                at: Instant::now(),
            },
        );
        Self::release(&mut inner, &self.conversation);
    }

    fn release(inner: &mut Inner, conversation: &Conversation) {
        if let Some(count) = inner.settling.get_mut(conversation) {
            *count -= 1;
            if *count == 0 {
                inner.settling.remove(conversation);
            }
        }
    }
}

impl Drop for SettleGuard {
    fn drop(&mut self) {
        if !self.finished {
            Self::release(&mut self.inner.lock().unwrap(), &self.conversation);
        }
    }
}
