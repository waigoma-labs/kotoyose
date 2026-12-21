//! 判断役の次の段 (3e の段 ③): 判断役が決めなかった要求を、親 agent に聞く。
//!
//! 親の会話へ通知して待つ仕組みは `delegation::parent_approvals`。ここは、判断役の `advise` の中で
//! 親へ渡す要求の中身を作り (伏せて短く)、親の答えを `Advice` にし、利用者へ回ったときの注記と記録を作る。
//! 親の答えも、判断役と同じ上限の規則 (team limit が `Allow` の分類だけ許せる。入力が不完全・追加の権限の要求も許せない)
//! を通る。断りはいつでも採る。
use super::{Called, Guard, INPUT_CHARS, Judge, Note, TITLE_CHARS, build_input, decisions::Draft};
use crate::{
    delegation::parent_approvals::{NoAnswer, ParentAsk, ParentOutcome, ParentSkip, Summary},
    oneshot::text::{clip, redact_text},
    routes::admin_provider_auth::stored_secret_values,
    state::AppState,
};
use kotoyose_domain::{ApprovalNote, NoteOutcome, approval::Rule};
use kotoyose_runtime::{
    Advice, AdviceRequest,
    advisor::{AdviceOutcome, AdviceStage, Downgrade, Skip, tidy_reason},
    redact::redact_value,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// 1 つの子の turn で、親に聞ける回数。
pub(super) const QUERIES_PER_TURN: usize = 5;

/// 親の答えを待った時間を、待つのをやめたとき (答え・窓・future の drop) に合計へ足す。runtime が、この分を
/// 助言の待ちの予算に数えないための値 (`ApprovalAdvisor::unbudgeted_wait`)。
struct WaitedGuard<'a> {
    total: &'a AtomicU64,
    started: Instant,
}

impl Drop for WaitedGuard<'_> {
    fn drop(&mut self) {
        let millis = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.total.fetch_add(millis, Ordering::SeqCst);
    }
}

impl Judge {
    /// 親の答えを待った時間の合計 (予算に数えない)。
    pub(super) fn parent_waited(&self) -> Duration {
        Duration::from_millis(self.parent_waited_ms.load(Ordering::SeqCst))
    }
}

/// 親 agent の段の材料。
pub(super) struct ParentStage {
    pub owner: String,
    /// 子の名前。
    pub label: String,
    /// 親の答えを待つ時間。
    pub window: Duration,
}

impl Judge {
    /// 親 agent に聞く。親の段が無い子 (API キーの呼び出し・窓が 0) は何もしない。聞かない条件は `skip_reason`。
    pub(super) async fn parent_stage(
        &self,
        state: &Arc<AppState>,
        req: &AdviceRequest,
        mut called: Called,
    ) -> (Advice, Called) {
        let Some(stage) = &self.parent else {
            return (Advice::Pass, called);
        };
        let started = Instant::now();
        let outcome = match self.skip_before_summary(called.note.as_ref()) {
            Some(skip) => ParentOutcome::Skipped(skip),
            None => match self.summarize(state, req, called.note.as_ref()).await {
                None => ParentOutcome::Skipped(ParentSkip::SecretStore),
                // 許せない要求は、断りだけを求めて親を起こさない。
                Some((summary, _)) if summary.allow_blocked.is_some() => {
                    ParentOutcome::Skipped(ParentSkip::Blocked)
                }
                Some((summary, secrets)) => {
                    let outcome = {
                        let _waited = WaitedGuard {
                            total: &self.parent_waited_ms,
                            started: Instant::now(),
                        };
                        state
                            .delegation
                            .ask_parent(
                                state,
                                ParentAsk {
                                    owner: stage.owner.clone(),
                                    parent_key: self.parent_conversation_key.clone(),
                                    child_key: self.conversation_key.clone(),
                                    label: stage.label.clone(),
                                    window: stage.window,
                                    summary,
                                },
                            )
                            .await
                    };
                    if outcome.asked() {
                        self.parent_asked.fetch_add(1, Ordering::SeqCst);
                    }
                    if outcome.unanswered() {
                        // 一度答えなかった親には、この turn では聞かない (遮断器)。
                        self.parent_silent.store(true, Ordering::SeqCst);
                    }
                    // 親の理由は、受け取ってすぐ伏せる (子へ返す message と記録に使う)。
                    match outcome {
                        ParentOutcome::Answered { allow, reason } => ParentOutcome::Answered {
                            allow,
                            reason: parent_reason(&reason, &secrets),
                        },
                        other => other,
                    }
                }
            },
        };
        let advice = match &outcome {
            ParentOutcome::Answered {
                allow: true,
                reason,
            } => Advice::Allow(reason.clone()),
            ParentOutcome::Answered {
                allow: false,
                reason,
            } => Advice::Deny(reason.clone()),
            _ => Advice::Pass,
        };
        called.parent = Some(super::ParentRun {
            outcome,
            waited_ms: i64::try_from(started.elapsed().as_millis()).ok(),
        });
        (advice, called)
    }

    /// 要求を作る前に決まる、親へ聞かない理由。
    pub(super) fn skip_before_summary(&self, note: Option<&Note>) -> Option<ParentSkip> {
        if matches!(note, Some(Note::Guard(Guard::TurnLimit | Guard::Breaker))) {
            return Some(ParentSkip::JudgeNotRun);
        }
        if self.parent_silent.load(Ordering::SeqCst) {
            return Some(ParentSkip::Silent);
        }
        if self.parent_asked.load(Ordering::SeqCst) >= QUERIES_PER_TURN {
            return Some(ParentSkip::QueryCap);
        }
        None
    }

    /// 親へ渡す要求の中身を、伏せて短くして作る (判断役と同じ長さ)。Secret store を読めなければ None
    /// (伏せられないので渡さない)。親へ見せるのに切った・伏せで変わったときは、`allow_blocked` にする。
    pub(super) async fn summarize(
        &self,
        state: &AppState,
        req: &AdviceRequest,
        note: Option<&Note>,
    ) -> Option<(Summary, Vec<String>)> {
        let mut secrets = stored_secret_values(state).await.ok()?;
        secrets.extend(self.extra_secrets.iter().cloned());
        let (input, input_cut) = match &req.input {
            Some(value) => {
                let mut masked = value.clone();
                redact_value(&mut masked, &secrets);
                let text = serde_json::to_string(&masked).unwrap_or_default();
                clip(&redact_text(&text, &secrets), INPUT_CHARS)
            }
            None => (String::new(), false),
        };
        let (tool, tool_cut) = clip(&redact_text(&req.title, &secrets), TITLE_CHARS);
        // 許せるかは、判断役と同じ規則 (入力が不完全なら許せない)。
        let incomplete = build_input(req, &secrets).incomplete;
        let allow_blocked = if req.team_limit.rule(req.class) != Rule::Allow {
            Some(format!(
                "the team limit does not let an agent approve {} tools",
                req.class.name()
            ))
        } else if incomplete || input_cut || tool_cut {
            Some("the tool input is missing, was cut or had secrets removed, so it cannot be fully reviewed".to_owned())
        } else if req.extra_authority {
            Some("the call asks for more authority than the agent was given".to_owned())
        } else {
            None
        };
        let summary = Summary {
            class: req.class.name().to_owned(),
            tool,
            input,
            judge: note.map_or_else(|| "did not decide".to_owned(), judge_line),
            allow_blocked,
        };
        Some((summary, secrets))
    }

    /// 親の段を通った要求の記録。判断役の行 (決めなかった) と親の行を書く。
    pub(super) fn record_parent_stage(
        &self,
        state: Arc<AppState>,
        req: &AdviceRequest,
        outcome: &AdviceOutcome,
        called: Called,
    ) {
        let Some(run) = &called.parent else {
            return;
        };
        let note = called.note.as_ref();
        let answered = note.is_some_and(|note| matches!(note, Note::Answered { .. }));
        // 判断役の行と親の行は、同じ task で決めた順に書く。
        let judge_row = Draft {
            stage: "judge",
            decision: "pass",
            judge_decision: note.and_then(Note::judged),
            reason: note.map_or_else(|| "judge did not decide".to_owned(), Note::reason),
            connection: called.connection.clone().filter(|_| answered),
            model: called.model.clone().filter(|_| answered),
            latency_ms: called.latency_ms.filter(|_| answered),
            ..self.draft(req)
        };
        let (decision, reason) = match (&run.outcome, &outcome.decision) {
            (ParentOutcome::Answered { .. }, Advice::Allow(reason)) => ("allow", reason.clone()),
            (ParentOutcome::Answered { .. }, Advice::Deny(reason)) => ("deny", reason.clone()),
            (ParentOutcome::Answered { allow, .. }, Advice::Pass) => (
                "pass",
                format!(
                    "the parent's {} was not applied",
                    if *allow { "allow" } else { "deny" }
                ),
            ),
            (ParentOutcome::NoAnswer(NoAnswer::Window), _) => (
                "pass",
                format!(
                    "no answer within {} seconds",
                    self.parent
                        .as_ref()
                        .map_or(0, |stage| stage.window.as_secs())
                ),
            ),
            (ParentOutcome::NoAnswer(NoAnswer::ParentEnded), _) => (
                "pass",
                "the parent's turn ended without an answer".to_owned(),
            ),
            (ParentOutcome::Skipped(why), _) => {
                ("pass", format!("parent not asked ({})", why.why()))
            }
        };
        let parent_row = Draft {
            stage: "parent",
            decision,
            reason,
            latency_ms: run.waited_ms,
            ..self.draft(req)
        };
        super::decisions::spawn_records(state, vec![judge_row, parent_row]);
    }
}

/// 親が書いた理由を、伏せて 1 行にして、親の答えだと分かる前置きを付ける。
fn parent_reason(reason: &str, secrets: &[String]) -> String {
    let reason = redact_text(reason, secrets);
    let reason = reason.trim();
    tidy_reason(&format!(
        "parent agent: {}",
        if reason.is_empty() {
            "no reason given"
        } else {
            reason
        }
    ))
}

/// 判断役の答えを、親・利用者に見せる 1 行にする (理由は伏せ済み)。
fn judge_line(note: &Note) -> String {
    match note {
        Note::Answered {
            decision: super::Decision::Unsure,
            reason,
            ..
        } => format!("unsure — {reason}"),
        Note::Answered {
            decision,
            reason,
            ignored: true,
        } => format!(
            "{} (not applied: incomplete input or extra authority) — {reason}",
            decision.name()
        ),
        Note::Answered {
            decision, reason, ..
        } => format!("{} — {reason}", decision.name()),
        Note::Guard(guard) => match guard {
            super::Guard::TurnLimit => "not asked (turn limit reached)".to_owned(),
            super::Guard::Breaker => "not asked (paused after repeated delays)".to_owned(),
            super::Guard::Busy => "no answer (busy)".to_owned(),
            super::Guard::Secrets => "no answer (secrets unavailable)".to_owned(),
        },
        Note::Unavailable(code) => format!("no answer ({code})"),
        Note::Deadline => "no answer (timed out)".to_owned(),
    }
}

/// 利用者へ回す要求に添える注記。最後の判定が `Pass` のときだけ呼ばれる。判断役の答えが無いとき (待ちの予算切れ・
/// 時間切れ・助言者の失敗) も、そのことを 1 行にする。
pub(super) fn notes(called: &Called, outcome: &AdviceOutcome) -> Vec<ApprovalNote> {
    let mut notes = Vec::new();
    let judge = |outcome, text: String| ApprovalNote {
        stage: "judge".into(),
        outcome,
        text,
    };
    match &called.note {
        Some(note) => {
            let (kind, text) = match (&outcome.stage, note) {
                // 許したが、上限などで採れなかった。
                (
                    AdviceStage::Downgraded(why),
                    Note::Answered {
                        decision: super::Decision::Allow,
                        reason,
                        ..
                    },
                ) => (
                    NoteOutcome::NotApplied,
                    format!(
                        "allow (not applied: {}) — {reason}",
                        match why {
                            Downgrade::Limit =>
                                "the team limit does not let this be approved automatically",
                            Downgrade::IncompleteInput => "the tool input was cut",
                            Downgrade::ExtraAuthority => "it asks for extra authority",
                        }
                    ),
                ),
                _ => (judge_outcome(note), judge_line(note)),
            };
            notes.push(judge(kind, text));
        }
        // 判断役が何も返さなかった。
        None => match &outcome.stage {
            AdviceStage::Skipped(Skip::WaitBudget) => notes.push(judge(
                NoteOutcome::NotAsked,
                "not asked (the advisory wait budget is used up)".to_owned(),
            )),
            AdviceStage::Skipped(Skip::NoInput) => notes.push(judge(
                NoteOutcome::NotAsked,
                "not asked (no tool input to judge)".to_owned(),
            )),
            AdviceStage::TimedOut => notes.push(judge(
                NoteOutcome::Unavailable,
                "no answer (timed out)".to_owned(),
            )),
            AdviceStage::Failed => notes.push(judge(
                NoteOutcome::Unavailable,
                "no answer (failed)".to_owned(),
            )),
            _ => {}
        },
    }
    if let Some(run) = &called.parent {
        let (kind, text) = match &run.outcome {
            ParentOutcome::Answered { allow, .. } => (
                NoteOutcome::NotApplied,
                format!(
                    "answered {} (not applied)",
                    if *allow { "allow" } else { "deny" }
                ),
            ),
            ParentOutcome::NoAnswer(NoAnswer::Window) => {
                (NoteOutcome::NoAnswer, "no answer".to_owned())
            }
            ParentOutcome::NoAnswer(NoAnswer::ParentEnded) => (
                NoteOutcome::NoAnswer,
                "no answer (its turn ended without one)".to_owned(),
            ),
            ParentOutcome::Skipped(
                why @ (ParentSkip::Unavailable | ParentSkip::SecretStore | ParentSkip::NotWoken),
            ) => (
                NoteOutcome::Unavailable,
                format!("not asked ({})", why.why()),
            ),
            ParentOutcome::Skipped(why) => {
                (NoteOutcome::NotAsked, format!("not asked ({})", why.why()))
            }
        };
        notes.push(ApprovalNote {
            stage: "parent".into(),
            outcome: kind,
            text,
        });
    }
    notes
}

/// 判断役の答えの種類。
fn judge_outcome(note: &Note) -> NoteOutcome {
    match note {
        Note::Answered {
            decision: super::Decision::Unsure,
            ..
        } => NoteOutcome::Unsure,
        Note::Answered { .. } => NoteOutcome::NotApplied,
        Note::Guard(Guard::TurnLimit | Guard::Breaker) => NoteOutcome::NotAsked,
        Note::Guard(Guard::Busy | Guard::Secrets) | Note::Unavailable(_) | Note::Deadline => {
            NoteOutcome::Unavailable
        }
    }
}
