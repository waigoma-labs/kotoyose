//! claude driver の途中指示 (steer)。
//!
//! CLI の stdin へ `{"type":"user", "uuid", "priority":"next"}` を書くと、CLI が内部のキューに積み、
//! 次の道具の区切りでモデルに渡す (T-3c-0 の実機の確認。CLI 2.1.353)。区切りが無いまま最終回答の生成中に
//! 書くと、同じ turn には入らず新しい turn として走り、`result` が 2 回出る。そのため、書いた steer の uuid を
//! `pending` に持ち、`command_lifecycle` の `started` (または `completed`) が来るまで `result` の後も読み続ける。
//!
//! `now` / `later` / `origin` と `--replay-user-messages` は使わない。
//!
//! 取り下げは `control_request` の `cancel_async_message` で頼む (CLI 2.1.355 で確認)。まだ渡っていなければ
//! `command_lifecycle` の `cancelled` と `cancelled: true` の応答が返る。渡った後は `cancelled: false` で、
//! 渡ったことは lifecycle が先に知らせている。
//!
//! 承認・質問の返事を待つ間は、取り下げの答えを待っているときだけ stdout を先読みする (`during`。返事を待つ間の
//! 取り下げに CLI がすぐ答えることは 2026-12-23 に実機で確認)。自分の取り下げの結果はその場で使い、ほかの行は
//! 順番を変えずに後のループへ回す。
//!
//! 待ち時間は 2 種類で、どちらも承認・質問の返事を待っている間は止める (`during`)。
//! - **`started` の待ち** (`start_deadline`): 最初の `result` の後、次の turn が走り出すまでの空き時間だけ。
//!   `started` を受けたら外す。次の `result` でまだ書いた steer が残っていれば付け直す。
//! - **`queued` の待ち** (`queued_wait`): 書いてから `queued` が届くまで。届かなければ `command_lifecycle` を
//!   出さない CLI とみなし、その turn はもう steer を受けない。

use super::transport::JsonProcess;
use crate::{
    RuntimeError,
    steer::{
        NotSteerable, SteerAck, SteerFailure, SteerInput, SteerPolicy, SteerReceiver, SteerRequest,
        Steerable, TEXT_MAX_BYTES,
    },
};
use serde_json::{Value, json};
use std::{collections::HashMap, future::Future};
use tokio::time::Instant;

/// `started` を待っている steer の上限。超えた分は `Busy` でキューへ戻す。
const MAX_PENDING: usize = 16;

/// 取り下げの `control_request` の `request_id` の頭。後ろに steer の uuid が続く。
const WITHDRAW_PREFIX: &str = "withdraw-";

/// 書いた steer 1 件。
struct Pending {
    ack: SteerAck,
    /// 渡ったときに `UserSteer` として流す本文。
    text: String,
    written: Instant,
    /// `queued` (またはそれ以降) を受けた。CLI が `command_lifecycle` を出している証拠になる。
    queued: bool,
    cancel: Cancel,
    /// 先読みで「渡った」と決めた。本文はまだ流していない。
    ahead: bool,
}

/// 取り下げの要求の進み具合。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cancel {
    No,
    /// CLI へ書いて、答えを待っている。
    Awaiting,
    /// 答えが来た (取り下がらなかった)。
    Answered,
}

/// 最初の `result` を基準にした進み具合。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// 最初の turn が走っている。
    Running,
    /// 最初の `result` を受けた。書いた steer が次の turn として走り出す (`started`) のを待っている。
    AfterResult,
    /// `started` を受けた。次の turn が走っているので、その `result` まで読む。
    NextTurn,
}

/// `next_deadline` が過ぎたとき、呼び出し側がすること。
pub(super) enum Expiry {
    /// 何もしない (内部で処理した、または期限は来ていない)。
    None,
    /// `started` が来ない。**先にプロセスを閉じてから** `fail_pending(NeverStarted)` して `Done` にする。
    StartGrace,
}

/// 最初の `result` を受けた後の行き先。
#[derive(PartialEq, Eq)]
pub(super) enum AfterResult {
    Done,
    /// 書いた steer の turn を待つ。
    Wait,
}

pub(super) struct ClaudeSteer {
    inbox: Option<SteerReceiver>,
    /// 書いたが、まだ `started` が来ていない steer (uuid → 追跡)。
    pending: HashMap<String, Pending>,
    /// 最初の `result` を過ぎた (または終わった・`command_lifecycle` が無い)。新しい steer は受けない。
    closed: bool,
    policy: SteerPolicy,
    phase: Phase,
    start_deadline: Option<Instant>,
    /// 書いたのに `queued` が来なかった。この CLI は `command_lifecycle` を出さない。
    no_lifecycle: bool,
}

impl ClaudeSteer {
    pub(super) fn new(inbox: Option<SteerReceiver>) -> Self {
        if let Some(inbox) = &inbox {
            inbox.allow_withdraw();
        }
        let policy = inbox
            .as_ref()
            .map_or_else(SteerPolicy::default, SteerReceiver::policy);
        Self {
            inbox,
            pending: HashMap::new(),
            closed: false,
            policy,
            phase: Phase::Running,
            start_deadline: None,
            no_lifecycle: false,
        }
    }

    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// 起動のやり直し (再開に失敗して別のプロセスで始め直すとき) の前に呼ぶ。前のプロセスへ書いた分は
    /// 渡らないので渡せなかったことにする。
    pub(super) fn restart(&mut self) {
        // 前のプロセスは始まる前に捨てるので、書いた分は確かに渡っていない。
        self.settle_pending(SteerFailure::TurnEnded, false);
        self.closed = false;
        self.phase = Phase::Running;
        self.start_deadline = None;
        self.no_lifecycle = false;
        if let Some(inbox) = &self.inbox {
            inbox.set(Steerable::No(NotSteerable::Starting));
        }
    }

    /// 最初のユーザーメッセージを書き終えた。ここから steer を受ける。
    pub(super) fn ready(&self) {
        if let Some(inbox) = &self.inbox {
            inbox.set(Steerable::Yes);
        }
    }

    /// 以後は新しい steer を受けず、溜まっているが書いていない分は渡せなかったことにする。
    pub(super) fn close_inbox(&mut self) {
        self.close_with(NotSteerable::Ended);
    }

    fn close_with(&mut self, why: NotSteerable) {
        self.closed = true;
        if let Some(inbox) = &mut self.inbox {
            inbox.close(why);
        }
    }

    /// 先読みで「渡った」と決めて、まだ流していない本文。失敗で終わる経路が、終端の前に流す。
    pub(super) fn take_unsent(&self) -> Vec<String> {
        self.inbox
            .as_ref()
            .map(SteerReceiver::take_unsent)
            .unwrap_or_default()
    }

    /// turn の終わり・取消・失敗・時間切れ。書いたが `started` が来ていない分も、溜まっている分も、
    /// 渡せなかったことにする (送り手がキューへ戻す)。
    /// 限界: プロセスを閉じる前に決着させるので、読んでいない `started` があると、取り下げに 200 を返した文が
    /// 実際には届いていることがあり得る。
    pub(super) fn finish(&mut self) {
        self.close_inbox();
        self.fail_pending(SteerFailure::TurnEnded);
    }

    /// 書いたが `started` が来ていない分を、渡せなかったことにする。`queued` も届いていない分は、
    /// CLI が読んで走らせたかどうかが分からないので `Unconfirmed` にする (`queued` を受けた分は、CLI が
    /// まだ走らせていないと分かっているので `why` のまま)。
    pub(super) fn fail_pending(&mut self, why: SteerFailure) {
        self.settle_pending(why, true);
    }

    fn settle_pending(&mut self, why: SteerFailure, unknown_if_unqueued: bool) {
        self.start_deadline = None;
        for (_, pending) in self.pending.drain() {
            let why = if unknown_if_unqueued && !pending.queued {
                SteerFailure::Unconfirmed
            } else {
                why
            };
            pending.ack.undelivered(why);
        }
    }

    /// 次の steer か取り下げ。受け口が無ければ返らない (`select!` の枝として使う)。
    /// 受け口を閉じた後 (最初の `result` の後など) も、取り下げは返る。
    pub(super) async fn recv(&mut self) -> SteerInput {
        match self.inbox.as_mut() {
            Some(inbox) => inbox.next().await,
            None => std::future::pending().await,
        }
    }

    /// `recv` で受けたものを stdin へ書く。
    pub(super) async fn handle(
        &mut self,
        process: &mut JsonProcess,
        input: SteerInput,
    ) -> Result<(), RuntimeError> {
        match input {
            SteerInput::Request(request) => self.write(process, request).await,
            SteerInput::Withdraw => self.cancel_withdrawn(process).await,
        }
    }

    /// 取り下げを頼まれていて、まだ CLI へ書いていない分を書く。結果は CLI の答えで決まるので、ここでは
    /// 決着させない。
    async fn cancel_withdrawn(&mut self, process: &mut JsonProcess) -> Result<(), RuntimeError> {
        for (uuid, pending) in &mut self.pending {
            if pending.cancel != Cancel::No || !pending.ack.withdraw_requested() {
                continue;
            }
            process
                .send(json!({
                    "type":"control_request",
                    "request_id":format!("{WITHDRAW_PREFIX}{uuid}"),
                    "request":{"subtype":"cancel_async_message","message_uuid":uuid},
                }))
                .await?;
            pending.cancel = Cancel::Awaiting;
        }
        Ok(())
    }

    /// 取り下げの `control_response`。`cancelled: true` なら取り下がった。false は渡った後か知らない uuid で、
    /// 行き先は `command_lifecycle` が決める。error は取り下げに対応しない版で、steer は待ちのまま残し、
    /// 取り下げを待つ側には結果が分からないと知らせる。自分の要求への応答なら true。
    pub(super) fn cancel_response(&mut self, message: &Value) -> bool {
        let response = &message["response"];
        let Some(uuid) = response["request_id"]
            .as_str()
            .and_then(|id| id.strip_prefix(WITHDRAW_PREFIX))
        else {
            return false;
        };
        if response["response"]["cancelled"] == true {
            if let Some(pending) = self.pending.remove(uuid) {
                pending.ack.undelivered(SteerFailure::Withdrawn);
            }
        } else if let Some(pending) = self.pending.get_mut(uuid) {
            pending.cancel = Cancel::Answered;
            if response["subtype"] == "error" {
                pending.ack.withdraw_refused();
            }
        }
        true
    }

    fn awaiting_cancel(&self) -> bool {
        self.pending
            .values()
            .any(|pending| pending.cancel == Cancel::Awaiting)
    }

    /// `during` の間に先読みした 1 行。取り下げの結果としてここで使い切ったら true。false の行は、後のループが
    /// 読んだ順に処理する。
    fn take_during(&mut self, message: &Value) -> bool {
        match message["type"].as_str() {
            Some("control_response") => self.cancel_response(message),
            Some("command_lifecycle") => {
                let Some(uuid) = message["command_uuid"].as_str() else {
                    return false;
                };
                let Some(pending) = self.pending.get_mut(uuid) else {
                    return false;
                };
                match message["state"].as_str() {
                    Some("queued" | "cancelled") => {
                        // どちらも `UserSteer` を流さない。
                        self.lifecycle(message);
                        true
                    }
                    Some("started" | "completed") => {
                        // 渡った。待っている取り下げにはここで答え、`UserSteer` は今までの位置で流すので行は残す。
                        pending.queued = true;
                        pending.cancel = Cancel::Answered;
                        if !pending.ahead
                            && let Some(inbox) = &self.inbox
                        {
                            inbox.deliver_ahead(&pending.ack, uuid, pending.text.clone());
                            pending.ahead = true;
                        }
                        false
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// steer を stdin へ書き、`started` を待つ一覧に載せる。書く前に決まる失敗 (長すぎる・閉じた後・
    /// 直列化できない) は ack を決着させるだけで、turn は続ける。書き込みそのものの失敗だけ `Err`。
    pub(super) async fn write(
        &mut self,
        process: &mut JsonProcess,
        request: SteerRequest,
    ) -> Result<(), RuntimeError> {
        let SteerRequest { text, ack } = request;
        // 受け口に溜まっている間に取り下げられた分は、書かない。
        if !ack.claim() {
            return Ok(());
        }
        if self.no_lifecycle {
            ack.undelivered(SteerFailure::NotSteerable(NotSteerable::Unsupported));
            return Ok(());
        }
        if self.closed {
            ack.undelivered(SteerFailure::NotSteerable(NotSteerable::Ended));
            return Ok(());
        }
        if text.len() > TEXT_MAX_BYTES {
            ack.undelivered(SteerFailure::TooLarge);
            return Ok(());
        }
        if self.pending.len() >= MAX_PENDING {
            ack.undelivered(SteerFailure::Busy);
            return Ok(());
        }
        let uuid = uuid::Uuid::new_v4().to_string();
        let bytes = match JsonProcess::encode(&json!({
            "type":"user",
            "message":{"role":"user","content":text},
            "parent_tool_use_id":null,
            "session_id":"",
            "uuid":uuid,
            "priority":"next",
        })) {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::warn!(%error, "steer could not be encoded; sending it back to the queue");
                ack.undelivered(SteerFailure::Rejected);
                return Ok(());
            }
        };
        match process.send_encoded(&bytes).await {
            Ok(()) => {
                self.pending.insert(
                    uuid,
                    Pending {
                        ack,
                        text,
                        written: Instant::now(),
                        queued: false,
                        cancel: Cancel::No,
                        ahead: false,
                    },
                );
                Ok(())
            }
            Err(error) => {
                ack.undelivered(SteerFailure::TurnEnded);
                Err(error)
            }
        }
    }

    /// `command_lifecycle`。自分が書いた uuid だけを見る。
    /// `queued` = 受け取った、`started` / `completed` = モデルに渡った、`cancelled` = 取り下がった
    /// (利用者が頼んでいなければ、CLI が断った)。
    /// モデルに渡ったときは、その steer の本文を返す (呼び出し側が `UserSteer` として流す)。
    pub(super) fn lifecycle(&mut self, message: &Value) -> Option<String> {
        let uuid = message["command_uuid"].as_str()?;
        let mut delivered = None;
        match message["state"].as_str() {
            Some("queued") => {
                if let Some(pending) = self.pending.get_mut(uuid) {
                    pending.queued = true;
                    pending.ack.accepted();
                }
            }
            Some("started" | "completed") => {
                if let Some(pending) = self.pending.remove(uuid) {
                    pending.ack.delivered();
                    // 先読みした分は、ほかの側がもう流していれば流さない。
                    let unsent = !pending.ahead
                        || self
                            .inbox
                            .as_ref()
                            .is_some_and(|inbox| inbox.claim_unsent(uuid));
                    delivered = unsent.then_some(pending.text);
                    // 次の turn が走り出した。残りの steer の有無に関係なく、空き時間の期限は外す
                    // (その turn が長くても切らない)。
                    if self.phase == Phase::AfterResult {
                        self.phase = Phase::NextTurn;
                        self.start_deadline = None;
                    }
                }
            }
            Some("cancelled") => {
                if let Some(pending) = self.pending.remove(uuid) {
                    let why = if pending.ack.withdraw_requested() {
                        SteerFailure::Withdrawn
                    } else {
                        SteerFailure::Rejected
                    };
                    pending.ack.undelivered(why);
                }
            }
            _ => {}
        }
        delivered
    }

    /// 最初の `result` の後で、書いた steer がすべて取り下がり (`cancelled`)、走っている turn も無い。
    /// これ以上待つものが無いので、その場で `Done` にしてよい。
    pub(super) fn nothing_left_to_wait_for(&self) -> bool {
        self.phase == Phase::AfterResult && self.pending.is_empty()
    }

    /// `result` を受けた。書いた steer が残っていなければ `Done`。残っていれば、次の turn の `started` を
    /// 期限つきで待つ (`Wait`)。以後は新しい steer を受けない。
    pub(super) fn on_result(&mut self) -> AfterResult {
        self.close_inbox();
        if self.pending.is_empty() {
            return AfterResult::Done;
        }
        self.phase = Phase::AfterResult;
        self.start_deadline = Some(Instant::now() + self.policy.start_grace);
        AfterResult::Wait
    }

    /// 次に調べる期限。`started` の待ちと、`queued` の待ちのうち早いほう。
    pub(super) fn next_deadline(&self) -> Option<Instant> {
        let queued = (!self.no_lifecycle)
            .then(|| {
                self.pending
                    .values()
                    .filter(|pending| !pending.queued)
                    .map(|pending| pending.written + self.policy.queued_wait)
                    .min()
            })
            .flatten();
        [self.start_deadline, queued].into_iter().flatten().min()
    }

    /// 期限が来たか調べる。`queued` が来ない steer は渡せなかったことにして、この turn は以後 steer を受けない。
    /// `started` が来ないときは `StartGrace` を返す。
    pub(super) fn expire(&mut self) -> Expiry {
        let now = Instant::now();
        if self.start_deadline.is_some_and(|deadline| deadline <= now) {
            return Expiry::StartGrace;
        }
        let wait = self.policy.queued_wait;
        let missing: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, pending)| !pending.queued && pending.written + wait <= now)
            .map(|(uuid, _)| uuid.clone())
            .collect();
        if missing.is_empty() {
            return Expiry::None;
        }
        tracing::warn!(
            "the Claude CLI sent no command_lifecycle for a steer; steering is off for this turn"
        );
        self.no_lifecycle = true;
        for uuid in missing {
            if let Some(pending) = self.pending.remove(&uuid) {
                // 書いたのに `queued` が来ない。CLI が読んで走らせたかもしれないので、渡ったかは分からない。
                pending.ack.undelivered(SteerFailure::Unconfirmed);
            }
        }
        self.close_with(NotSteerable::Unsupported);
        Expiry::None
    }

    /// 承認・質問の返事を待つ間も steer と取り下げを書く (書いても承認の応答と干渉しないことは実機で確認済み。
    /// モデルに見えるのは承認と道具の完了の後)。`work` が終わるまで、届いた分を書き続け、取り下げの答えを
    /// 待っていれば先読みする。
    /// 待っていた時間の分、期限を後ろへずらす (返事待ちの間は、ふつう `queued` も読まないため)。
    pub(super) async fn during<T>(
        &mut self,
        process: &mut JsonProcess,
        work: impl Future<Output = T>,
    ) -> Result<T, RuntimeError> {
        let began = Instant::now();
        let result = self.during_inner(process, work).await;
        let waited = began.elapsed();
        if let Some(deadline) = &mut self.start_deadline {
            *deadline += waited;
        }
        let now = Instant::now();
        for pending in self.pending.values_mut().filter(|p| !p.queued) {
            // 待つ前に書いた分は待った時間だけ延ばす。待つ間に書いた分は、読めるようになる今から数える。
            pending.written = if pending.written <= began {
                pending.written + waited
            } else {
                now
            };
        }
        result
    }

    async fn during_inner<T>(
        &mut self,
        process: &mut JsonProcess,
        work: impl Future<Output = T>,
    ) -> Result<T, RuntimeError> {
        tokio::pin!(work);
        // 出力が閉じた・読めない・溜めすぎで false。以後はこの待ちの間は読まない。
        let mut readable = true;
        loop {
            enum Next {
                Input(SteerInput),
                Line(Option<(Value, Vec<u8>)>),
            }
            let read = readable && self.awaiting_cancel();
            let next = tokio::select! {
                biased;
                output = &mut work => return Ok(output),
                input = self.recv() => Next::Input(input),
                line = process.read_ahead(), if read => Next::Line(line),
            };
            match next {
                Next::Input(input) => self.handle(process, input).await?,
                Next::Line(None) => readable = false,
                Next::Line(Some((message, line))) => {
                    if !self.take_during(&message) {
                        process.keep(line);
                    }
                }
            }
        }
    }
}

impl Drop for ClaudeSteer {
    fn drop(&mut self) {
        self.fail_pending(SteerFailure::TurnEnded);
    }
}

/// `result` の `usage` を足し込む。トークン数は turn ごとの値なので足し、`total_cost_usd` は累積なので
/// 最新の `result` のものを使う (T-3c-0 の c06・c07: `total_cost_usd`・`duration_api_ms` は増える一方で、
/// `cache_creation`・`cache_read` は減ることがある)。`result` が 1 回だけなら、そのままの値になる。
///
/// **集計側 (server) は最後の `Usage` を採る。** ここで合算した値を出すので、足し合わせる側を別に作ると
/// 二重に数えることになる。
pub(super) fn add_usage(
    total: Option<kotoyose_domain::TurnEvent>,
    next: kotoyose_domain::TurnEvent,
) -> kotoyose_domain::TurnEvent {
    use kotoyose_domain::TurnEvent::Usage;
    match (total, next) {
        (
            Some(Usage {
                prompt_tokens: p0,
                completion_tokens: c0,
                cache_read_tokens: r0,
                cache_read_unknown: u0,
                cache_write_tokens: w0,
                cost_usd: cost0,
                ..
            }),
            Usage {
                prompt_tokens,
                completion_tokens,
                cache_read_tokens,
                input_includes_cache,
                cache_read_unknown,
                cache_write_tokens,
                cost_usd,
                context_tokens,
                context_window,
                generation_ms,
                generation_tokens,
                rate_source,
            },
        ) => Usage {
            prompt_tokens: p0.saturating_add(prompt_tokens),
            completion_tokens: c0.saturating_add(completion_tokens),
            cache_read_tokens: r0.saturating_add(cache_read_tokens),
            input_includes_cache,
            // どちらかの turn で不明なら、合計も不明。
            cache_read_unknown: u0 || cache_read_unknown,
            cache_write_tokens: w0.saturating_add(cache_write_tokens),
            cost_usd: cost_usd.or(cost0),
            context_tokens,
            context_window,
            // 時間と分子は driver が turn の始めから累計しているので、足さずに最新を使う。
            generation_ms,
            generation_tokens,
            rate_source,
        },
        (_, next) => next,
    }
}
