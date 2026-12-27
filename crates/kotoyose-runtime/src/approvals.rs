use crate::{
    RuntimeError,
    advisor::{
        ADVICE_MARGIN, Advice, AdviceOutcome, AdviceRequest, AdviceStage, Advisory,
        ApprovalAdvisor, Downgrade, Skip, ToolInput, UserAnswer, team_limit_denial, tidy_reason,
    },
};
use kotoyose_domain::{
    ApprovalAnswer, ApprovalDecision, ApprovalNote, ApprovalQuestion, TurnEvent,
    approval::{ApprovalPolicy, Rule, ToolClass},
};
use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{Notify, oneshot},
    time::Instant,
};

type Pending = HashMap<String, HashMap<String, oneshot::Sender<ApprovalAnswer>>>;
#[derive(Default)]
struct WaitClock {
    timing: Mutex<WaitTiming>,
    resumed: Notify,
}

#[derive(Default)]
struct WaitTiming {
    total: Duration,
    started: Option<Instant>,
    active: usize,
}

struct WaitGuard<'a>(&'a WaitClock);

impl WaitClock {
    fn enter(&self) -> WaitGuard<'_> {
        let mut timing = self.timing.lock().expect("approval wait clock");
        if timing.active == 0 {
            timing.started = Some(Instant::now());
        }
        timing.active += 1;
        WaitGuard(self)
    }
}

impl Drop for WaitGuard<'_> {
    fn drop(&mut self) {
        let mut timing = self.0.timing.lock().expect("approval wait clock");
        timing.active -= 1;
        if timing.active == 0 {
            let started = timing.started.take().expect("active approval wait");
            timing.total += started.elapsed();
            self.0.resumed.notify_one();
        }
    }
}

/// principal ごとに未回答の承認を管理する。
pub struct ApprovalRegistry {
    pending: Mutex<Pending>,
    /// セッション許可を受け付けない要求の id。旧 alias の turn が登録する。
    one_shot_only: Mutex<HashSet<String>>,
    /// 質問を伴う要求の質問。回答の検証と再表示に使う。
    questions: Mutex<HashMap<String, Vec<ApprovalQuestion>>>,
    timeout: Duration,
}
impl Default for ApprovalRegistry {
    fn default() -> Self {
        Self::new(Duration::from_secs(120))
    }
}
impl ApprovalRegistry {
    /// 待機時間を設定する。principal あたり最大 64 件。
    pub fn new(timeout: Duration) -> Self {
        Self {
            pending: Mutex::new(HashMap::new()),
            one_shot_only: Mutex::new(HashSet::new()),
            questions: Mutex::new(HashMap::new()),
            timeout,
        }
    }
    /// 個別の指定がないターンの承認待機上限を返す。
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// 指定した principal の要求がまだ回答可能かを返す。
    pub fn is_pending(&self, principal: &str, request_id: &str) -> bool {
        self.pending
            .lock()
            .expect("approval mutex")
            .get(principal)
            .is_some_and(|requests| requests.contains_key(request_id))
    }

    /// 要求がセッション許可を受け付けるかを返す。旧 alias の turn の要求は 1 回限りだけ。
    pub fn allows_session_grant(&self, request_id: &str) -> bool {
        !self
            .one_shot_only
            .lock()
            .expect("approval one-shot set")
            .contains(request_id)
    }

    /// 質問を伴う未回答の要求の質問を返す。通常の承認や回答済みの要求は None。
    pub fn questions(&self, request_id: &str) -> Option<Vec<ApprovalQuestion>> {
        self.questions
            .lock()
            .expect("approval questions")
            .get(request_id)
            .cloned()
    }

    /// 所有 principal と一致する未回答の要求に一度だけ回答する。
    pub fn decide(
        &self,
        principal: &str,
        request_id: &str,
        decision: impl Into<ApprovalAnswer>,
    ) -> bool {
        let decision = decision.into();
        let mut map = self.pending.lock().expect("approval mutex");
        let sender = map.get_mut(principal).and_then(|p| p.remove(request_id));
        if sender.is_some() {
            self.one_shot_only
                .lock()
                .expect("approval one-shot set")
                .remove(request_id);
            self.questions
                .lock()
                .expect("approval questions")
                .remove(request_id);
        }
        if map.get(principal).is_some_and(HashMap::is_empty) {
            map.remove(principal);
        }
        sender.is_some_and(|s| s.send(decision).is_ok())
    }
    fn register(
        self: &Arc<Self>,
        principal: &str,
        clock: Arc<WaitClock>,
        timeout: Duration,
        session_grants: bool,
        questions: Option<Vec<ApprovalQuestion>>,
    ) -> Result<PendingApproval, RuntimeError> {
        let mut map = self.pending.lock().expect("approval mutex");
        let requests = map.entry(principal.into()).or_default();
        if requests.len() >= 64 {
            return Err(RuntimeError::CapacityExhausted);
        }
        let id = uuid::Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        requests.insert(id.clone(), tx);
        if !session_grants {
            self.one_shot_only
                .lock()
                .expect("approval one-shot set")
                .insert(id.clone());
        }
        if let Some(questions) = questions {
            self.questions
                .lock()
                .expect("approval questions")
                .insert(id.clone(), questions);
        }
        Ok(PendingApproval {
            registry: self.clone(),
            clock,
            timeout,
            principal: principal.into(),
            id,
            rx: Some(rx),
        })
    }
}
/// 登録済みの承認要求。破棄すると未回答の登録も解除する。
pub struct PendingApproval {
    timeout: Duration,
    clock: Arc<WaitClock>,
    registry: Arc<ApprovalRegistry>,
    principal: String,
    pub id: String,
    rx: Option<oneshot::Receiver<ApprovalAnswer>>,
}
impl PendingApproval {
    /// 回答を待つ。期限切れは当該要求だけを RejectOnce とし、登録を解除する。
    pub async fn wait(self) -> Result<ApprovalDecision, RuntimeError> {
        Ok(self.wait_answer().await?.decision)
    }

    /// 回答 (質問への回答を含む) を待つ。期限切れは RejectOnce。
    pub async fn wait_answer(self) -> Result<ApprovalAnswer, RuntimeError> {
        Ok(self.wait_outcome().await?.0)
    }

    /// 回答と、期限切れで拒否扱いになったかを返す。
    pub async fn wait_outcome(mut self) -> Result<(ApprovalAnswer, bool), RuntimeError> {
        let _waiting = self.clock.enter();
        match tokio::time::timeout(self.timeout, self.rx.take().expect("receiver")).await {
            Ok(result) => result
                .map(|answer| (answer, false))
                .map_err(|_| RuntimeError::Cancelled),
            Err(_) => Ok((ApprovalDecision::RejectOnce.into(), true)),
        }
    }
}
impl Drop for PendingApproval {
    fn drop(&mut self) {
        self.registry
            .decide(&self.principal, &self.id, ApprovalDecision::RejectOnce);
    }
}
/// turn に束縛された principal。クライアントへ通知する前に登録することで回答競合を防ぐ。
pub struct TurnApprovals {
    timeout: Duration,
    clock: Arc<WaitClock>,
    registry: Arc<ApprovalRegistry>,
    principal: String,
    grants: Arc<Mutex<BTreeSet<ToolClass>>>,
    session_grants: bool,
    /// 質問を利用者へ出せるか。非ストリーミングの turn は回答を待てないため false。
    questions: bool,
    /// Child の turn。`start_command` の承認は、生の命令と cwd を載せて Host へ出し、札は Host が残す。
    relays_commands: bool,
    /// Host に sandbox が無い。上限が `Full` 未満の `start_command` は、毎回利用者に確認する。
    unsandboxed_commands: bool,
    /// 許可した `start_command` の札 (使い捨て)。サーバーは起動の前に照合して消費する。
    tickets: Mutex<VecDeque<CommandTicket>>,
    /// 委譲の子の turn にだけ付く助言者。`Ask` の要求を利用者へ出す前に意見を聞く。
    advisory: Option<Advisory>,
    /// この turn で助言者を待った時間の合計 (取消で future を捨てた分も数える)。
    advised: Mutex<Duration>,
    /// 助言者が決めず、利用者へ回した要求 (`tool_call_id` が鍵)。利用者の答えまで、表示の注記と記録に使う。
    reviews: Mutex<HashMap<String, Reviewed>>,
}

/// 利用者へ回した要求と、前の段の注記。
struct Reviewed {
    request: AdviceRequest,
    notes: Vec<ApprovalNote>,
}

/// 助言者を待った時間を、待つのをやめたとき (答え・時間切れ・future の drop) に合計へ足す。
/// 助言者が「予算に数えない」と知らせた待ち (`unbudgeted_wait`。親 agent の窓) は引く。
struct SpentGuard<'a> {
    total: &'a Mutex<Duration>,
    started: Instant,
    advisor: &'a dyn ApprovalAdvisor,
    unbudgeted_before: Duration,
}

impl<'a> SpentGuard<'a> {
    fn start(total: &'a Mutex<Duration>, advisor: &'a dyn ApprovalAdvisor) -> Self {
        Self {
            total,
            started: Instant::now(),
            advisor,
            unbudgeted_before: advisor.unbudgeted_wait(),
        }
    }
}

impl Drop for SpentGuard<'_> {
    fn drop(&mut self) {
        // 助言者が panic しても、drop の中で広げない。
        let unbudgeted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.advisor.unbudgeted_wait()
        }))
        .unwrap_or(self.unbudgeted_before)
        .saturating_sub(self.unbudgeted_before);
        *self.total.lock().expect("advice wait budget") +=
            self.started.elapsed().saturating_sub(unbudgeted);
    }
}

/// 札を持てる数。古いものから捨てる。
const COMMAND_TICKETS_MAX: usize = 64;

/// 許可した `start_command` 1 回ぶん。コマンドと cwd そのものではなく、その hash を持つ。
struct CommandTicket {
    tool_call_id: String,
    hash: String,
}

/// 渡された cwd のうち、意味を持つもの。無い (または空白だけ) は turn の作業フォルダの意味で、札にも title にも載せない。
pub(crate) fn explicit_cwd(cwd: Option<&str>) -> Option<&str> {
    cwd.filter(|cwd| !cwd.trim().is_empty())
}

/// 命令と cwd (渡されたままの文字列) の hash。どちらかが違えば別の札になるよう、長さを前置きして区切る。
fn command_hash(command: &str, cwd: Option<&str>) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update((command.len() as u64).to_le_bytes());
    digest.update(command.as_bytes());
    match explicit_cwd(cwd) {
        Some(cwd) => {
            digest.update([1]);
            digest.update((cwd.len() as u64).to_le_bytes());
            digest.update(cwd.as_bytes());
        }
        None => digest.update([0]),
    }
    hex::encode(digest.finalize())
}

impl TurnApprovals {
    /// 認証済み principal を束縛する。
    pub fn new(registry: Arc<ApprovalRegistry>, principal: impl Into<String>) -> Self {
        let timeout = registry.timeout();
        Self::with_timeout(registry, principal, timeout)
    }

    /// 共有レジストリに principal を束縛し、このターンの各承認に指定の待機上限を適用する。
    pub fn with_timeout(
        registry: Arc<ApprovalRegistry>,
        principal: impl Into<String>,
        timeout: Duration,
    ) -> Self {
        Self {
            registry,
            principal: principal.into(),
            clock: Arc::default(),
            timeout,
            grants: Arc::default(),
            session_grants: true,
            questions: true,
            relays_commands: false,
            unsandboxed_commands: !crate::isolation::SUPPORTED,
            tickets: Mutex::default(),
            advisory: None,
            advised: Mutex::default(),
            reviews: Mutex::default(),
        }
    }

    /// 助言者を付ける。`Ask` の要求は、利用者へ出す前に助言者へ聞く (`advise`)。委譲の子の turn だけが使う。
    pub fn with_advisory(mut self, advisory: Advisory) -> Self {
        self.advisory = Some(advisory);
        self
    }

    /// 助言者が付いているか。
    pub fn has_advisor(&self) -> bool {
        self.advisory.is_some()
    }

    /// team limit の同じ分類が `Deny` か。助言者が無ければ偽。
    pub fn over_team_limit(&self, class: ToolClass) -> bool {
        self.advisory
            .as_ref()
            .is_some_and(|advisory| advisory.team_limit.rule(class) == Rule::Deny)
    }

    /// `Ask` の要求について助言者に聞き、runtime が直した後の最後の判定を返す。助言者が無ければ None。
    ///
    /// - team limit の同じ分類が `Deny` なら、助言者を呼ばずに断る (`AdviceStage::TeamLimit`)。
    /// - `edit` / `execute` で道具の入力が取れないとき、この turn の助言の待ちの合計が上限のときは、呼ばずに `Pass`。
    /// - 助言者の `Allow` は、team limit の同じ分類が `Allow` で、入力を切り詰めておらず、追加の権限を求めない
    ///   ときだけ採る。それ以外は `Pass`。`Deny` はいつでも採る。
    /// - 待つ間は承認待機と同じに数え、turn の時間の上限を消費しない。`max_wait` + 余白で切れたら `Pass`。
    ///   助言者が panic しても `Pass`。
    ///
    /// 結果は `ApprovalAdvisor::record` へも渡す。許した答えは 1 回ごとで、セッション許可にはしない (呼び出し側の責務)。
    pub async fn advise(
        &self,
        tool_call_id: &str,
        title: &str,
        kind: &str,
        policy: ApprovalPolicy,
        input: ToolInput<'_>,
    ) -> Option<AdviceOutcome> {
        let advisory = self.advisory.as_ref()?;
        let class = ToolClass::of_kind(kind);
        let (value, input_truncated) = match input.value.filter(|value| !value.is_null()) {
            Some(value) => {
                let capped = crate::drivers::cap_tool_input(value.clone());
                let truncated = capped != *value;
                (Some(capped), truncated)
            }
            None => (None, false),
        };
        let request = AdviceRequest {
            tool_call_id: tool_call_id.to_owned(),
            title: title.to_owned(),
            kind: kind.to_owned(),
            input: value,
            input_truncated,
            extra_authority: input.extra_authority,
            class,
            policy,
            team_limit: advisory.team_limit,
            first_request: advisory.first_request.clone(),
        };
        let outcome = self.judge(advisory, &request).await;
        // 注記と記録の失敗 (panic) で turn を止めない。注記は `record` が控えを取り出す前に読む。
        let notes = if outcome.decision == Advice::Pass {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                advisory.advisor.review_notes(&request, &outcome)
            }))
            .unwrap_or_default()
        } else {
            Vec::new()
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            advisory.advisor.record(&request, &outcome);
        }));
        if outcome.decision == Advice::Pass {
            self.reviews
                .lock()
                .expect("advice reviews")
                .insert(tool_call_id.to_owned(), Reviewed { request, notes });
        }
        Some(outcome)
    }

    /// 利用者へ回した要求に、利用者が答えた。助言者へ知らせて控えを捨てる。回した要求でなければ何もしない。
    ///
    /// **turn が取り消されたときは呼ばない (設計どおり)**: 利用者が答えていないので、利用者の行は残さない。
    /// 控えは `TurnApprovals` と一緒に捨てる。
    pub fn finish_review(&self, tool_call_id: &str, answer: UserAnswer) {
        let Some(advisory) = &self.advisory else {
            return;
        };
        let reviewed = self
            .reviews
            .lock()
            .expect("advice reviews")
            .remove(tool_call_id);
        if let Some(reviewed) = reviewed {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                advisory.advisor.record_user(&reviewed.request, answer);
            }));
        }
    }

    async fn judge(&self, advisory: &Advisory, request: &AdviceRequest) -> AdviceOutcome {
        let class = request.class;
        let settled = |stage, given, decision| AdviceOutcome {
            stage,
            given,
            decision,
        };
        if advisory.team_limit.rule(class) == Rule::Deny {
            return settled(
                AdviceStage::TeamLimit,
                None,
                Advice::Deny(tidy_reason(&team_limit_denial(class))),
            );
        }
        if matches!(class, ToolClass::Edit | ToolClass::Execute) && request.input.is_none() {
            return settled(AdviceStage::Skipped(Skip::NoInput), None, Advice::Pass);
        }
        if *self.advised.lock().expect("advice wait budget") >= advisory.wait_budget {
            return settled(AdviceStage::Skipped(Skip::WaitBudget), None, Advice::Pass);
        }
        let answer = {
            let _waiting = self.clock.enter();
            let _spent = SpentGuard::start(&self.advised, advisory.advisor.as_ref());
            let call =
                std::panic::AssertUnwindSafe(async { advisory.advisor.advise(request).await });
            tokio::time::timeout(
                advisory.advisor.max_wait() + ADVICE_MARGIN,
                futures_util::FutureExt::catch_unwind(call),
            )
            .await
        };
        let given = match answer {
            Err(_) => return settled(AdviceStage::TimedOut, None, Advice::Pass),
            Ok(Err(_)) => return settled(AdviceStage::Failed, None, Advice::Pass),
            Ok(Ok(given)) => given,
        };
        let tidy = match &given {
            Advice::Allow(reason) => {
                let downgrade = if advisory.team_limit.rule(class) != Rule::Allow {
                    Some(Downgrade::Limit)
                } else if request.input_truncated {
                    Some(Downgrade::IncompleteInput)
                } else if request.extra_authority {
                    Some(Downgrade::ExtraAuthority)
                } else {
                    None
                };
                if let Some(downgrade) = downgrade {
                    return settled(
                        AdviceStage::Downgraded(downgrade),
                        Some(given),
                        Advice::Pass,
                    );
                }
                Advice::Allow(tidy_reason(reason))
            }
            Advice::Deny(reason) => Advice::Deny(tidy_reason(reason)),
            Advice::Pass => Advice::Pass,
        };
        settled(AdviceStage::Advisor, Some(given), tidy)
    }

    /// `start_command` を許可したことを札に残す。`command` と `cwd` は道具に渡る文字列そのまま。
    pub fn record_command(&self, tool_call_id: &str, command: &str, cwd: Option<&str>) {
        let mut tickets = self.tickets.lock().expect("command tickets");
        if tickets.len() >= COMMAND_TICKETS_MAX {
            tickets.pop_front();
        }
        tickets.push_back(CommandTicket {
            tool_call_id: tool_call_id.to_owned(),
            hash: command_hash(command, cwd),
        });
    }

    /// 同じコマンドと cwd の札を 1 枚だけ消費する。無ければ偽 (承認された形跡が無い)。
    /// 戻り値の `Some(tool_call_id)` は、その札を記録したときの道具呼び出しの ID。
    pub fn take_command(&self, command: &str, cwd: Option<&str>) -> Option<String> {
        let hash = command_hash(command, cwd);
        let mut tickets = self.tickets.lock().expect("command tickets");
        let index = tickets.iter().position(|ticket| ticket.hash == hash)?;
        tickets.remove(index).map(|ticket| ticket.tool_call_id)
    }

    /// Child の turn にする。`start_command` の承認は Child 側で自動許可せず、常に Host へ命令と cwd を送り、
    /// 札 (`record_command`) も Host が残す。Child には札を残さない。
    pub fn relaying_commands(mut self) -> Self {
        self.relays_commands = true;
        self
    }

    /// Child の turn か (`relaying_commands`)。
    pub fn relays_commands(&self) -> bool {
        self.relays_commands
    }

    /// sandbox の無い Host の turn にする (Windows の Host では既定)。試験が、ほかの OS で同じ規則を確かめるために使う。
    pub fn without_command_sandbox(mut self) -> Self {
        self.unsandboxed_commands = true;
        self
    }

    /// sandbox の無い Host か (`without_command_sandbox`)。
    pub fn unsandboxed_commands(&self) -> bool {
        self.unsandboxed_commands
    }

    /// この turn では質問を出さない (回答を受け取れない turn 用)。
    pub fn without_questions(mut self) -> Self {
        self.questions = false;
        self
    }

    /// 質問を利用者へ出せるか。
    pub fn accepts_questions(&self) -> bool {
        self.questions
    }

    /// この turn の要求でセッション許可を受け付けない。旧 alias は 1 回限りの承認だけにする。
    pub fn without_session_grants(mut self) -> Self {
        self.session_grants = false;
        self
    }

    /// 許可済みの分類を引き継ぐ。
    pub fn with_grants(self, grants: BTreeSet<ToolClass>) -> Self {
        *self.grants.lock().expect("approval grants") = grants;
        self
    }

    /// この分類をターンの残りの間許可済みかを返す。
    pub fn granted(&self, class: ToolClass) -> bool {
        self.grants
            .lock()
            .expect("approval grants")
            .contains(&class)
    }

    /// この分類をターンの残りの間許可する。
    pub fn grant(&self, class: ToolClass) {
        self.grants.lock().expect("approval grants").insert(class);
    }

    /// 許可済みの分類を返す。
    pub fn granted_classes(&self) -> BTreeSet<ToolClass> {
        self.grants.lock().expect("approval grants").clone()
    }

    /// 進行中の待機を含め、承認待機に費やした時間を返す。重複する待機は一度だけ数える。
    /// 計測は `wait()` が最初にポーリングされた時点で始まる。
    pub fn waiting_total(&self) -> Duration {
        self.wait_timing().0
    }

    pub(crate) fn wait_timing(&self) -> (Duration, Option<Instant>) {
        let timing = self.clock.timing.lock().expect("approval wait clock");
        (
            timing.total
                + timing
                    .started
                    .map_or(Duration::ZERO, |start| start.elapsed()),
            timing.started,
        )
    }

    pub(crate) async fn resumed(&self) {
        self.clock.resumed.notified().await;
    }

    /// HTTP 配信前に要求を登録し、配信イベントと待機ハンドルを返す。
    pub fn request(
        &self,
        tool_call_id: &str,
        title: &str,
        kind: &str,
    ) -> Result<(TurnEvent, PendingApproval), RuntimeError> {
        self.request_with(tool_call_id, title, kind, None, None, false)
    }

    /// `start_command` の承認を登録する。`command` は Host が札と title を作るための生の命令と cwd。
    pub fn request_command(
        &self,
        tool_call_id: &str,
        title: &str,
        command: kotoyose_domain::ApprovalCommand,
    ) -> Result<(TurnEvent, PendingApproval), RuntimeError> {
        self.request_with(tool_call_id, title, "execute", None, Some(command), false)
    }

    /// セッション許可を選べない (1 回限りの) 承認を登録する。
    pub fn request_once(
        &self,
        tool_call_id: &str,
        title: &str,
        kind: &str,
    ) -> Result<(TurnEvent, PendingApproval), RuntimeError> {
        self.request_with(tool_call_id, title, kind, None, None, true)
    }

    /// 質問への回答を求める要求を登録する。セッション許可の対象にならない。
    pub fn request_questions(
        &self,
        tool_call_id: &str,
        title: &str,
        questions: Vec<ApprovalQuestion>,
    ) -> Result<(TurnEvent, PendingApproval), RuntimeError> {
        self.request_with(tool_call_id, title, "other", Some(questions), None, false)
    }

    fn request_with(
        &self,
        tool_call_id: &str,
        title: &str,
        kind: &str,
        questions: Option<Vec<ApprovalQuestion>>,
        command: Option<kotoyose_domain::ApprovalCommand>,
        once: bool,
    ) -> Result<(TurnEvent, PendingApproval), RuntimeError> {
        let asks = questions.is_some();
        let review = if asks {
            Vec::new()
        } else {
            self.reviews
                .lock()
                .expect("advice reviews")
                .get(tool_call_id)
                .map(|reviewed| reviewed.notes.clone())
                .unwrap_or_default()
        };
        let session_grants = self.session_grants && !asks && !once;
        let pending = self.registry.register(
            &self.principal,
            self.clock.clone(),
            self.timeout,
            session_grants,
            questions.clone(),
        )?;
        Ok((
            TurnEvent::PermissionRequest {
                request_id: pending.id.clone(),
                tool_call_id: tool_call_id.into(),
                title: title.into(),
                tool_kind: kind.into(),
                questions,
                command,
                review,
                once: !session_grants && !asks,
            },
            pending,
        ))
    }
}
