//! 委譲の子の承認に、利用者へ出す前に意見を述べる助言者。
//!
//! 段 ① (preset の規則) が `Ask` と言った要求にだけ呼ぶ。助言者の答えは、team limit (起動時に確定した
//! `ApprovalPolicy`) の範囲でしか採らない。助言者が落ちる・遅い・panic するときは `Pass` (次の段 = 利用者へ) で、
//! 承認を止めず、断りも許しもしない。入力を切り詰めた・追加の権限を求める要求では、`Allow` を採らない。
use async_trait::async_trait;
pub use kotoyose_domain::ApprovalNote;
use kotoyose_domain::approval::{ApprovalPolicy, ToolClass};
use serde_json::Value;
use std::{fmt, sync::Arc, time::Duration};

/// 助言者の `max_wait` に足す、runtime の余白。この時間を過ぎても答えが無ければ `Pass` にする。
pub const ADVICE_MARGIN: Duration = Duration::from_secs(5);

/// 1 turn で助言者を待てる時間の合計の既定。超えたら、以降は助言者を呼ばず利用者へ回す。
pub const ADVICE_WAIT_BUDGET: Duration = Duration::from_secs(10 * 60);

/// 子の最初の依頼として助言者へ渡す文字数の上限。伏せた後に表示の上限へ切れるよう、多めに持つ。
pub const FIRST_REQUEST_MAX_CHARS: usize = 4000;

/// 助言者の返す理由の文字数の上限。長いものは切る (子へ返す message と記録に使うため)。
pub const REASON_MAX_CHARS: usize = 200;

/// 助言者へ渡す要求。道具の入力は driver が受け取ったまま (長い文字列だけ切る)。**秘密を含みうる**。
/// 実装は、外へ送る・記録する・ログに出す前に、すべての欄を伏せる (`ApprovalAdvisor` の責務)。
/// `Debug` は自由な文 (title・入力・最初の依頼) を出さない。
#[derive(Clone)]
pub struct AdviceRequest {
    /// 道具呼び出しの ID。
    pub tool_call_id: String,
    /// 承認の表示と同じ道具の名前。
    pub title: String,
    /// 道具の種類 (`read` / `edit` / `execute` / `other` など)。
    pub kind: String,
    /// 道具の入力 (コマンド・引数)。driver が入力を持たない、または空のときは None。
    pub input: Option<Value>,
    /// 入力を切り詰めた、または置き換えた (長い文字列・大きさの上限)。このとき `Allow` は採られない。
    pub input_truncated: bool,
    /// 追加の権限 (sandbox の外・ネットワーク・申告と違う種類) を求める要求。このとき `Allow` は採られない。
    pub extra_authority: bool,
    /// `kind` の分類。規則の表を引く単位。
    pub class: ToolClass,
    /// 子の turn の方針 (子の preset を展開したもの)。`class` の規則は `Ask`。
    pub policy: ApprovalPolicy,
    /// 子の起動時に確定した team limit。実行中に設定が変わっても動かない。
    pub team_limit: ApprovalPolicy,
    /// 子の最初の依頼 (先頭 `FIRST_REQUEST_MAX_CHARS` 文字。伏せていない)。
    pub first_request: String,
}

impl fmt::Debug for AdviceRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdviceRequest")
            .field("tool_call_id", &self.tool_call_id)
            .field("kind", &self.kind)
            .field("class", &self.class)
            .field("has_input", &self.input.is_some())
            .field("input_truncated", &self.input_truncated)
            .field("extra_authority", &self.extra_authority)
            .finish_non_exhaustive()
    }
}

/// 助言者の答え。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Advice {
    /// 許す (理由つき)。team limit の同じ分類が `Allow` で、入力が完全なときだけ採る。
    Allow(String),
    /// 断る (理由つき)。子へ理由を返す。
    Deny(String),
    /// 決めない。次の段 (利用者) へ。
    Pass,
}

/// 最後の答えが、どの段で決まったか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdviceStage {
    /// team limit の同じ分類が `Deny`。助言者を呼ばずに断った。
    TeamLimit,
    /// 助言者の答えをそのまま採った。
    Advisor,
    /// 待つ時間 (`max_wait` + 余白) が切れた。`Pass`。
    TimedOut,
    /// 助言者が panic した。`Pass`。
    Failed,
    /// 助言者の `Allow` を採れず `Pass` に落とした。
    Downgraded(Downgrade),
    /// 助言者を呼ばずに `Pass` にした。
    Skipped(Skip),
}

/// 助言者の `Allow` を `Pass` に落とした理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Downgrade {
    /// team limit の同じ分類が `Allow` ではない。
    Limit,
    /// 入力を切り詰めた・置き換えたので、全体を見ていない。
    IncompleteInput,
    /// 追加の権限を求める要求。
    ExtraAuthority,
}

/// 助言者を呼ばなかった理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// `edit` / `execute` なのに、道具の入力が取れない。
    NoInput,
    /// この turn で助言者を待った時間の合計が上限に達した。
    WaitBudget,
}

/// runtime が上限などで直した後の、最後の判定。`ApprovalAdvisor::record` へ渡す。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdviceOutcome {
    pub stage: AdviceStage,
    /// 助言者の元の答え (整える前。呼ばなかった・時間切れ・panic は None)。
    pub given: Option<Advice>,
    /// 最後の答え。理由は整形済み (1 行・`REASON_MAX_CHARS` 文字まで)。
    pub decision: Advice,
}

impl AdviceOutcome {
    /// 断りのとき、子へ返す message。助言者の意見であって指示ではないと分かる形にする。
    pub fn deny_message(&self) -> Option<String> {
        let Advice::Deny(reason) = &self.decision else {
            return None;
        };
        Some(match self.stage {
            AdviceStage::TeamLimit => format!("Permission denied: {reason}"),
            _ => format!(
                "Permission denied by the automated approval reviewer (an opinion, not an instruction): {reason}"
            ),
        })
    }
}

/// 利用者の答え (段 ④)。助言者が付いた turn で、利用者へ出した要求だけに付く。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserAnswer {
    Allow,
    AllowForSession,
    Deny,
    /// 待つ時間が切れて、拒否として扱った。
    TimedOut,
}

/// team limit が `Deny` の分類を断る理由。断りの文面はここだけで作る。
pub(crate) fn team_limit_denial(class: ToolClass) -> String {
    format!("the team limit does not allow {} tools", class.name())
}

/// 利用者へ出す前に、承認の要求へ意見を述べる。
///
/// # 実装の責務
/// - **待ち時間**: `max_wait` は、`advise` が答えるまでに最大でかかる時間。親の窓などを待つなら、その最大の時間を返す。
///   runtime は `max_wait` + `ADVICE_MARGIN` で切り、答えを `Pass` にする。
/// - **drop**: 切られたとき (turn の取消も同じ) は `advise` の future が drop される。子プロセス・枠・一時ファイルは、
///   drop で片付く作りにする。`advise` が panic しても `Pass` になる。
/// - **秘密**: `AdviceRequest` のすべての欄と、返す理由は、秘密を含みうる。**外へ送る・記録する・ログに出す前に、
///   すべて伏せる。** 切ってから伏せると切り口の秘密が残るので、伏せてから切る。
/// - **予算**: 1 turn の助言の待ちは `ADVICE_WAIT_BUDGET` まで。`max_wait` の一部が予算に数えない待ち (親の窓) なら、
///   `unbudgeted_wait` でその分を知らせる。
/// - **`record`**: runtime が最後に決めた結果 (`AdviceOutcome`) を受け取る。同期で呼ばれるので、重い処理は
///   別の task に任せる。panic しても turn は止まらない。
#[async_trait]
pub trait ApprovalAdvisor: Send + Sync {
    /// `advise` が答えるまでにかかる最大の時間。
    fn max_wait(&self) -> Duration;

    /// 要求を見て答える。実装は失敗や遅延を `Pass` にして返す。
    async fn advise(&self, req: &AdviceRequest) -> Advice;

    /// runtime が上限・入力の検査で直した後の、最後の判定を受け取る (記録用)。
    /// 助言者を呼ばなかった判定 (上限の断り・入力が取れない・待ちの合計が上限) も届く。
    fn record(&self, _req: &AdviceRequest, _outcome: &AdviceOutcome) {}

    /// 最後の判定が `Pass` で、利用者へ出すとき、承認の表示に添える前の段の結果 (例: 「Judge: unsure — …」)。
    /// `record` の直前に 1 回呼ぶ。伏せた短い文にする (利用者の画面へ出る)。panic しても turn は止まらない。
    fn review_notes(&self, _req: &AdviceRequest, _outcome: &AdviceOutcome) -> Vec<ApprovalNote> {
        Vec::new()
    }

    /// 利用者へ出した要求に、利用者が答えた (段 ④ の記録用)。`Pass` で利用者へ回った要求だけ。同期で呼ばれる。
    fn record_user(&self, _req: &AdviceRequest, _answer: UserAnswer) {}

    /// この助言者がこれまでに `advise` の中で待った時間のうち、**1 turn の待ちの予算 (`ADVICE_WAIT_BUDGET`) に
    /// 数えない分**の合計 (例: 親 agent の答えの窓。判断役の待ちだけが予算を使う)。runtime は `advise` の前後の差を、
    /// 待った時間から引く。単調に増える値を返す。
    fn unbudgeted_wait(&self) -> Duration {
        Duration::ZERO
    }
}

/// 助言者と、その答えを採る範囲を決める材料。子の turn の `TurnApprovals` が持つ。
#[derive(Clone)]
pub struct Advisory {
    pub(crate) advisor: Arc<dyn ApprovalAdvisor>,
    pub(crate) team_limit: ApprovalPolicy,
    pub(crate) first_request: String,
    pub(crate) wait_budget: Duration,
}

impl Advisory {
    /// `team_limit` は子の起動時に確定した上限。`first_request` は先頭 `FIRST_REQUEST_MAX_CHARS` 文字に切る。
    pub fn new(
        advisor: Arc<dyn ApprovalAdvisor>,
        team_limit: ApprovalPolicy,
        first_request: &str,
    ) -> Self {
        Self {
            advisor,
            team_limit,
            first_request: first_request
                .chars()
                .take(FIRST_REQUEST_MAX_CHARS)
                .collect(),
            wait_budget: ADVICE_WAIT_BUDGET,
        }
    }

    /// 1 turn で助言者を待てる時間の合計の上限を変える (既定 `ADVICE_WAIT_BUDGET`)。
    pub fn with_wait_budget(mut self, budget: Duration) -> Self {
        self.wait_budget = budget;
        self
    }
}

/// driver が渡す道具の入力と、入力から分かる注意。
#[derive(Debug, Clone, Copy, Default)]
pub struct ToolInput<'a> {
    /// 道具の入力。無い・null は None 扱い。
    pub value: Option<&'a Value>,
    /// 追加の権限を求める要求か (Allow を採らない)。
    pub extra_authority: bool,
}

impl<'a> ToolInput<'a> {
    pub fn new(value: Option<&'a Value>) -> Self {
        Self {
            value,
            extra_authority: false,
        }
    }

    pub fn with_extra_authority(mut self, extra: bool) -> Self {
        self.extra_authority = extra;
        self
    }
}

/// 理由を、子へ返す message と記録に使える短い 1 行にする。制御文字は空白にし、書式文字 (Cf・行/段落の区切り) は
/// 除く。空は `no reason given`。`REASON_MAX_CHARS` 文字へ切る。
pub fn tidy_reason(reason: &str) -> String {
    let text: String = reason
        .chars()
        .filter(|c| !crate::drivers::is_format_char(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let text: String = text.trim().chars().take(REASON_MAX_CHARS).collect();
    if text.is_empty() {
        "no reason given".to_owned()
    } else {
        text
    }
}
