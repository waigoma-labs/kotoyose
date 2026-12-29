use crate::{
    DomainError,
    approval::PresetId,
    components::{
        BackgroundSettings, Compose, DEFAULT_AUTO_WAKE, MAX_AUTO_WAKE, ModelOverride, Place,
        TeamFrame, Toolset,
    },
};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, collections::BTreeMap};

/// 拡張設定を YAML 値のまま保持する。秘密値を含み得るためログへ出力しない。
pub type Settings = BTreeMap<String, serde_yaml_ng::Value>;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
/// v2 設定全体。構造体を直接組み立てた場合も、利用前に validate を呼ぶ。
pub struct ConfigV2 {
    pub version: u32,
    #[serde(default)]
    pub connections: BTreeMap<String, Connection>,
    #[serde(default)]
    pub aliases: BTreeMap<String, Alias>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    /// モデル参照 (`<provider>/<model>`) をキーにした上書き。
    pub models: BTreeMap<String, ModelOverride>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub toolsets: BTreeMap<String, Toolset>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub places: BTreeMap<String, Place>,
    #[serde(default)]
    pub pools: BTreeMap<String, Pool>,
    #[serde(default)]
    pub clients: BTreeMap<String, ClientPolicy>,
    #[serde(default)]
    pub mcps: BTreeMap<String, McpServer>,
    #[serde(default)]
    pub prompts: BTreeMap<String, PromptFile>,
    #[serde(default)]
    pub skills: BTreeMap<String, SkillDef>,
    #[serde(default)]
    pub settings: Settings,
    /// 接続先の agent が報告した model と effort。保存せず、サーバが取得結果から差し込む。
    #[serde(skip)]
    pub discovered: crate::models::DiscoveredModels,
    /// subscription CLI の一覧の取得結果。保存せず、サーバが取得結果から差し込む。
    #[serde(skip)]
    pub cli_models: crate::cli_models::CliListings,
    /// 実行で 404 / 410 を受けたモデル (`provider/model` が鍵)。保存せず、サーバが実行結果から差し込む。
    #[serde(skip)]
    pub unavailable_models: BTreeMap<String, crate::models::UnavailableModel>,
}

impl Default for ConfigV2 {
    fn default() -> Self {
        Self {
            version: 2,
            connections: BTreeMap::new(),
            aliases: BTreeMap::new(),
            models: BTreeMap::new(),
            toolsets: BTreeMap::new(),
            places: BTreeMap::new(),
            pools: BTreeMap::new(),
            clients: BTreeMap::new(),
            mcps: BTreeMap::new(),
            prompts: BTreeMap::new(),
            skills: BTreeMap::new(),
            settings: BTreeMap::new(),
            discovered: BTreeMap::new(),
            cli_models: BTreeMap::new(),
            unavailable_models: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
/// Runtime adapter の選択。認証方式と実行場所は別の軸で指定する。
pub enum Driver {
    Claude,
    Codex,
    Acp,
    Openai,
}

// 秘密情報を診断出力へ漏らさないため Debug は値を伏せる。
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
/// 認証情報の参照。環境変数やファイルは解決せず、秘密値は Debug に公開しない。
pub enum AuthConfig {
    Subscription {
        #[serde(default)]
        config_dir: Option<String>,
        #[serde(default)]
        home: Option<String>,
    },
    ApiKey {
        #[serde(default)]
        secret: Option<String>,
        #[serde(default)]
        env: Option<String>,
        #[serde(default)]
        base_url: Option<String>,
        /// 複数キー。並べた順に使う。`secret` / `env` とは同時に書けず、空配列も不可。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keys: Option<Vec<ApiKeyEntry>>,
    },
    LocalLlm {
        base_url: String,
    },
    /// Claude Code を、別の OpenAI 互換の接続 (`connection`) へ変換して動かす。キーは持たない。
    Bridge {
        connection: String,
        /// Claude Code に許すツール。省略は既定の 6 個、空配列は絞らない。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tools: Option<Vec<String>>,
    },
}

/// bridge の接続で `tools` を省略したときに Claude Code へ許すツール。
pub const DEFAULT_BRIDGE_TOOLS: [&str; 6] = ["Read", "Edit", "Write", "Bash", "Glob", "Grep"];

impl AuthConfig {
    /// 学習に使われうる接続へ作業フォルダを渡す同意を受け付ける認証か。
    /// 隔離実行が認証ディレクトリを束ねる購読は受け付けない (API キーと bridge は束ねない)。
    pub fn allows_training_workspace(&self) -> bool {
        matches!(self, Self::ApiKey { .. } | Self::Bridge { .. })
    }

    /// bridge の許可ツール。省略は既定、空配列は絞らない (None)。bridge 以外は None。
    pub fn bridge_tools(&self) -> Option<Vec<String>> {
        let Self::Bridge { tools, .. } = self else {
            return None;
        };
        match tools {
            None => Some(
                DEFAULT_BRIDGE_TOOLS
                    .iter()
                    .map(|t| (*t).to_string())
                    .collect(),
            ),
            Some(list) if list.is_empty() => None,
            Some(list) => Some(list.clone()),
        }
    }
}

/// 複数キー接続の 1 本。`secret` (Secret 名) か `env` (環境変数名) のどちらか 1 つを持つ。
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ApiKeyEntry {
    /// 接続の中で一意。combo の候補と画面で参照する。
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
}

impl std::fmt::Debug for ApiKeyEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiKeyEntry")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// 1 本だけの接続を、キーの名前に使う既定の名前。
pub const DEFAULT_KEY_NAME: &str = "default";

/// 接続の認証の種類。モデルの接続選択の表示に使う (秘密は含まない)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
    Subscription,
    ApiKey,
    Other,
    Bridge,
}

impl AuthConfig {
    pub fn kind(&self) -> AuthKind {
        match self {
            Self::Subscription { .. } => AuthKind::Subscription,
            Self::ApiKey { .. } => AuthKind::ApiKey,
            Self::LocalLlm { .. } => AuthKind::Other,
            Self::Bridge { .. } => AuthKind::Bridge,
        }
    }

    /// API キー接続のキーの列。`keys` があればその順、1 本の接続は名前 `default` の 1 本として返す。
    /// API キー以外、または `secret` も `env` もない接続は空。
    pub fn key_entries(&self) -> Vec<ApiKeyEntry> {
        let Self::ApiKey {
            secret, env, keys, ..
        } = self
        else {
            return Vec::new();
        };
        if let Some(keys) = keys {
            return keys.clone();
        }
        if secret.is_none() && env.is_none() {
            return Vec::new();
        }
        vec![ApiKeyEntry {
            name: DEFAULT_KEY_NAME.into(),
            secret: secret.clone(),
            env: env.clone(),
        }]
    }

    /// `keys` で複数キーを宣言した接続か。
    pub fn has_key_list(&self) -> bool {
        matches!(self, Self::ApiKey { keys: Some(_), .. })
    }
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
/// 学習利用リスク。省略時は NoTraining とし、移行時の不明な API 接続は Unknown とする。
pub enum DataPolicy {
    #[default]
    NoTraining,
    #[serde(alias = "trains")]
    TrainingAllowed,
    Unknown,
}

impl DataPolicy {
    /// NoTraining は常に許可。それ以外は明示的な public/personal の入力だけ許可する。
    pub fn can_send(self, origin_hint: Option<&str>) -> bool {
        self == Self::NoTraining || matches!(origin_hint, Some("public" | "personal"))
    }
    /// 学習リスクのある接続への workspace・tool 等の自動公開を拒否する。
    pub fn allows_capabilities(self) -> bool {
        self == Self::NoTraining
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord)]
/// 実行場所。Child の名前は validate により安全な slug に制限する。
pub enum Placement {
    #[default]
    Local,
    Isolated,
    Child(String),
}
impl Placement {
    /// 設定と表示で使う実行場所の名前。
    pub fn name(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Self::Local => "local".into(),
            Self::Isolated => "isolated".into(),
            Self::Child(name) => format!("child:{name}").into(),
        }
    }
}
impl Serialize for Placement {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.name())
    }
}
impl<'de> Deserialize<'de> for Placement {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = String::deserialize(d)?;
        match value.as_str() {
            "local" => Ok(Self::Local),
            "isolated" => Ok(Self::Isolated),
            _ => value
                .strip_prefix("child:")
                .filter(|name| valid_slug(name))
                .map(|name| Self::Child(name.into()))
                .ok_or_else(|| serde::de::Error::custom("invalid placement")),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
/// 権限の上限。Read < Write < Full の順で、Full は無制限アクセスを示す。
pub enum Surface {
    #[default]
    Read,
    Write,
    Full,
}

impl Surface {
    /// 権限の弱い順に並べた全種別。
    pub const ALL: [Self; 3] = [Self::Read, Self::Write, Self::Full];
}
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
/// Auto は自動判断、Client は呼び出し元による個別承認を要求する。
pub enum ApprovalMode {
    #[default]
    Auto,
    Client,
}

impl ApprovalMode {
    /// 宣言順に並べた全種別。
    pub const ALL: [Self; 2] = [Self::Auto, Self::Client];
}
fn yes() -> bool {
    true
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
/// 認証・driver・実行先の組。秘密情報を持つため Debug では値を伏せる。
pub struct Connection {
    pub driver: Driver,
    pub auth: AuthConfig,
    #[serde(default)]
    pub on: Placement,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub data_policy: DataPolicy,
    #[serde(default = "yes")]
    pub show_quota: bool,
    /// Claude Code の Artifact (claude.ai のページや `/design`) を使えるようにする。
    /// claude driver のサブスク接続を Host で動かすときだけ指定できる。
    /// off のときは書き出さない (この項目を知らない版へ戻しても設定を読めるように)。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub artifacts: bool,
    /// claude driver の API キー接続だけが持てる追加の環境変数 (許可リストのキーのみ)。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(remote = "Self", default, deny_unknown_fields)]
/// 公開する model と実行ポリシー。cwd の上書きは明示許可と roots の両方が必要。
pub struct Alias {
    /// 保存時に使うコンポーネント参照。展開後も保持する。
    #[serde(skip)]
    pub compose: Option<Compose>,
    pub connection: String,
    pub model: String,
    pub description: Option<String>,
    pub place: Placement,
    pub surface: Surface,
    pub approval: ApprovalMode,
    /// 明示時は旧 surface と approval より優先する。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_preset: Option<PresetId>,
    pub cwd: Option<String>,
    pub allow_cwd_override: bool,
    pub cwd_allowed_roots: Vec<String>,
    pub reasoning_effort: Option<String>,
    pub timeout_seconds: Option<u64>,
    pub fixed_conversation_key: Option<String>,
    pub mcps: Vec<String>,
    pub prompts: Vec<String>,
    pub skills: Vec<String>,
    /// skill をシステムプロンプトへ渡す方式。省略時は index。
    pub skills_mode: SkillsMode,
    pub delegates: Vec<String>,
    /// flat alias の委譲範囲。compose alias は toolset から引き継ぐ。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team: Option<TeamFrame>,
    /// 非同期委譲の自動起床と実行時間の設定。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<BackgroundSettings>,
    pub bare: bool,
}
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
/// Skill の注入方式。Index は名前・説明・`SKILL.md` のパスだけを渡し、本文はエージェントが必要時に読む。
/// Inline は `SKILL.md` の本文をそのまま注入する。ファイルを読めない driver では常に Inline として扱う。
pub enum SkillsMode {
    #[default]
    Index,
    Inline,
}
impl SkillsMode {
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
/// Combo (設定キーは `pools`)。モデルの並びで、先頭から順に試す。候補は非空で入れ子にしない。
pub struct Pool {
    /// 制限された候補を除外する秒数。未設定時は 30 秒。
    pub cooldown_seconds: Option<u64>,
    pub candidates: Vec<ComboCandidate>,
    pub description: Option<String>,
}
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
/// Combo の候補。`model` はモデル参照 (`<provider>/<model>`)、`effort` は省略時にモデルの既定。
pub struct ComboCandidate {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// 実行する接続。省略時は場所からの自動解決。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    /// 使うキーの名前。`connection` と一緒にだけ書け、その接続の `keys` の名前であること。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
/// 呼び出し元の権限上限。空の許可リストは拒否を意味し、Full は別途 allow_full が必要。
pub struct ClientPolicy {
    pub aliases: Vec<String>,
    pub places: Vec<Placement>,
    pub max_surface: Surface,
    pub allow_full: bool,
    pub scopes: Vec<String>,
    pub workspace_roots: Vec<String>,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
/// MCP の接続定義。env と headers は値を保持するだけで解決・送信しない。
pub enum McpServer {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
    Sse {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
}
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
/// Prompt の定義。`path` があればリンク型 (外部ファイルが正本)、なければ管理型 (本文を Kotoyose が保存)。
/// パスの実在確認や本文の読み込みは行わない。
pub struct PromptFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
/// Skill の定義。`path` (ディレクトリまたは SKILL.md) があればリンク型、なければ管理型。
/// パスの実在確認や本文の読み込みは行わない。
pub struct SkillDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

/// 設定の項目名に使える slug かを判定する。空文字・パス区切り・traversal は許可しない。
pub fn valid_slug(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && !name.contains("..")
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

/// MCP の参照が Child 自身のもの (`child:<slug>`) であることを示す接頭辞。
pub const CHILD_MCP_PREFIX: &str = "child:";

/// `child:` で始まる MCP の参照か。後ろが slug かどうかは問わない (不正な形も Host の場所では拒否するため)。
pub fn is_child_mcp_reference(reference: &str) -> bool {
    reference.starts_with(CHILD_MCP_PREFIX)
}

/// `child:<slug>` の `<slug>`。`child:` で始まらない、または後ろが slug でなければ `None`。
pub fn child_mcp_name(reference: &str) -> Option<&str> {
    reference
        .strip_prefix(CHILD_MCP_PREFIX)
        .filter(|name| valid_slug(name))
}

/// Host の場所 (`local` / `isolated`) で動くものが `child:*` を持てないことを確かめる。
/// Child の MCP は Child の機械でしか引けないので、黙って捨てずに明示エラーにする。
/// `owner` はエラー文に入れる持ち主 (`alias 'dev'`、`toolset 'tools'` など)。
pub fn reject_child_mcps_on_host<'a>(
    place: &Placement,
    owner: &str,
    mcps: impl IntoIterator<Item = &'a String>,
) -> Result<(), crate::DomainError> {
    if matches!(place, Placement::Child(_)) {
        return Ok(());
    }
    match mcps.into_iter().find(|name| is_child_mcp_reference(name)) {
        Some(reference) => Err(crate::DomainError::Validation(format!(
            "{owner} uses child MCP '{reference}', which requires a child place"
        ))),
        None => Ok(()),
    }
}

/// `settings.turn_timeout_seconds` を省略したときの turn 実行上限(秒)。2.5.5 までは 300 秒だった。
pub const DEFAULT_TURN_TIMEOUT_SECONDS: u64 = 3600;
/// `settings.turn_timeout_seconds` の上限 (24 時間)。Child も同じ値で切り詰める。
pub const MAX_TURN_TIMEOUT_SECONDS: u64 = 86_400;

/// 連続の自動起床の全体の既定値 (`settings` のキー)。
pub const AUTO_WAKE_DEFAULT_KEY: &str = "auto_wake_default";

/// Host の再起動で止まった会話を起動後に再開するかの on/off (`settings` のキー)。
pub const RESUME_AFTER_RESTART_KEY: &str = "resume_after_restart";

/// 利用制限で止まった会話を、制限が戻ってから再開するかの on/off (`settings` のキー)。
pub const RESUME_AFTER_LIMIT_KEY: &str = "resume_after_limit";

/// Child の接続と place の自動作成の on/off (`settings` のキー)。
pub const CHILD_AUTO_CONNECTIONS_KEY: &str = "child_auto_connections";

const ENGINES_REPLACED: &str = "`engines` was replaced by `models` in 2.2: reference models as \"<provider>/<model>\" and put overrides under `models:`";

impl ConfigV2 {
    /// 正の整数で指定された承認待機上限を秒で返す。省略時は None を返す。
    pub fn approval_timeout_seconds(&self) -> Result<Option<u64>, DomainError> {
        self.settings
            .get("approval_timeout_seconds")
            .map(|value| {
                value
                    .as_u64()
                    .filter(|&seconds| seconds > 0)
                    .ok_or_else(|| {
                        DomainError::Validation(
                            "approval_timeout_seconds must be a positive integer".into(),
                        )
                    })
            })
            .transpose()
    }

    /// 正の整数で指定された turn 実行上限を秒で返す。省略時は None を返す。
    pub fn turn_timeout_seconds(&self) -> Result<Option<u64>, DomainError> {
        self.settings
            .get("turn_timeout_seconds")
            .map(|value| {
                value
                    .as_u64()
                    .filter(|&seconds| (1..=MAX_TURN_TIMEOUT_SECONDS).contains(&seconds))
                    .ok_or_else(|| {
                        DomainError::Validation(
                            "turn_timeout_seconds must be an integer from 1 to 86400".into(),
                        )
                    })
            })
            .transpose()
    }

    /// `settings.turn_timeout_seconds` を書く。`None` は設定を外して既定値に戻す。範囲外は拒否する。
    pub fn set_turn_timeout_seconds(&mut self, seconds: Option<u64>) -> Result<(), DomainError> {
        match seconds {
            None => {
                self.settings.remove("turn_timeout_seconds");
            }
            Some(seconds) if (1..=MAX_TURN_TIMEOUT_SECONDS).contains(&seconds) => {
                self.settings
                    .insert("turn_timeout_seconds".into(), seconds.into());
            }
            Some(_) => {
                return Err(DomainError::Validation(
                    "turn_timeout_seconds must be an integer from 1 to 86400".into(),
                ));
            }
        }
        Ok(())
    }

    /// `settings.auto_wake_default` (0〜200)。連続の自動起床の全体の既定値。省略時は None を返す。
    pub fn auto_wake_default(&self) -> Result<Option<u32>, DomainError> {
        self.settings
            .get(AUTO_WAKE_DEFAULT_KEY)
            .map(|value| {
                value
                    .as_u64()
                    .and_then(|count| u32::try_from(count).ok())
                    .filter(|&count| count <= MAX_AUTO_WAKE)
                    .ok_or_else(|| {
                        DomainError::Validation(
                            "auto_wake_default must be an integer from 0 to 200".into(),
                        )
                    })
            })
            .transpose()
    }

    /// `settings.auto_wake_default` を書く。`None` は設定を外して既定値 (30) に戻す。範囲外は拒否する。
    pub fn set_auto_wake_default(&mut self, count: Option<u32>) -> Result<(), DomainError> {
        match count {
            None => {
                self.settings.remove(AUTO_WAKE_DEFAULT_KEY);
            }
            Some(count) if count <= MAX_AUTO_WAKE => {
                self.settings
                    .insert(AUTO_WAKE_DEFAULT_KEY.into(), count.into());
            }
            Some(_) => {
                return Err(DomainError::Validation(
                    "auto_wake_default must be an integer from 0 to 200".into(),
                ));
            }
        }
        Ok(())
    }

    /// toolset → alias → `settings.auto_wake_default` → 30 の順に、フィールド単位で連続の自動起床の上限を決める。
    /// 設定値が不正なときは 30 を使う (保存時の検証で弾くので通常は起きない)。
    pub fn effective_auto_wake(&self, toolset: Option<&Toolset>, alias: Option<&Alias>) -> u32 {
        let auto_wake = |background: &Option<BackgroundSettings>| {
            background
                .as_ref()
                .and_then(|background| background.auto_wake)
        };
        toolset
            .and_then(|toolset| auto_wake(&toolset.background))
            .or_else(|| alias.and_then(|alias| auto_wake(&alias.background)))
            .or_else(|| self.auto_wake_default().ok().flatten())
            .unwrap_or(DEFAULT_AUTO_WAKE)
    }

    /// 非同期の子の実行時間の上限 (分)。toolset → alias の順にフィールド単位で決め、どちらにも無ければ `None`
    /// (ほかの turn と同じ `settings.turn_timeout_seconds` に従う)。
    pub fn child_timeout_minutes(
        &self,
        toolset: Option<&Toolset>,
        alias: Option<&Alias>,
    ) -> Option<u32> {
        let minutes = |background: &Option<BackgroundSettings>| {
            background
                .as_ref()
                .and_then(|background| background.timeout_minutes)
        };
        toolset
            .and_then(|toolset| minutes(&toolset.background))
            .or_else(|| alias.and_then(|alias| minutes(&alias.background)))
    }

    /// `settings.resume_after_restart`。省略時は true。
    pub fn resume_after_restart(&self) -> Result<bool, DomainError> {
        self.switch(RESUME_AFTER_RESTART_KEY)
    }

    /// `settings.resume_after_restart` を書く。`None` は設定を外して既定 (on) に戻す。
    pub fn set_resume_after_restart(&mut self, enabled: Option<bool>) {
        self.set_switch(RESUME_AFTER_RESTART_KEY, enabled);
    }

    /// `settings.resume_after_limit`。省略時は true。
    pub fn resume_after_limit(&self) -> Result<bool, DomainError> {
        self.switch(RESUME_AFTER_LIMIT_KEY)
    }

    /// `settings.resume_after_limit` を書く。`None` は設定を外して既定 (on) に戻す。
    pub fn set_resume_after_limit(&mut self, enabled: Option<bool>) {
        self.set_switch(RESUME_AFTER_LIMIT_KEY, enabled);
    }

    /// 省略時に on になる真偽値の設定。
    fn switch(&self, key: &str) -> Result<bool, DomainError> {
        self.settings.get(key).map_or(Ok(true), |value| {
            value
                .as_bool()
                .ok_or_else(|| DomainError::Validation(format!("{key} must be true or false")))
        })
    }

    fn set_switch(&mut self, key: &str, enabled: Option<bool>) {
        match enabled {
            Some(enabled) => {
                self.settings.insert(key.into(), enabled.into());
            }
            None => {
                self.settings.remove(key);
            }
        }
    }

    /// `settings.child_auto_connections`。Child の hello から接続と place を自動で作るか。省略時は true。
    pub fn child_auto_connections(&self) -> Result<bool, DomainError> {
        match self.settings.get(CHILD_AUTO_CONNECTIONS_KEY) {
            None => Ok(true),
            Some(value) => value.as_bool().ok_or_else(|| {
                DomainError::Validation("child_auto_connections must be a boolean".into())
            }),
        }
    }

    /// `settings.child_auto_connections` を書く。`None` は設定を外して既定値 (true) に戻す。
    pub fn set_child_auto_connections(&mut self, enabled: Option<bool>) {
        match enabled {
            None => {
                self.settings.remove(CHILD_AUTO_CONNECTIONS_KEY);
            }
            Some(enabled) => {
                self.settings
                    .insert(CHILD_AUTO_CONNECTIONS_KEY.into(), enabled.into());
            }
        }
    }

    /// YAML を解析して不変条件も検証する。エラーには入力値を含めない。
    pub fn from_yaml_str(input: &str) -> Result<Self, DomainError> {
        let config = serde_yaml_ng::from_str(input).map_err(|error| {
            let text = error.to_string();
            let message = if text.contains(crate::alias_serde::MIXED_FIELDS) {
                crate::alias_serde::MIXED_FIELDS
            } else if text.contains("unknown field `engine") {
                ENGINES_REPLACED
            } else {
                "invalid v2 YAML schema"
            };
            DomainError::Validation(message.into())
        })?;
        Ok(Self::validated_config(Cow::Owned(config))?.into_owned())
    }
    /// 検証後に設定を YAML 化する。戻り値は秘密情報を含み得る。
    pub fn to_yaml_string(&self) -> Result<String, DomainError> {
        self.validate()?;
        self.serialize_yaml()
    }

    /// 検証・展開済みの設定と、compose 形式を保持する保存用 YAML を返す。
    /// YAML には秘密情報が含まれ得る。
    pub fn into_materialized_yaml(self) -> Result<(Self, String), DomainError> {
        let config = Self::validated_config(Cow::Owned(self))?.into_owned();
        let yaml = config.serialize_yaml()?;
        Ok((config, yaml))
    }

    fn serialize_yaml(&self) -> Result<String, DomainError> {
        serde_yaml_ng::to_string(self)
            .map_err(|_| DomainError::Validation("cannot serialize v2 configuration".into()))
    }
    /// 検証結果に影響しない隔離実行の認証警告を、接続名順に返す。
    pub fn warnings(&self) -> Vec<String> {
        crate::validation::warnings(self)
    }
    /// バージョン・参照・循環・実行場所・権限・字句パスを I/O なしで検証する。
    pub fn validate(&self) -> Result<(), DomainError> {
        Self::validated_config(Cow::Borrowed(self)).map(|_| ())
    }

    /// bridge の provider / data_policy を変換先から写す。変換先が無い・bridge の連鎖は
    /// 触らず、検証が断る。
    fn inherit_bridge_fields(&mut self) {
        let copies: Vec<(String, Option<String>, DataPolicy)> = self
            .connections
            .iter()
            .filter_map(|(name, c)| {
                let AuthConfig::Bridge { connection, .. } = &c.auth else {
                    return None;
                };
                let target = self.connections.get(connection)?;
                if matches!(target.auth, AuthConfig::Bridge { .. }) {
                    return None;
                }
                Some((name.clone(), target.provider.clone(), target.data_policy))
            })
            .collect();
        for (name, provider, policy) in copies {
            if let Some(c) = self.connections.get_mut(&name) {
                c.provider = provider;
                c.data_policy = policy;
            }
        }
    }

    fn validated_config(mut config: Cow<'_, Self>) -> Result<Cow<'_, Self>, DomainError> {
        config.approval_timeout_seconds()?;
        config.turn_timeout_seconds()?;
        config.auto_wake_default()?;
        config.resume_after_restart()?;
        config.resume_after_limit()?;
        config.child_auto_connections()?;
        config.title_generation()?;
        config.approval_judge()?;
        config.source_inspection()?;
        config.usage_windows()?;
        config.try_skill_limits()?;
        config.try_sources_github_token_secret()?;
        if config
            .connections
            .values()
            .any(|c| matches!(c.auth, AuthConfig::Bridge { .. }))
        {
            config.to_mut().inherit_bridge_fields();
        }
        crate::validation::validate_components(&config)?;
        if config.aliases.values().any(|alias| alias.compose.is_some()) {
            config.to_mut().materialize()?;
        }
        crate::validation::validate(&config)?;
        Ok(config)
    }
}

impl std::fmt::Debug for ConfigV2 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfigV2")
            .field("version", &self.version)
            .field("connections", &self.connections.len())
            .field("aliases", &self.aliases.len())
            .field("contents", &"<redacted>")
            .finish()
    }
}
impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("driver", &self.driver)
            .field("auth", &"<redacted>")
            .finish_non_exhaustive()
    }
}
impl std::fmt::Debug for AuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Subscription { .. } => "Subscription(<redacted>)",
            Self::ApiKey { .. } => "ApiKey(<redacted>)",
            Self::LocalLlm { .. } => "LocalLlm(<redacted>)",
            Self::Bridge { .. } => "Bridge(<redacted>)",
        })
    }
}
impl std::fmt::Debug for McpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Stdio { .. } => "Stdio(<redacted>)",
            Self::Http { .. } => "Http(<redacted>)",
            Self::Sse { .. } => "Sse(<redacted>)",
        })
    }
}
