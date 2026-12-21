//! 1 回呼び出しの同時数・時間あたりの予算・接続の 5 分外し・カウンタ。
//! 用途ごとに `Limits` と `Counters` を持たせ、5 分外しだけは接続単位なので用途をまたいで共有する。
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// 予算を数える窓。
const WINDOW: Duration = Duration::from_secs(3600);
/// 認証・上限・残高・モデル不在で外した接続を戻すまでの時間。
pub(crate) const COOLDOWN: Duration = Duration::from_secs(300);

/// 同時数と、時間あたりの呼び出し数の上限。
///
/// 同時数の permit は呼び出し側が `try_acquire_slot` で取って `run_oneshot` へ渡す。
/// `run_oneshot` は同時数を取らず、`try_consume` でモデル 1 回呼び出しごとに予算を消費する。
pub(crate) struct Limits {
    slots: Arc<Semaphore>,
    per_hour: AtomicU32,
    used: Mutex<VecDeque<Instant>>,
}

impl Limits {
    pub(crate) fn new(concurrency: usize, per_hour: u32) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(concurrency)),
            per_hour: AtomicU32::new(per_hour),
            used: Mutex::default(),
        }
    }

    /// 設定が変わったときの上限の差し替え。使った分の記録は残す。
    pub(crate) fn set_per_hour(&self, per_hour: u32) {
        self.per_hour.store(per_hour, Ordering::Relaxed);
    }

    /// 同時数の枠を取る。取れなければ None (呼び出し側は見送る)。
    pub(crate) fn try_acquire_slot(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.slots).try_acquire_owned().ok()
    }

    /// モデルの呼び出し 1 回分の予算を消費する。足りなければ false で、何も消費しない。
    pub(crate) fn try_consume(&self) -> bool {
        self.try_consume_at(Instant::now())
    }

    pub(crate) fn try_consume_at(&self, now: Instant) -> bool {
        let mut used = self.used.lock().expect("one-shot budget");
        Self::expire(&mut used, now);
        if used.len() >= self.per_hour.load(Ordering::Relaxed) as usize {
            return false;
        }
        used.push_back(now);
        true
    }

    /// 窓の中で残っている呼び出し数。
    pub(crate) fn remaining_at(&self, now: Instant) -> u32 {
        let mut used = self.used.lock().expect("one-shot budget");
        Self::expire(&mut used, now);
        self.per_hour
            .load(Ordering::Relaxed)
            .saturating_sub(used.len() as u32)
    }

    fn expire(used: &mut VecDeque<Instant>, now: Instant) {
        while used
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) >= WINDOW)
        {
            used.pop_front();
        }
    }
}

/// 外した接続と、戻す時刻 (メモリ上。`pool_state` の cooldown には書かない)。
#[derive(Default)]
pub(crate) struct Cooldowns(Mutex<HashMap<String, Instant>>);

impl Cooldowns {
    pub(crate) fn cool(&self, connection: &str) {
        self.cool_at(connection, Instant::now());
    }

    pub(crate) fn cool_at(&self, connection: &str, now: Instant) {
        let mut map = self.0.lock().expect("one-shot cooldowns");
        map.retain(|_, until| *until > now);
        map.insert(connection.to_owned(), now + COOLDOWN);
    }

    pub(crate) fn is_cooling(&self, connection: &str) -> bool {
        self.is_cooling_at(connection, Instant::now())
    }

    pub(crate) fn is_cooling_at(&self, connection: &str, now: Instant) -> bool {
        self.0
            .lock()
            .expect("one-shot cooldowns")
            .get(connection)
            .is_some_and(|until| *until > now)
    }
}

#[derive(Default)]
struct CounterData {
    calls: u64,
    successes: u64,
    failures: BTreeMap<String, u64>,
    last_error: Option<String>,
    skipped: BTreeMap<String, u64>,
    cooled: BTreeMap<String, u64>,
    input_tokens: u64,
    output_tokens: u64,
}

/// 用途ごとのカウンタ。理由は短いコードだけで、本文や例外の文字列は持たない。
#[derive(Default)]
pub(crate) struct Counters(Mutex<CounterData>);

/// `Counters` の写し。設定の画面の API (v2.6 の 2 番 T4) が返す。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CountersSnapshot {
    /// モデルへ出した呼び出しの数 (やり直し・次の候補を含む)。
    pub calls: u64,
    /// 検証を通って終わった実行の数。
    pub successes: u64,
    /// 失敗した実行の理由コード別の数。
    pub failures: BTreeMap<String, u64>,
    /// 最後に失敗した実行の理由コード (まだ無ければ None)。
    pub last_error: Option<String>,
    /// 見送った理由コード別の数 (候補の不適格・予算切れなど。失敗には数えない)。
    pub skipped: BTreeMap<String, u64>,
    /// 接続を 5 分外した理由別の数。
    pub cooled: BTreeMap<String, u64>,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl Counters {
    fn with(&self, apply: impl FnOnce(&mut CounterData)) {
        apply(&mut self.0.lock().expect("one-shot counters"));
    }

    pub(crate) fn call(&self) {
        self.with(|data| data.calls += 1);
    }

    pub(crate) fn success(&self) {
        self.with(|data| data.successes += 1);
    }

    pub(crate) fn failure(&self, code: &str) {
        self.with(|data| {
            *data.failures.entry(code.to_owned()).or_default() += 1;
            data.last_error = Some(code.to_owned());
        });
    }

    pub(crate) fn skipped(&self, code: &str) {
        self.with(|data| *data.skipped.entry(code.to_owned()).or_default() += 1);
    }

    pub(crate) fn cooled(&self, reason: &str) {
        self.with(|data| *data.cooled.entry(reason.to_owned()).or_default() += 1);
    }

    pub(crate) fn tokens(&self, input: u64, output: u64) {
        self.with(|data| {
            data.input_tokens += input;
            data.output_tokens += output;
        });
    }

    pub(crate) fn snapshot(&self) -> CountersSnapshot {
        let data = self.0.lock().expect("one-shot counters");
        CountersSnapshot {
            calls: data.calls,
            successes: data.successes,
            failures: data.failures.clone(),
            last_error: data.last_error.clone(),
            skipped: data.skipped.clone(),
            cooled: data.cooled.clone(),
            input_tokens: data.input_tokens,
            output_tokens: data.output_tokens,
        }
    }
}
