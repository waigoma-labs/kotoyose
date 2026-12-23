//! 委譲の子の承認の段 ③: 判断役が決めなかった要求を、親 agent に聞く。
//!
//! 流れ (子の turn の中、判断役の次):
//! 1. 親の会話が Console の会話で、**今 turn が動いていなくて**、自動起床の上限に余裕 (`chain + 1 < limit`。最後の 1 回は
//!    完了通知のために残す) があり、親の接続が道具の中身を受け取れるときだけ進む。
//!    親が turn の最中なら待たずに次の段 (利用者) へ回す (初版。3c の途中指示の後で改める)。
//! 2. 要求を `waiting` に登録し、親の会話へ `ApprovalRequest` の通知を積み、親を起こす (`try_wake`。`chain` を数える)。
//!    登録から窓 (既定 90 秒。0 か 30〜300 秒) が切れるまで、親の `answer_approval` を待つ。**この間、利用者の画面には出さない**
//!    (runtime が利用者へ出すのは、助言者が `Pass` を返した後)。
//! 3. 答えが来る (許す・断る)、窓が切れる、親の turn が答えずに終わる、子の turn が取り消されて future が drop される、の
//!    どれかで終わる。終わると登録と、まだ親に届いていない通知は消える。
//!
//! **最初の 1 件の答えだけが有効**。登録の取り出しは錠の中で 1 回だけ成功し、取り出した側 (答え・窓の期限・親の終了)
//! だけが待っている future へ結果を送る。待っていない要求への答えは「もう待っていない」。
use super::{
    Delegation, Notice, NoticeKind, TaskStatus,
    grants::{Caller, Grant},
    notices::ApprovalNotice,
    wake::{effective_auto_wake, parent_details_allowed},
};
use crate::{ADMIN_OWNER, AppState};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

/// `answer_approval` の理由の長さ (文字)。伏せ・整形は受け取った側 (判断役) が行う。
pub(crate) const ANSWER_REASON_MAX_CHARS: usize = 600;

/// 親へ見せる、要求の中身。**どの欄も伏せて短く切り済み**。
#[derive(Debug, Clone)]
pub(crate) struct Summary {
    pub class: String,
    pub tool: String,
    pub input: String,
    pub judge: String,
    /// 許す答えを採れない理由。`None` なら許せる。
    pub allow_blocked: Option<String>,
}

/// 待っている要求を求める側。
pub(crate) struct ParentAsk {
    pub owner: String,
    pub parent_key: String,
    /// 承認を求めた子の会話キーと名前。
    pub child_key: String,
    pub label: String,
    pub window: Duration,
    pub summary: Summary,
}

/// 窓が終わるまでに起きたこと。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParentOutcome {
    /// 親が答えた。`reason` は親が書いた文 (未整形)。
    Answered { allow: bool, reason: String },
    /// 親へ聞いたが、答えが来なかった。
    NoAnswer(NoAnswer),
    /// 親へ聞かずに、次の段へ回した。
    Skipped(ParentSkip),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoAnswer {
    /// 窓が切れた。
    Window,
    /// 要求を受け取った親の turn が、答えずに終わった。
    ParentEnded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParentSkip {
    /// 親の会話が Console の会話ではない (起こせない)。
    NotConsole,
    /// Host が止まりつつある・会話が消された。
    Gone,
    /// 親が turn の最中。
    Busy,
    /// 自動起床の上限 (0 を含む) に達している。
    Limit,
    /// 親の前の turn が失敗していて、次の送信まで自動起床が保留されている。
    Held,
    /// 親の設定を読めず、起こせない。
    Unavailable,
    /// Secret store を読めず、親へ渡す文を伏せられない。
    SecretStore,
    /// 起こそうとしたが、親の turn が始まらなかった。
    NotWoken,
    /// 親は許せない要求 (team limit が `Ask`・入力が不完全・追加の権限)。断りだけを求めて起こすことはしない。
    Blocked,
    /// 親の接続のデータポリシーが、道具の中身を渡せない。
    DetailsHidden,
    /// 判断役が回数の上限・遮断器で動かなかった (遅れや使いすぎの最中に、親まで起こさない)。
    JudgeNotRun,
    /// この turn で親に聞ける回数に達した。
    QueryCap,
    /// この turn で、親が一度答えなかった (窓切れ・答えずに終了・起こせなかった)。以降は聞かない。
    Silent,
}

impl ParentSkip {
    /// 利用者・記録に出す短い理由。
    pub(crate) fn why(self) -> &'static str {
        match self {
            Self::NotConsole => "not a Console conversation",
            Self::Gone => "the conversation is gone or the host is stopping",
            Self::Busy => "it was busy",
            Self::Limit => "the automatic resume limit is reached",
            Self::Held => "automatic resume is on hold",
            Self::Unavailable => "its settings could not be read",
            Self::SecretStore => "the secret store could not be read",
            Self::NotWoken => "it could not be woken",
            Self::Blocked => "it could not have allowed this request anyway",
            Self::DetailsHidden => "its connection does not receive tool details",
            Self::JudgeNotRun => "the judge did not run (limit or pause)",
            Self::QueryCap => "the limit of questions per turn is reached",
            Self::Silent => "it did not answer earlier in this turn",
        }
    }
}

impl ParentOutcome {
    /// 親が応じなかった (窓切れ・答えずに終了・起こせなかった)。同じ turn の以降の要求では聞かない。
    pub(crate) fn unanswered(&self) -> bool {
        matches!(
            self,
            Self::NoAnswer(_) | Self::Skipped(ParentSkip::NotWoken)
        )
    }

    /// 親を起こして実際に聞いた。1 turn の回数 (`QueryCap`) に数える。
    pub(crate) fn asked(&self) -> bool {
        matches!(self, Self::Answered { .. } | Self::NoAnswer(_))
    }
}

pub(crate) enum Reply {
    Answer {
        allow: bool,
        reason: String,
    },
    Ended,
    /// 会話が消された・Host が止まりつつある。
    Gone,
}

/// 通知を受け取った親の turn。答えられるのは、この turn の grant だけ。
struct Taken {
    turn_id: String,
    /// この turn へ渡した通知が、道具の中身を含むか (受け取る接続のデータポリシー)。
    with_details: bool,
}

struct Waiting {
    owner: String,
    parent_key: String,
    label: String,
    summary: Summary,
    deadline: Instant,
    taken: Option<Taken>,
    reply: oneshot::Sender<Reply>,
}

/// 親の答えを待っている要求の台帳。
#[derive(Default)]
pub(crate) struct ParentApprovals {
    waiting: Mutex<HashMap<String, Waiting>>,
}

impl ParentApprovals {
    fn with<T>(&self, apply: impl FnOnce(&mut HashMap<String, Waiting>) -> T) -> T {
        apply(&mut self.waiting.lock().expect("parent approvals"))
    }

    /// まだ親の答えを待っているか。
    pub(crate) fn is_waiting(&self, request_id: &str) -> bool {
        self.with(|waiting| waiting.contains_key(request_id))
    }

    /// 取り出す。取り出せた側だけが結果を決める。
    fn take(&self, request_id: &str) -> Option<Waiting> {
        self.with(|waiting| waiting.remove(request_id))
    }

    /// 試験用: 要求 1 件を登録する (親は `admin` の `parent`)。
    #[cfg(test)]
    pub(crate) fn insert_for_test(&self, id: &str, reply: oneshot::Sender<Reply>) {
        self.with(|waiting| {
            waiting.insert(
                id.into(),
                Waiting {
                    owner: "admin".into(),
                    parent_key: "parent".into(),
                    label: "worker".into(),
                    summary: Summary {
                        class: "edit".into(),
                        tool: "t".into(),
                        input: String::new(),
                        judge: "j".into(),
                        allow_blocked: None,
                    },
                    deadline: Instant::now() + Duration::from_secs(60),
                    taken: None,
                    reply,
                },
            );
        });
    }

    /// 親の turn が通知を受け取った。以降、その turn の grant だけがその要求に答えられる。
    /// `with_details` は、その turn へ渡した通知が道具の中身を含むか。
    pub(crate) fn mark_taken(&self, notices: &[Notice], turn_id: &str, with_details: bool) {
        self.with(|waiting| {
            for notice in notices {
                if matches!(notice.kind, NoticeKind::ApprovalRequest(_))
                    && let Some(entry) = waiting.get_mut(&notice.task_id)
                {
                    entry.taken = Some(Taken {
                        turn_id: turn_id.to_owned(),
                        with_details,
                    });
                }
            }
        });
    }

    /// その親の会話で待っている要求をすべて終わらせ、子を次の段 (利用者) へ回す (会話の削除)。
    pub(crate) fn release_conversation(&self, owner: &str, parent_key: &str) {
        let released: Vec<Waiting> = self.with(|waiting| {
            let ids: Vec<String> = waiting
                .iter()
                .filter(|(_, entry)| entry.owner == owner && entry.parent_key == parent_key)
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter()
                .filter_map(|id| waiting.remove(&id))
                .collect()
        });
        for waiting in released {
            let _ = waiting.reply.send(Reply::Gone);
        }
    }

    /// 親の turn が受け取った通知のうち、まだ答えを待っているものを「答えずに終わった」にする。
    pub(crate) fn close_taken(&self, taken: &[Notice]) {
        for notice in taken {
            if matches!(notice.kind, NoticeKind::ApprovalRequest(_))
                && let Some(waiting) = self.take(&notice.task_id)
            {
                let _ = waiting.reply.send(Reply::Ended);
            }
        }
    }
}

/// 待つ future が終わる (答え・窓・子の取消の drop) と、登録と届いていない通知を消す。
struct Registered<'a> {
    delegation: &'a Delegation,
    owner: String,
    parent_key: String,
    request_id: String,
}

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        let _ = self.delegation.parent_approvals.take(&self.request_id);
        self.delegation
            .withdraw_notice(&self.owner, &self.parent_key, &self.request_id);
    }
}

/// `answer_approval` が断る理由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AnswerRefused {
    /// 待っていない (答え済み・窓が切れた・別の会話の要求・存在しない)。
    NotWaiting,
    /// 許す答えは採れない (理由つき)。断る答えなら採れる。
    AllowNotPossible(String),
}

impl Delegation {
    /// 親の turn が通知を受け取った。以降、その turn の grant だけが承認の求めに答えられる (`with_details` は、
    /// その turn へ渡した通知が道具の中身を含むか)。turn の起動の直後、同期で呼ぶ。
    pub(crate) fn mark_approvals_taken(
        &self,
        notices: &[Notice],
        turn_id: &str,
        with_details: bool,
    ) {
        self.parent_approvals
            .mark_taken(notices, turn_id, with_details);
    }

    /// 親 agent に聞く (段 ③)。判断役が決めなかった要求を、窓が終わるまで待つ。
    pub(crate) async fn ask_parent(
        self: &Arc<Self>,
        state: &Arc<AppState>,
        ask: ParentAsk,
    ) -> ParentOutcome {
        self.ask_parent_after_check(state, ask, std::future::ready(()))
            .await
    }

    /// `ask_parent` の本体。`after_check` は、最初の「親が動いているか」の確認の後に待つ。確認の後に利用者が
    /// 親の会話で別の turn を始める競合を、試験で再現するための継ぎ目で、本番は何もしない。
    async fn ask_parent_after_check(
        self: &Arc<Self>,
        state: &Arc<AppState>,
        ask: ParentAsk,
        after_check: impl std::future::Future<Output = ()>,
    ) -> ParentOutcome {
        let ParentAsk {
            owner,
            parent_key,
            child_key,
            label,
            window,
            summary,
        } = ask;
        let skip = |why| ParentOutcome::Skipped(why);
        if owner != ADMIN_OWNER {
            return skip(ParentSkip::NotConsole);
        }
        if state.work.is_draining() || self.is_forgotten(&owner, &parent_key) {
            return skip(ParentSkip::Gone);
        }
        // 親が turn の最中なら、待たずに利用者へ (3c の後で改める)。起動の準備中 (予約を持っていて、turn がまだ
        // 見えない) も、動いている親と同じに扱う。起こそうとしても、予約が取れず通知が渡らないため。
        if state.turns.live_parent(&owner, &parent_key).is_some()
            || state.turns.is_reserved(&owner, &parent_key)
        {
            return skip(ParentSkip::Busy);
        }
        after_check.await;
        // 起こせるかを、起床と同じ上限で先に確かめる (起こせないものを窓の間ずっと待たない)。
        let (settings, chain) = match self.last_parent(&owner, &parent_key).await {
            Ok(last) => last,
            Err(_) => return skip(ParentSkip::Unavailable),
        };
        let (limit, details) = {
            let config = state.config.read().await;
            (
                effective_auto_wake(&config, &settings),
                parent_details_allowed(&config, &settings),
            )
        };
        // 最後の 1 回は、子の完了通知のために残す (承認の求めでは使い切らない)。
        if limit == 0 || chain.saturating_add(1) >= limit {
            return skip(ParentSkip::Limit);
        }
        // 親の接続が道具の中身を受け取れないなら、親には判断の材料が無い。聞かずに利用者へ。
        if !details {
            return skip(ParentSkip::DetailsHidden);
        }

        let request_id = format!("apr_{}", uuid::Uuid::new_v4().simple());
        let deadline = Instant::now() + window;
        let (reply, mut answer) = oneshot::channel();
        let notice = Notice {
            kind: NoticeKind::ApprovalRequest(ApprovalNotice {
                class: summary.class.clone(),
                tool: summary.tool.clone(),
                input: summary.input.clone(),
                judge: summary.judge.clone(),
                allow_blocked: summary.allow_blocked.clone(),
                deadline,
            }),
            task_id: request_id.clone(),
            label: label.clone(),
            conversation_id: child_key,
            status: TaskStatus::Running,
            text: String::new(),
            earlier_text_omitted: false,
            error: None,
            worktree: None,
            wake: true,
        };
        self.parent_approvals.with(|waiting| {
            waiting.insert(
                request_id.clone(),
                Waiting {
                    owner: owner.clone(),
                    parent_key: parent_key.clone(),
                    label,
                    summary,
                    deadline,
                    taken: None,
                    reply,
                },
            );
        });
        // 以降の戻りと future の drop で、登録と届いていない通知を消す。
        let _registered = Registered {
            delegation: self,
            owner: owner.clone(),
            parent_key: parent_key.clone(),
            request_id: request_id.clone(),
        };
        self.notify(&owner, &parent_key, notice);
        if !self.should_wake(&owner, &parent_key) {
            return skip(ParentSkip::Held);
        }
        let mut wake = self.try_wake(state, &owner, &parent_key);
        if wake.is_none() {
            return skip(ParentSkip::NotWoken);
        }

        let expired = tokio::time::sleep(window);
        tokio::pin!(expired);
        let mut draining = state.work.watch_draining();
        loop {
            tokio::select! {
                reply = &mut answer => return Self::reply(reply.ok()),
                () = &mut expired => break,
                () = async {
                    // Host が止まりつつある。窓を待たず、子を利用者へ回す。
                    if draining.wait_for(|on| *on).await.is_err() {
                        std::future::pending::<()>().await;
                    }
                } => return skip(ParentSkip::Gone),
                _ = async { wake.as_mut().expect("guarded").await }, if wake.is_some() => {
                    wake = None;
                    // 起こす試みが終わった。通知がまだ届いていないなら、起こせていない。別の turn が先に始まって
                    // 動いていても、その turn は通知を受け取らない (起床の予約が取れなかった) ので、窓を待たず利用者へ回す。
                    if self.notice_pending(&owner, &parent_key, &request_id) {
                        return skip(ParentSkip::NotWoken);
                    }
                }
            }
        }
        // 窓が切れた。取り出せたら答えは無い。先に取り出されていたら、答え (か親の終了) がもうすぐ届く。
        match self.parent_approvals.take(&request_id) {
            Some(_) => ParentOutcome::NoAnswer(NoAnswer::Window),
            None => Self::reply(answer.await.ok()),
        }
    }

    fn reply(reply: Option<Reply>) -> ParentOutcome {
        match reply {
            Some(Reply::Answer { allow, reason }) => ParentOutcome::Answered { allow, reason },
            Some(Reply::Gone) => ParentOutcome::Skipped(ParentSkip::Gone),
            Some(Reply::Ended) | None => ParentOutcome::NoAnswer(NoAnswer::ParentEnded),
        }
    }

    /// 親の会話の `pending` に、まだ取り出されていない通知があるか。
    fn notice_pending(&self, owner: &str, key: &str, request_id: &str) -> bool {
        self.notices
            .lock()
            .unwrap()
            .pending
            .get(&(owner.to_owned(), key.to_owned()))
            .is_some_and(|pending| pending.iter().any(|notice| notice.task_id == request_id))
    }

    /// まだ親へ渡していない要求の通知を取り下げる (要求が終わったので、古い要求を親に見せない)。
    fn withdraw_notice(&self, owner: &str, key: &str, request_id: &str) {
        let mut queue = self.notices.lock().unwrap();
        let conversation = (owner.to_owned(), key.to_owned());
        if let Some(pending) = queue.pending.get_mut(&conversation) {
            pending.retain(|notice| notice.task_id != request_id);
            if pending.is_empty() {
                queue.pending.remove(&conversation);
            }
        }
    }

    /// `list_pending_approvals`: **この turn が通知を受け取った**子の要求で、まだ答えを待っているもの。
    /// 通知と同じく、受け取った接続が道具の中身を渡せないなら、道具・入力・判断役の答えは返さない。
    pub fn list_pending_approvals(&self, caller: &Caller) -> Result<Value, super::ToolError> {
        let grant = approval_grant(caller)?;
        Ok(self.list_for(&Asker::of(grant)))
    }

    fn list_for(&self, asker: &Asker<'_>) -> Value {
        let mut rows: Vec<(Instant, Value)> = self.parent_approvals.with(|waiting| {
            waiting
                .iter()
                .filter(|(_, entry)| entry.is_for(asker))
                .map(|(request_id, entry)| {
                    let seconds = entry
                        .deadline
                        .saturating_duration_since(Instant::now())
                        .as_secs();
                    let with_details = entry.taken.as_ref().is_some_and(|taken| taken.with_details);
                    let mut row = json!({
                        "request_id": request_id,
                        "agent": entry.label,
                        "class": entry.summary.class,
                        "can_allow": entry.summary.allow_blocked.is_none(),
                        "allow_blocked": entry.summary.allow_blocked,
                        "expires_in_seconds": seconds,
                        "details_included": with_details,
                    });
                    if with_details {
                        row["tool"] = json!(entry.summary.tool);
                        row["input"] = json!(entry.summary.input);
                        row["judge"] = json!(entry.summary.judge);
                    }
                    (entry.deadline, row)
                })
                .collect()
        });
        rows.sort_by_key(|(deadline, _)| *deadline);
        json!({"approvals": rows.into_iter().map(|(_, row)| row).collect::<Vec<_>>()})
    }

    /// `answer_approval`: 最初の 1 件の答えだけが有効。許す答えは、team limit などで許せる要求にだけ採る。
    /// 答えられるのは、その要求の通知を受け取った親の turn の grant だけ (別の turn・別の会話は「もう待っていない」)。
    pub fn answer_approval(
        &self,
        caller: &Caller,
        request_id: &str,
        allow: bool,
        reason: &str,
    ) -> Result<Value, super::ToolError> {
        let grant = approval_grant(caller)?;
        self.answer_as(&Asker::of(grant), request_id, allow, reason)
    }

    fn answer_as(
        &self,
        asker: &Asker<'_>,
        request_id: &str,
        allow: bool,
        reason: &str,
    ) -> Result<Value, super::ToolError> {
        let refused = |why: AnswerRefused| {
            super::ToolError(match why {
                AnswerRefused::NotWaiting => "That request is no longer waiting for an answer: it was already answered, its window ended, or it is not one this turn was given.".into(),
                AnswerRefused::AllowNotPossible(why) => format!(
                    "An allow cannot be given for this request: {why}. You can deny it, or leave it unanswered so that the user is asked."
                ),
            })
        };
        let reason: String = reason.chars().take(ANSWER_REASON_MAX_CHARS).collect();
        let waiting = self.parent_approvals.with(|waiting| {
            let entry = waiting.get(request_id).filter(|entry| entry.is_for(asker));
            match entry {
                None => Err(AnswerRefused::NotWaiting),
                Some(entry) => match (&entry.summary.allow_blocked, allow) {
                    (Some(why), true) => Err(AnswerRefused::AllowNotPossible(why.clone())),
                    _ => Ok(waiting.remove(request_id).expect("checked")),
                },
            }
        });
        let waiting = waiting.map_err(refused)?;
        // 待つ側が先に諦めていれば、送れない。
        waiting
            .reply
            .send(Reply::Answer { allow, reason })
            .map_err(|_| refused(AnswerRefused::NotWaiting))?;
        Ok(json!({
            "status": "recorded",
            "decision": if allow { "allow" } else { "deny" },
        }))
    }
}

/// 答える・一覧を見る側。親の turn の grant から決まる。
struct Asker<'a> {
    owner: &'a str,
    parent_key: &'a str,
    /// 親の turn の ID。結び付く前は空 (何にも答えられない)。
    turn_id: &'a str,
}

impl<'a> Asker<'a> {
    fn of(grant: &'a Grant) -> Self {
        Self {
            owner: &grant.owner,
            parent_key: &grant.parent_conversation_key,
            turn_id: grant.parent_turn_id(),
        }
    }
}

impl Waiting {
    /// この turn が、通知を受け取った親か。
    fn is_for(&self, asker: &Asker<'_>) -> bool {
        self.owner == asker.owner
            && self.parent_key == asker.parent_key
            && !asker.turn_id.is_empty()
            && self
                .taken
                .as_ref()
                .is_some_and(|taken| taken.turn_id == asker.turn_id)
    }
}

/// 道具を呼べるのは、親の turn (grant) だけ。API キーには親の会話が無い。
fn approval_grant(caller: &Caller) -> Result<&Arc<Grant>, super::ToolError> {
    match caller {
        Caller::Grant(grant) if !grant.is_revoked() => Ok(grant),
        Caller::Grant(_) => Err(super::ToolError("This agent's turn has ended".into())),
        Caller::ApiKey { .. } => Err(super::ToolError(
            "Approval requests belong to a conversation; an API key has none".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delegation::{Delegation, GrantSpec, grants::Caller, notices::ApprovalNotice};
    use crate::routes::chat_turn::TurnOrigin;

    fn summary(blocked: Option<&str>) -> Summary {
        Summary {
            class: "edit".into(),
            tool: "Edit a.rs".into(),
            input: "{}".into(),
            judge: "unsure — x".into(),
            allow_blocked: blocked.map(Into::into),
        }
    }

    fn notice(id: &str) -> Notice {
        Notice {
            kind: NoticeKind::ApprovalRequest(ApprovalNotice {
                class: "edit".into(),
                tool: "t".into(),
                input: String::new(),
                judge: "j".into(),
                allow_blocked: None,
                deadline: Instant::now() + Duration::from_secs(60),
            }),
            task_id: id.into(),
            label: "worker".into(),
            conversation_id: "child".into(),
            status: TaskStatus::Running,
            text: String::new(),
            earlier_text_omitted: false,
            error: None,
            worktree: None,
            wake: true,
        }
    }

    /// 親 `parent` の会話で、まだどの turn にも渡っていない要求を登録する。
    fn register(
        delegation: &Delegation,
        id: &str,
        blocked: Option<&str>,
    ) -> oneshot::Receiver<Reply> {
        let (reply, rx) = oneshot::channel();
        delegation.parent_approvals.with(|waiting| {
            waiting.insert(
                id.into(),
                Waiting {
                    owner: "admin".into(),
                    parent_key: "parent".into(),
                    label: "worker".into(),
                    summary: summary(blocked),
                    deadline: Instant::now() + Duration::from_secs(60),
                    taken: None,
                    reply,
                },
            );
        });
        rx
    }

    fn asker<'a>(key: &'a str, turn: &'a str) -> Asker<'a> {
        Asker {
            owner: "admin",
            parent_key: key,
            turn_id: turn,
        }
    }

    fn answer(
        delegation: &Delegation,
        who: &Asker<'_>,
        id: &str,
        allow: bool,
        reason: &str,
    ) -> Result<Value, super::super::ToolError> {
        delegation.answer_as(who, id, allow, reason)
    }

    /// 起こす試みが終わっても通知が親に渡っていなければ、そのとき別の親の turn が動いていても (確認の後に利用者が
    /// 始めた)、窓を待たず利用者へ回す。通知は取り下げる。
    #[tokio::test(start_paused = true)]
    async fn a_wake_that_ended_without_delivering_is_not_waited_for_even_if_a_turn_runs() {
        use crate::{
            AdminAuthConfig,
            turn_start::{TurnStart, start_turn},
        };
        use kotoyose_domain::ConfigV2;
        use kotoyose_runtime::{AgentDriver, RuntimeError, TurnRequest, TurnStream};
        use kotoyose_storage::{InteractionRecord, StoragePool};

        struct Hang;

        #[async_trait::async_trait]
        impl AgentDriver for Hang {
            async fn run_turn(&self, _: TurnRequest) -> Result<TurnStream, RuntimeError> {
                Ok(Box::pin(futures_util::stream::pending()))
            }
        }

        let config = ConfigV2::from_yaml_str(
            "
version: 2
connections:
  local: {driver: openai, data_policy: no_training, auth: {kind: local_llm, base_url: 'http://localhost:9'}}
aliases:
  fast: {connection: local, model: test}
settings:
  approval_judge:
    parent_window_seconds: 300
",
        )
        .unwrap();
        let state = AppState::with_drivers(
            config,
            None,
            StoragePool::memory(),
            AdminAuthConfig::new("admin", None),
            None,
            [("local".into(), Arc::new(Hang) as Arc<dyn AgentDriver>)].into(),
        );
        // 親の前の turn (これから起こす対象の設定を持つ)。
        let previous = state
            .sessions
            .record_received(InteractionRecord {
                api_key_name: Some(ADMIN_OWNER.into()),
                conversation_key: Some("parent".into()),
                metadata: json!({"turn_settings": {"model": "fast", "approvals": false}}),
                ..Default::default()
            })
            .await
            .unwrap();
        state
            .sessions
            .record_completed(previous, "", None, None)
            .await
            .unwrap();
        let ask = ParentAsk {
            owner: ADMIN_OWNER.into(),
            parent_key: "parent".into(),
            child_key: "child".into(),
            label: "worker".into(),
            window: Duration::from_secs(300),
            summary: summary(None),
        };
        // 確認 (親は眠っている) の後に、利用者が親の会話で新しい turn を始める。
        let user_turn = async {
            start_turn(
                state.clone(),
                TurnStart {
                    policy: None,
                    owner: ADMIN_OWNER.into(),
                    conversation_key: "parent".into(),
                    body: serde_json::from_value(json!({
                        "model": "fast", "stream": true,
                        "messages": [{"role": "user", "content": "hello"}],
                    }))
                    .unwrap(),
                    approvals: false,
                    origin: TurnOrigin::Direct,
                    default_timeout_seconds: None,
                },
            )
            .await
            .unwrap();
        };
        let before = tokio::time::Instant::now();
        let outcome = state
            .delegation
            .ask_parent_after_check(&state, ask, user_turn)
            .await;
        assert_eq!(outcome, ParentOutcome::Skipped(ParentSkip::NotWoken));
        assert!(
            before.elapsed() < Duration::from_secs(300),
            "the window was not waited for"
        );
        assert!(state.turns.live_parent(ADMIN_OWNER, "parent").is_some());
        assert!(
            state
                .delegation
                .take_notices(ADMIN_OWNER, "parent")
                .commit()
                .is_empty(),
            "the withdrawn request is not left for the user's turn"
        );
    }

    #[test]
    fn only_an_answer_or_a_window_that_was_waited_for_counts_as_asked_and_a_silent_parent_is_counted()
     {
        let answered = ParentOutcome::Answered {
            allow: true,
            reason: String::new(),
        };
        let silent = [
            ParentOutcome::NoAnswer(NoAnswer::Window),
            ParentOutcome::NoAnswer(NoAnswer::ParentEnded),
            ParentOutcome::Skipped(ParentSkip::NotWoken),
        ];
        assert!(answered.asked() && !answered.unanswered());
        for outcome in silent {
            assert!(outcome.unanswered(), "{outcome:?}");
        }
        // 聞かなかった・聞けなかったものは、回数に数えず、親を黙った親にもしない。
        for skip in [
            ParentSkip::Busy,
            ParentSkip::Limit,
            ParentSkip::Held,
            ParentSkip::Blocked,
            ParentSkip::DetailsHidden,
            ParentSkip::JudgeNotRun,
            ParentSkip::QueryCap,
            ParentSkip::Silent,
            ParentSkip::SecretStore,
            ParentSkip::Gone,
            ParentSkip::NotConsole,
            ParentSkip::Unavailable,
        ] {
            let outcome = ParentOutcome::Skipped(skip);
            assert!(!outcome.asked() && !outcome.unanswered(), "{skip:?}");
            assert!(!skip.why().is_empty());
        }
        assert!(ParentOutcome::NoAnswer(NoAnswer::Window).asked());
    }

    #[test]
    fn the_first_taker_wins_and_a_closed_request_cannot_be_answered() {
        let delegation = Delegation::default();
        let mut rx = register(&delegation, "apr_1", None);
        delegation
            .parent_approvals
            .mark_taken(&[notice("apr_1")], "turn-1", true);
        // 親の turn が受け取ったのに答えずに終わった。
        delegation.parent_approvals.close_taken(&[notice("apr_1")]);
        assert!(matches!(rx.try_recv(), Ok(Reply::Ended)));
        assert!(!delegation.parent_approvals.is_waiting("apr_1"));
        let refused = answer(
            &delegation,
            &asker("parent", "turn-1"),
            "apr_1",
            false,
            "late",
        )
        .unwrap_err();
        assert!(refused.0.contains("no longer waiting"), "{refused}");
        // もう一度閉じても、何も起きない。
        delegation.parent_approvals.close_taken(&[notice("apr_1")]);
    }

    #[test]
    fn an_answer_to_a_request_whose_waiter_is_gone_is_not_waiting() {
        let delegation = Delegation::default();
        drop(register(&delegation, "apr_1", None));
        delegation
            .parent_approvals
            .mark_taken(&[notice("apr_1")], "turn-1", true);
        let refused =
            answer(&delegation, &asker("parent", "turn-1"), "apr_1", false, "").unwrap_err();
        assert!(refused.0.contains("no longer waiting"), "{refused}");
        assert!(!delegation.parent_approvals.is_waiting("apr_1"));
    }

    #[test]
    fn a_refused_allow_leaves_the_request_waiting_and_an_unwritten_reason_is_capped() {
        let delegation = Delegation::default();
        let mut rx = register(&delegation, "apr_1", Some("the team limit"));
        delegation
            .parent_approvals
            .mark_taken(&[notice("apr_1")], "turn-1", true);
        let parent = asker("parent", "turn-1");
        let refused = answer(&delegation, &parent, "apr_1", true, "ok").unwrap_err();
        assert!(refused.0.contains("the team limit"), "{refused}");
        assert!(delegation.parent_approvals.is_waiting("apr_1"));
        answer(&delegation, &parent, "apr_1", false, &"x".repeat(5_000)).unwrap();
        let Ok(Reply::Answer { allow, reason }) = rx.try_recv() else {
            panic!("an answer");
        };
        assert!(!allow);
        assert_eq!(reason.chars().count(), ANSWER_REASON_MAX_CHARS);
    }

    #[test]
    fn only_the_turn_that_took_the_notice_can_answer_or_list_it() {
        let delegation = Delegation::default();
        let mut rx = register(&delegation, "apr_1", None);
        // まだどの turn にも渡っていない。
        assert!(answer(&delegation, &asker("parent", "turn-1"), "apr_1", false, "").is_err());
        assert!(
            delegation.list_for(&asker("parent", "turn-1"))["approvals"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        delegation
            .parent_approvals
            .mark_taken(&[notice("apr_1")], "turn-1", true);
        // 別の turn・別の会話・結び付く前 (空の ID) の grant は答えられず、一覧にも出ない。
        for other in [
            asker("parent", "turn-2"),
            asker("elsewhere", "turn-1"),
            asker("parent", ""),
        ] {
            assert!(answer(&delegation, &other, "apr_1", false, "").is_err());
            assert!(
                delegation.list_for(&other)["approvals"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
        }
        assert!(delegation.parent_approvals.is_waiting("apr_1"));
        assert_eq!(
            delegation.list_for(&asker("parent", "turn-1"))["approvals"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        answer(
            &delegation,
            &asker("parent", "turn-1"),
            "apr_1",
            false,
            "no",
        )
        .unwrap();
        assert!(matches!(
            rx.try_recv(),
            Ok(Reply::Answer { allow: false, .. })
        ));
    }

    #[test]
    fn the_list_leaves_out_the_details_a_restricted_connection_did_not_receive() {
        let delegation = Delegation::default();
        let _full = register(&delegation, "apr_full", None);
        let _hidden = register(&delegation, "apr_hidden", None);
        delegation
            .parent_approvals
            .mark_taken(&[notice("apr_full")], "turn-1", true);
        delegation
            .parent_approvals
            .mark_taken(&[notice("apr_hidden")], "turn-2", false);
        let full = delegation.list_for(&asker("parent", "turn-1"));
        let row = &full["approvals"][0];
        assert_eq!(row["tool"], "Edit a.rs");
        assert_eq!(row["judge"], "unsure — x");
        let hidden = delegation.list_for(&asker("parent", "turn-2"));
        let row = &hidden["approvals"][0];
        assert_eq!(row["request_id"], "apr_hidden");
        for field in ["tool", "input", "judge"] {
            assert!(row.get(field).is_none(), "{field} must not be listed");
        }
        assert_eq!(row["details_included"], false);
    }

    #[test]
    fn a_deleted_conversation_releases_its_waiting_requests_only() {
        let delegation = Delegation::default();
        let mut mine = register(&delegation, "apr_1", None);
        let (reply, mut other) = oneshot::channel();
        delegation.parent_approvals.with(|waiting| {
            waiting.insert(
                "apr_2".into(),
                Waiting {
                    owner: "admin".into(),
                    parent_key: "other".into(),
                    label: "worker".into(),
                    summary: summary(None),
                    deadline: Instant::now() + Duration::from_secs(60),
                    taken: None,
                    reply,
                },
            );
        });
        delegation
            .parent_approvals
            .release_conversation("admin", "parent");
        assert!(matches!(mine.try_recv(), Ok(Reply::Gone)));
        assert!(!delegation.parent_approvals.is_waiting("apr_1"));
        assert!(delegation.parent_approvals.is_waiting("apr_2"));
        assert!(other.try_recv().is_err());
    }

    #[test]
    fn an_api_key_has_no_conversation_to_answer_for() {
        let delegation = Delegation::default();
        let key = Caller::ApiKey {
            name: "k".into(),
            policy: Default::default(),
        };
        assert!(delegation.list_pending_approvals(&key).is_err());
        assert!(
            delegation
                .answer_approval(&key, "apr_1", false, "")
                .is_err()
        );
        // grant でも、親の turn に結び付く前は何も見えず、答えられない。
        let grant = Caller::Grant(
            delegation
                .issue(GrantSpec {
                    owner: "admin".into(),
                    policy: None,
                    parent_alias: "boss".into(),
                    parent_conversation_key: "parent".into(),
                    approvals: true,
                    parent_compose: None,
                    origin: TurnOrigin::Direct,
                })
                .unwrap(),
        );
        assert!(
            delegation.list_pending_approvals(&grant).unwrap()["approvals"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_withdrawn_request_leaves_other_notices_alone() {
        let delegation = Delegation::default();
        delegation.notify("admin", "parent", notice("apr_1"));
        delegation.notify("admin", "parent", notice("apr_2"));
        delegation.withdraw_notice("admin", "parent", "apr_1");
        let left = delegation.take_notices("admin", "parent").commit();
        assert_eq!(
            left.iter().map(|n| n.task_id.as_str()).collect::<Vec<_>>(),
            ["apr_2"]
        );
    }
}
