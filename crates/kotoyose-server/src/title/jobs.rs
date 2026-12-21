//! 自動タイトルの実行中・失敗の記録 (メモリだけ。DB には書かない)。
//!
//! - 会話ごとに `InFlight` か `Failed` の印を 1 つ持つ。`InFlight` は世代 (`job_id`) を持ち、結果の反映は
//!   同じ世代のときだけ行う。会話の削除 (`forget`) の後に遅れて届いた結果は、何も復活させない。
//! - `JobGuard` は、決着しないまま drop されたジョブ (panic・task の中断・早期 return) の印を外す。
//! - 「最初の対象 turn ではない」と分かった会話は否定キャッシュに入れ、以降の turn では DB を引かない。
use kotoyose_domain::DataPolicy;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

/// 1 会話あたりの失敗の上限。3 回目の失敗で DB に最終的な失敗を書く。
pub(crate) const MAX_FAILURES: u8 = 3;
/// 印と否定キャッシュの件数の上限。満杯になったら全部クリアする。
const MAX_ENTRIES: usize = 4096;

/// 失敗の記録。再試行で policy を計算し直さずに済むよう、元の policy を持つ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Failure {
    pub count: u8,
    pub source_policy: DataPolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// 実行中。`prior` は、この実行の前にあった失敗の記録 (見送りや中断で元に戻す)。
    InFlight {
        job_id: u64,
        prior: Option<Failure>,
    },
    Failed(Failure),
}

#[derive(Default)]
struct Inner {
    slots: HashMap<String, Slot>,
    not_first: HashSet<String>,
}

/// ジョブの結果の反映の結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Settled {
    /// 成功を反映した (印を外した)。
    Done,
    /// 失敗を数えた。次の対象 turn で再試行する。
    Retry,
    /// 最終的な失敗。呼び出し側が DB に書いてから `finish` で印を外す (書く間も `pending` のまま)。
    Final,
    /// 会話が削除された・別の世代に替わったなどで、何も反映しなかった。
    Stale,
}

#[derive(Default)]
pub(crate) struct TitleJobs {
    inner: Mutex<Inner>,
    next_job: AtomicU64,
}

/// `claim` が返す、実行する側の権利。
pub(crate) struct Claim {
    pub job_id: u64,
}

impl TitleJobs {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("title jobs")
    }

    /// 実行中か。
    pub(crate) fn is_pending(&self, key: &str) -> bool {
        matches!(self.lock().slots.get(key), Some(Slot::InFlight { .. }))
    }

    /// 実行中ではなく、失敗の記録があるときのその記録。
    pub(crate) fn failure(&self, key: &str) -> Option<Failure> {
        match self.lock().slots.get(key) {
            Some(Slot::Failed(failure)) => Some(*failure),
            _ => None,
        }
    }

    /// 「最初の対象 turn ではない」と確かめた会話か。
    pub(crate) fn is_not_first(&self, key: &str) -> bool {
        self.lock().not_first.contains(key)
    }

    pub(crate) fn mark_not_first(&self, key: &str) {
        let mut inner = self.lock();
        if inner.not_first.len() >= MAX_ENTRIES {
            inner.not_first.clear();
        }
        inner.not_first.insert(key.to_owned());
    }

    /// 実行の印を付ける。すでに実行中なら None。
    pub(crate) fn claim(&self, key: &str) -> Option<Claim> {
        let mut inner = self.lock();
        let prior = match inner.slots.get(key) {
            Some(Slot::InFlight { .. }) => return None,
            Some(Slot::Failed(failure)) => Some(*failure),
            None => None,
        };
        if prior.is_none() && inner.slots.len() >= MAX_ENTRIES {
            // 件数の上限。実行中の印を消すと結果の反映が Stale になるだけで害は無いが、
            // 失敗の記録だけを捨てる。
            inner
                .slots
                .retain(|_, slot| matches!(slot, Slot::InFlight { .. }));
        }
        let job_id = self.next_job.fetch_add(1, Ordering::Relaxed) + 1;
        inner
            .slots
            .insert(key.to_owned(), Slot::InFlight { job_id, prior });
        Some(Claim { job_id })
    }

    /// 結果を反映する前に、まだこの世代が有効か。
    pub(crate) fn is_current(&self, key: &str, job_id: u64) -> bool {
        matches!(
            self.lock().slots.get(key),
            Some(Slot::InFlight { job_id: current, .. }) if *current == job_id
        )
    }

    /// 結果を DB に書き終えた。同じ世代のときだけ印を外す。
    pub(crate) fn finish(&self, key: &str, job_id: u64) -> Settled {
        let mut inner = self.lock();
        if !Self::is_job(&inner, key, job_id) {
            return Settled::Stale;
        }
        inner.slots.remove(key);
        Settled::Done
    }

    /// 生成に失敗した。`fatal` なら回数に関わらず最終にする。同じ世代のときだけ反映する。
    /// 最終のときは印を残す (DB に書く前に別の実行が始まらないように)。
    pub(crate) fn finish_failed(
        &self,
        key: &str,
        job_id: u64,
        source_policy: DataPolicy,
        fatal: bool,
    ) -> Settled {
        let mut inner = self.lock();
        let Some(Slot::InFlight { prior, .. }) = inner.slots.get(key).copied() else {
            return Settled::Stale;
        };
        if !Self::is_job(&inner, key, job_id) {
            return Settled::Stale;
        }
        let count = prior.map_or(0, |failure| failure.count).saturating_add(1);
        if fatal || count >= MAX_FAILURES {
            return Settled::Final;
        }
        inner.slots.insert(
            key.to_owned(),
            Slot::Failed(Failure {
                count,
                source_policy,
            }),
        );
        Settled::Retry
    }

    /// 失敗に数えずに印を外す (見送り・中断)。前にあった失敗の記録は戻す。
    pub(crate) fn release(&self, key: &str, job_id: u64) {
        let mut inner = self.lock();
        let Some(Slot::InFlight { prior, .. }) = inner.slots.get(key).copied() else {
            return;
        };
        if !Self::is_job(&inner, key, job_id) {
            return;
        }
        match prior {
            Some(failure) => inner.slots.insert(key.to_owned(), Slot::Failed(failure)),
            None => inner.slots.remove(key),
        };
    }

    /// 会話の削除。印と否定キャッシュを消す。実行中のジョブの結果は、以降 `Stale` になる。
    pub(crate) fn forget(&self, key: &str) {
        let mut inner = self.lock();
        inner.slots.remove(key);
        inner.not_first.remove(key);
    }

    fn is_job(inner: &Inner, key: &str, job_id: u64) -> bool {
        matches!(
            inner.slots.get(key),
            Some(Slot::InFlight { job_id: current, .. }) if *current == job_id
        )
    }
}

/// ジョブが決着しないまま drop されたら、同じ世代の印を外す。
pub(crate) struct JobGuard {
    jobs: Arc<TitleJobs>,
    key: String,
    job_id: u64,
}

impl JobGuard {
    pub(crate) fn new(jobs: Arc<TitleJobs>, key: String, job_id: u64) -> Self {
        Self { jobs, key, job_id }
    }

    pub(crate) fn job_id(&self) -> u64 {
        self.job_id
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        // 決着済みなら印は無い (または別の世代) ので、何も起きない。
        self.jobs.release(&self.key, self.job_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_claim_is_refused_while_one_is_running() {
        let jobs = TitleJobs::default();
        let first = jobs.claim("a").unwrap();
        assert!(jobs.is_pending("a"));
        assert!(jobs.claim("a").is_none());
        assert!(jobs.claim("b").is_some());
        assert_eq!(jobs.finish("a", first.job_id), Settled::Done);
        assert!(!jobs.is_pending("a"));
    }

    #[test]
    fn failures_are_counted_up_to_three_and_the_third_is_final() {
        let jobs = TitleJobs::default();
        for expected in [Settled::Retry, Settled::Retry, Settled::Final] {
            let claim = jobs.claim("a").unwrap();
            let settled = jobs.finish_failed("a", claim.job_id, DataPolicy::TrainingAllowed, false);
            assert_eq!(settled, expected);
        }
        // 最終の失敗は、DB に書いて `finish` するまで `pending` のまま。
        assert!(jobs.is_pending("a"));
        let claim = jobs.claim("a");
        assert!(claim.is_none());
    }

    #[test]
    fn a_final_failure_frees_the_slot_once_finished() {
        let jobs = TitleJobs::default();
        let claim = jobs.claim("a").unwrap();
        assert_eq!(
            jobs.finish_failed("a", claim.job_id, DataPolicy::NoTraining, true),
            Settled::Final
        );
        assert_eq!(jobs.finish("a", claim.job_id), Settled::Done);
        assert!(!jobs.is_pending("a"));
        assert!(jobs.failure("a").is_none());
    }

    #[test]
    fn a_failure_keeps_the_source_policy_for_the_retry() {
        let jobs = TitleJobs::default();
        let claim = jobs.claim("a").unwrap();
        jobs.finish_failed("a", claim.job_id, DataPolicy::Unknown, false);
        let failure = jobs.failure("a").unwrap();
        assert_eq!(failure.count, 1);
        assert_eq!(failure.source_policy, DataPolicy::Unknown);
        // 次の実行は、前の回数を引き継ぐ。
        let retry = jobs.claim("a").unwrap();
        jobs.finish_failed("a", retry.job_id, DataPolicy::Unknown, false);
        assert_eq!(jobs.failure("a").unwrap().count, 2);
    }

    #[test]
    fn a_fatal_failure_is_final_at_once() {
        let jobs = TitleJobs::default();
        let claim = jobs.claim("a").unwrap();
        assert_eq!(
            jobs.finish_failed("a", claim.job_id, DataPolicy::NoTraining, true),
            Settled::Final
        );
    }

    #[test]
    fn a_result_after_forget_does_not_bring_the_slot_back() {
        let jobs = TitleJobs::default();
        let claim = jobs.claim("a").unwrap();
        jobs.forget("a");
        assert_eq!(
            jobs.finish_failed("a", claim.job_id, DataPolicy::NoTraining, false),
            Settled::Stale
        );
        assert!(jobs.failure("a").is_none());
        assert!(!jobs.is_pending("a"));
        assert_eq!(jobs.finish("a", claim.job_id), Settled::Stale);
        assert!(!jobs.is_current("a", claim.job_id));
    }

    #[test]
    fn an_old_generation_cannot_touch_a_newer_claim() {
        let jobs = TitleJobs::default();
        let old = jobs.claim("a").unwrap();
        jobs.forget("a");
        let new = jobs.claim("a").unwrap();
        assert_ne!(old.job_id, new.job_id);
        assert_eq!(
            jobs.finish_failed("a", old.job_id, DataPolicy::NoTraining, false),
            Settled::Stale
        );
        jobs.release("a", old.job_id);
        assert!(jobs.is_pending("a"), "the newer claim is untouched");
        assert!(jobs.is_current("a", new.job_id));
    }

    #[test]
    fn dropping_the_guard_without_a_result_frees_the_slot() {
        let jobs = Arc::new(TitleJobs::default());
        let claim = jobs.claim("a").unwrap();
        drop(JobGuard::new(jobs.clone(), "a".into(), claim.job_id));
        assert!(!jobs.is_pending("a"));
        assert!(jobs.claim("a").is_some());
    }

    #[test]
    fn dropping_the_guard_restores_the_earlier_failure_record() {
        let jobs = Arc::new(TitleJobs::default());
        let claim = jobs.claim("a").unwrap();
        jobs.finish_failed("a", claim.job_id, DataPolicy::TrainingAllowed, false);
        let retry = jobs.claim("a").unwrap();
        drop(JobGuard::new(jobs.clone(), "a".into(), retry.job_id));
        assert_eq!(jobs.failure("a").unwrap().count, 1);
    }

    #[test]
    fn a_settled_job_is_not_disturbed_by_its_guard() {
        let jobs = Arc::new(TitleJobs::default());
        let claim = jobs.claim("a").unwrap();
        let guard = JobGuard::new(jobs.clone(), "a".into(), claim.job_id);
        assert_eq!(
            jobs.finish_failed("a", claim.job_id, DataPolicy::NoTraining, false),
            Settled::Retry
        );
        drop(guard);
        assert_eq!(jobs.failure("a").unwrap().count, 1);
    }

    #[tokio::test]
    async fn a_panicking_job_task_does_not_leave_the_slot_pending() {
        let jobs = Arc::new(TitleJobs::default());
        let claim = jobs.claim("a").unwrap();
        let guard = JobGuard::new(jobs.clone(), "a".into(), claim.job_id);
        let task = tokio::spawn(async move {
            let _guard = guard;
            panic!("job failed");
        });
        assert!(task.await.is_err());
        assert!(!jobs.is_pending("a"));
    }

    #[tokio::test]
    async fn an_aborted_job_task_does_not_leave_the_slot_pending() {
        let jobs = Arc::new(TitleJobs::default());
        let claim = jobs.claim("a").unwrap();
        let guard = JobGuard::new(jobs.clone(), "a".into(), claim.job_id);
        let task = tokio::spawn(async move {
            let _guard = guard;
            std::future::pending::<()>().await;
        });
        tokio::task::yield_now().await;
        task.abort();
        let _ = task.await;
        assert!(!jobs.is_pending("a"));
    }

    #[test]
    fn a_final_failure_that_could_not_be_stored_restores_the_earlier_record() {
        // 最終の失敗を DB に書けなかったときは、ガードの drop で `release` され、前の失敗の記録が戻る。
        let jobs = Arc::new(TitleJobs::default());
        let first = jobs.claim("a").unwrap();
        jobs.finish_failed("a", first.job_id, DataPolicy::TrainingAllowed, false);
        let second = jobs.claim("a").unwrap();
        let guard = JobGuard::new(jobs.clone(), "a".into(), second.job_id);
        assert_eq!(
            jobs.finish_failed("a", second.job_id, DataPolicy::TrainingAllowed, true),
            Settled::Final
        );
        assert!(jobs.is_pending("a"));
        drop(guard);
        assert!(!jobs.is_pending("a"));
        let restored = jobs.failure("a").unwrap();
        assert_eq!(restored.count, 1);
        assert_eq!(restored.source_policy, DataPolicy::TrainingAllowed);
    }

    #[test]
    fn the_number_of_slots_is_bounded_and_running_jobs_survive_the_clear() {
        let jobs = TitleJobs::default();
        let running = jobs.claim("running").unwrap();
        for index in 0..MAX_ENTRIES - 1 {
            let claim = jobs.claim(&format!("k{index}")).unwrap();
            jobs.finish_failed(
                &format!("k{index}"),
                claim.job_id,
                DataPolicy::NoTraining,
                false,
            );
        }
        assert!(jobs.failure("k0").is_some());
        // 満杯のとき、新しい会話の claim で失敗の記録だけが捨てられる。
        let fresh = jobs.claim("fresh").unwrap();
        assert!(jobs.failure("k0").is_none());
        assert!(jobs.failure(&format!("k{}", MAX_ENTRIES - 2)).is_none());
        assert!(jobs.is_current("running", running.job_id));
        assert!(jobs.is_current("fresh", fresh.job_id));
    }

    #[test]
    fn the_negative_cache_is_per_conversation_and_forgotten_with_it() {
        let jobs = TitleJobs::default();
        jobs.mark_not_first("a");
        assert!(jobs.is_not_first("a"));
        assert!(!jobs.is_not_first("b"));
        jobs.forget("a");
        assert!(!jobs.is_not_first("a"));
    }

    #[test]
    fn the_negative_cache_is_cleared_when_it_fills_up() {
        let jobs = TitleJobs::default();
        for index in 0..MAX_ENTRIES {
            jobs.mark_not_first(&format!("k{index}"));
        }
        assert!(jobs.is_not_first("k0"));
        jobs.mark_not_first("overflow");
        assert!(jobs.is_not_first("overflow"));
        assert!(!jobs.is_not_first("k0"));
    }
}
