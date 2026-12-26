//! 承認プリセット、ツール分類、driver 別の effort 段階。
use crate::{Alias, ApprovalMode, ClientPolicy, Driver, Surface};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// 承認ルールとセッション許可の単位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolClass {
    Read,
    Edit,
    Execute,
    Other,
}

/// ツール呼び出しの承認判断。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    Allow,
    Ask,
    Deny,
}

/// ツール分類ごとの承認ルール。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolRules {
    pub read: Rule,
    pub edit: Rule,
    pub execute: Rule,
    pub other: Rule,
}

impl ToolRules {
    fn rule_mut(&mut self, class: ToolClass) -> &mut Rule {
        match class {
            ToolClass::Read => &mut self.read,
            ToolClass::Edit => &mut self.edit,
            ToolClass::Execute => &mut self.execute,
            ToolClass::Other => &mut self.other,
        }
    }
}

/// 実行権限の上限と、上限内での承認判断。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalPolicy {
    pub ceiling: Surface,
    pub rules: ToolRules,
    /// provider 自身の自動レビュー (Claude の auto mode など) に危険な操作の判断を任せる。
    /// provider が確認を上げてきた要求は、`rules` に従って利用者へ尋ねる。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub provider_auto: bool,
}

/// 設定に保存する固定プリセットの識別子。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PresetId {
    ReadOnly,
    EditAuto,
    EditAutoAsk,
    AskAll,
    Auto,
    Full,
}

impl PresetId {
    /// 設定・API と同じ kebab-case の名前。serde の名前と一致する (テストで固定)。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::EditAuto => "edit-auto",
            Self::EditAutoAsk => "edit-auto-ask",
            Self::AskAll => "ask-all",
            Self::Auto => "auto",
            Self::Full => "full",
        }
    }
}

/// 一覧に表示するプリセットと対応するポリシー。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Preset {
    pub id: PresetId,
    pub label: &'static str,
    pub policy: ApprovalPolicy,
}

const fn preset_row(
    id: PresetId,
    label: &'static str,
    ceiling: Surface,
    [read, edit, execute, other]: [Rule; 4],
    provider_auto: bool,
) -> Preset {
    Preset {
        id,
        label,
        policy: ApprovalPolicy {
            ceiling,
            rules: ToolRules {
                read,
                edit,
                execute,
                other,
            },
            provider_auto,
        },
    }
}

/// 表示順 (厳しい順) のプリセット一覧。順序に意味を持つ処理はなく、`ApprovalPolicy::preset` だけが添字を使う。各行のルールは read、edit、execute、other の順。
pub const PRESETS: [Preset; 6] = {
    use PresetId::*;
    use Rule::*;
    [
        preset_row(
            ReadOnly,
            "Read only",
            Surface::Read,
            [Allow, Deny, Deny, Deny],
            false,
        ),
        preset_row(
            AskAll,
            "Ask for everything but reads",
            Surface::Write,
            [Allow, Ask, Ask, Ask],
            false,
        ),
        preset_row(
            EditAuto,
            "Auto edit, no commands",
            Surface::Write,
            [Allow, Allow, Deny, Deny],
            false,
        ),
        preset_row(
            EditAutoAsk,
            "Auto edit, ask for the rest",
            Surface::Write,
            [Allow, Allow, Ask, Ask],
            false,
        ),
        preset_row(
            Auto,
            "Auto (provider reviews risky actions)",
            Surface::Full,
            [Allow, Ask, Ask, Ask],
            true,
        ),
        preset_row(Full, "Allow everything", Surface::Full, [Allow; 4], false),
    ]
};

/// コンポーネントからポリシーを選ぶ際の既定値。
pub const DEFAULT_PRESET: PresetId = PresetId::EditAutoAsk;

/// プリセットで使用するツール種別の分類表。
pub const TOOL_KIND_CLASSES: &[(&str, ToolClass)] = {
    use ToolClass::*;
    &[
        ("read", Read),
        ("search", Read),
        ("think", Read),
        ("edit", Edit),
        ("write", Edit),
        ("delete", Edit),
        ("move", Edit),
        ("execute", Execute),
    ]
};

impl ToolClass {
    /// 表示順のツール分類一覧。
    pub const ALL: [Self; 4] = [Self::Read, Self::Edit, Self::Execute, Self::Other];

    /// 保存・表示で使う分類名。serde の表記と同じ。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Edit => "edit",
            Self::Execute => "execute",
            Self::Other => "other",
        }
    }

    /// 保存された分類名を読み戻す。未知の名前は None にし、許可として扱わない。
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|class| class.name() == name)
    }

    /// 種別を完全一致で分類する。分類表にない種別は Other として扱う。
    pub fn of_kind(kind: &str) -> Self {
        TOOL_KIND_CLASSES
            .iter()
            .find(|(known, _)| *known == kind)
            .map_or(Self::Other, |(_, class)| *class)
    }
}

impl ApprovalPolicy {
    /// 固定プリセットを展開する。
    pub fn preset(id: PresetId) -> Self {
        let index = match id {
            PresetId::ReadOnly => 0,
            PresetId::AskAll => 1,
            PresetId::EditAuto => 2,
            PresetId::EditAutoAsk => 3,
            PresetId::Auto => 4,
            PresetId::Full => 5,
        };
        PRESETS[index].policy
    }

    /// 旧設定を上限と分類単位の方針に変換する。旧実行経路では既存の種別単位の判定を使う。
    pub fn from_legacy(surface: Surface, approval: ApprovalMode) -> Self {
        match (surface, approval) {
            (Surface::Read, ApprovalMode::Auto) => Self::preset(PresetId::ReadOnly),
            (Surface::Write, ApprovalMode::Auto) => Self::preset(PresetId::EditAuto),
            (Surface::Full, ApprovalMode::Auto) => Self::preset(PresetId::Full),
            (ceiling, ApprovalMode::Client) => Self {
                ceiling,
                rules: ToolRules {
                    read: Rule::Ask,
                    edit: Rule::Ask,
                    execute: Rule::Ask,
                    other: Rule::Ask,
                },
                provider_auto: false,
            },
        }
    }

    /// 上限 `limit` より寛容でないかを返す。ceiling が上限以下で、
    /// どの分類のルールも上限と同じかより厳しい (Allow < Ask < Deny) ときだけ真。
    pub fn within(self, limit: Self) -> bool {
        self.ceiling <= limit.ceiling
            && (!self.provider_auto
                || limit.provider_auto
                // 上限がすべて Allow なら、provider の自動レビューは上限を広げない。
                || ToolClass::ALL
                    .into_iter()
                    .all(|class| limit.rule(class) == Rule::Allow))
            && ToolClass::ALL
                .into_iter()
                .all(|class| self.rule(class) >= limit.rule(class))
    }

    /// 指定された分類のルールを返す。
    pub fn rule(self, class: ToolClass) -> Rule {
        match class {
            ToolClass::Read => self.rules.read,
            ToolClass::Edit => self.rules.edit,
            ToolClass::Execute => self.rules.execute,
            ToolClass::Other => self.rules.other,
        }
    }

    /// 個別承認を要する分類があるかを返す。
    pub fn has_ask(self) -> bool {
        [
            self.rules.read,
            self.rules.edit,
            self.rules.execute,
            self.rules.other,
        ]
        .contains(&Rule::Ask)
    }

    /// セッションで許可した分類の Ask を Allow に変更する。上限と Deny は維持する。
    pub fn with_grants(mut self, grants: &BTreeSet<ToolClass>) -> Self {
        for &class in grants {
            let rule = self.rules.rule_mut(class);
            if *rule == Rule::Ask {
                *rule = Rule::Allow;
            }
        }
        self
    }
}

/// driver が provider 自身の自動承認モード (`auto` preset) に対応するか。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoMode {
    /// driver が provider の自動モードへ切り替えられる。
    Native,
    /// 対応しない。`auto` preset の turn は受け付けない。
    Unsupported,
}

impl AutoMode {
    /// driver ごとの対応。ACP は探索で `auto` モードを見つけたときだけ対応する。
    pub fn of(driver: Driver, acp_advertises_auto: bool) -> Self {
        match driver {
            Driver::Claude | Driver::Codex => Self::Native,
            Driver::Acp if acp_advertises_auto => Self::Native,
            Driver::Acp | Driver::Openai => Self::Unsupported,
        }
    }
}

/// 明示されたプリセットを優先し、省略時は旧設定の方針を返す。
pub fn alias_policy(alias: &Alias) -> ApprovalPolicy {
    match alias.approval_preset {
        Some(id) => ApprovalPolicy::preset(id),
        None => ApprovalPolicy::from_legacy(alias.surface, alias.approval),
    }
}

/// turn の承認方式。旧 alias は種別単位の判定を保ち、分類単位の方針へは変換しない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnApproval {
    /// preset を持たない旧 alias。許可する種別は上限と承認モードだけで決まる。
    Legacy {
        surface: Surface,
        approval: ApprovalMode,
    },
    /// preset による分類単位の方針。
    Policy(ApprovalPolicy),
}

impl TurnApproval {
    /// 実行権限の上限。旧 alias は surface、preset は preset の上限。
    pub fn ceiling(self) -> Surface {
        match self {
            Self::Legacy { surface, .. } => surface,
            Self::Policy(policy) => policy.ceiling,
        }
    }

    /// provider の自動レビューへ判断を任せる方針か。
    pub fn provider_auto(self) -> bool {
        matches!(self, Self::Policy(policy) if policy.provider_auto)
    }

    /// `execute` の道具 (コマンドの実行) を、承認を経ても動かせない方針ではないか。
    /// preset は `execute` が `Deny` でないこと。旧 alias は、上限が `Full` か、個別承認 (`Client`) で尋ねる場合だけ。
    /// driver の承認とは別に、サーバーが「そもそも動かしてはいけない turn」を断るための判定。
    pub fn may_execute(self) -> bool {
        match self {
            Self::Legacy { surface, approval } => {
                surface == Surface::Full || approval == ApprovalMode::Client
            }
            Self::Policy(policy) => policy.rule(ToolClass::Execute) != Rule::Deny,
        }
    }

    /// `other` の道具 (外部のサービスなど) を、承認を経ても動かせない方針ではないか。
    pub fn may_use_other(self) -> bool {
        match self {
            Self::Legacy { surface, approval } => {
                surface == Surface::Full || approval == ApprovalMode::Client
            }
            Self::Policy(policy) => policy.rule(ToolClass::Other) != Rule::Deny,
        }
    }

    /// `execute` の道具が、承認の確認 (callback で尋ねる経路) に進みうる方針か。`provider_auto` も含む
    /// (provider の自動モードでも callback が来ることがある)。確認なしの許可 (`Allow`・旧 alias の `Auto`) は含めない。
    /// 確認の画面に何を許すのか示せない呼び出し (コマンドが見えない `start_command`) を断るかの判定に使う。
    pub fn execute_may_ask(self) -> bool {
        match self {
            Self::Legacy { approval, .. } => approval == ApprovalMode::Client,
            Self::Policy(policy) => policy.rule(ToolClass::Execute) == Rule::Ask,
        }
    }

    /// `execute` の道具が、利用者への確認 (承認の callback) を経て動く方針か。
    /// `execute_may_ask` のうち、callback が来ないことがある provider 自身の自動モード (`provider_auto`) を除く。
    /// サーバーが `start_command` に承認の札 (`TurnApprovals`) を求めるかの判定に使う。
    pub fn execute_asks(self) -> bool {
        self.execute_may_ask() && !self.provider_auto()
    }

    /// 個別承認を要しうるかを返す。
    pub fn has_ask(self) -> bool {
        match self {
            Self::Legacy { approval, .. } => approval == ApprovalMode::Client,
            Self::Policy(policy) => policy.has_ask(),
        }
    }
}

/// Claude Code へ渡す (`--tools` の一覧, `--disallowedTools` の一覧) を決める。
/// `hide_bash` はデータポリシーで制限された turn (同意あり・なし) で立てる。この turn は読み取りの
/// コマンドも含めて実行を許さないため、Bash を出すとモデルが拒否され続けて Write / Edit へ移らない。
/// 一覧からは Bash を外し、どちらの場合も Bash を使えない道具として渡す。一覧が Bash だけだと外した
/// 結果が空になり、空の一覧は Claude Code の既定の道具 (Bash を含む) を意味するため、外すだけでは戻ってしまう。
/// 許可方針そのものは変えない。
/// 通常の読み取り専用 alias は読み取りのコマンド (`ls`、`git diff` など) を使えるので、対象にしない。
/// `has_delegation` は Kotoyose の委譲道具 (`start_agent` など) を持つ turn で立てる。この turn では
/// Claude Code 自身の `Agent` (サブエージェント) を隠し、委譲は Kotoyose の道具へ寄せる。
/// 隠す道具は一覧から外し、使えない道具としても渡す (理由は Bash と同じ)。
pub fn claude_tool_selection(
    tools: Option<Vec<String>>,
    hide_bash: bool,
    has_delegation: bool,
) -> (Option<Vec<String>>, Vec<String>) {
    let mut hidden = Vec::new();
    if hide_bash {
        hidden.push("Bash");
    }
    if has_delegation {
        hidden.push("Agent");
    }
    if hidden.is_empty() {
        return (tools, Vec::new());
    }
    let tools = tools.map(|list| {
        list.into_iter()
            .filter(|tool| !hidden.contains(&tool.as_str()))
            .collect()
    });
    (tools, hidden.into_iter().map(str::to_owned).collect())
}

/// alias が実行時に使う承認方式。preset がなければ旧経路のままにする。
pub fn alias_approval(alias: &Alias) -> TurnApproval {
    match alias.approval_preset {
        Some(id) => TurnApproval::Policy(ApprovalPolicy::preset(id)),
        None => TurnApproval::Legacy {
            surface: alias.surface,
            approval: alias.approval,
        },
    }
}

/// データポリシーで制限された Host turn の承認方式。常に読み取りだけを許し、個別承認は出さない。
/// preset を持つ alias は ReadOnly の preset、旧 alias は従来どおり read / auto の種別判定にする。
pub fn restricted_approval(alias: &Alias) -> TurnApproval {
    match alias.approval_preset {
        Some(_) => TurnApproval::Policy(ApprovalPolicy::preset(PresetId::ReadOnly)),
        None => TurnApproval::Legacy {
            surface: Surface::Read,
            approval: ApprovalMode::Auto,
        },
    }
}

/// 学習に使われうる接続へ作業フォルダを渡すことに同意した Host turn の承認方式。
/// alias の方針を上限 Write までに抑え、コマンド実行とその他の道具は個別承認でも許さない (Deny)。
/// 隔離実行は購読の認証ディレクトリを書込可能で束ねネットワークも共有するため、
/// コマンドを許すと認証情報を持ち出せる。ファイルの読み取りと編集だけを残す。
pub fn consented_approval(alias: &Alias) -> TurnApproval {
    let mut policy = match alias_approval(alias) {
        TurnApproval::Policy(policy) => policy,
        TurnApproval::Legacy { surface, approval } => {
            ApprovalPolicy::from_legacy(surface, approval)
        }
    };
    policy.ceiling = policy.ceiling.min(Surface::Write);
    // provider の自動レビューに任せない。確認とコマンドの拒否は Kotoyose の規則だけで決める。
    policy.provider_auto = false;
    policy.rules.execute = Rule::Deny;
    policy.rules.other = Rule::Deny;
    TurnApproval::Policy(policy)
}

/// alias が実行時に持つ権限上限。認可と検証は実行経路と同じ上限を使う。
pub fn alias_ceiling(alias: &Alias) -> Surface {
    alias_approval(alias).ceiling()
}

/// プリセットの ceiling がクライアントの権限上限内かを返す。
pub fn preset_allowed(client: &ClientPolicy, id: PresetId) -> bool {
    crate::policy::ceiling_allowed(client, ApprovalPolicy::preset(id).ceiling)
}

/// driver ごとの effort 段階。ACP には共通の段階がない。
pub const EFFORT_STEPS: [(Driver, &[&str]); 4] = [
    (Driver::Claude, &["low", "medium", "high", "xhigh", "max"]),
    (
        Driver::Codex,
        &["none", "minimal", "low", "medium", "high", "xhigh"],
    ),
    (
        Driver::Openai,
        &["none", "minimal", "low", "medium", "high"],
    ),
    (Driver::Acp, &[]),
];

/// driver の effort 段階を表示順で返す。
pub fn effort_steps(driver: Driver) -> &'static [&'static str] {
    let index = match driver {
        Driver::Claude => 0,
        Driver::Codex => 1,
        Driver::Openai => 2,
        Driver::Acp => 3,
    };
    EFFORT_STEPS[index].1
}
