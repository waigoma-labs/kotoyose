use crate::RuntimeError;
use kotoyose_domain::{
    ApprovalAnswer, ApprovalDecision, ApprovalQuestion, TurnEvent, approval::ToolClass,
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
    /// 許可した `start_command` の札 (使い捨て)。サーバーは起動の前に照合して消費する。
    tickets: Mutex<VecDeque<CommandTicket>>,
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
            tickets: Mutex::default(),
        }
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
        let pending = self.registry.register(
            &self.principal,
            self.clock.clone(),
            self.timeout,
            self.session_grants && !asks && !once,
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
            },
            pending,
        ))
    }
}
