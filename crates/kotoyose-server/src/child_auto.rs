//! Child の接続と place の自動作成 (純粋関数)。
//!
//! Child が hello で送る adapter から、Host の設定に `<prefix>-child-<child>` の接続を作る。
//! ここは「今の設定と記録から、次の設定と記録を求める」だけで、I/O・ロック・保存は呼び出し側 (T4) が行う。
//! 出力の設定は `commit_config` と同じ検証・展開 (`into_materialized_yaml`) を通してから返す (通らなければその段階の変更を捨てる)。
//!
//! 自動作成の記録 (`AutoRecord`) は設定ではなく `children.json` の Child の記録に入れる。
//! 設定の形を変えずに、手で編集・削除されたかを hash と存在で判定するため。
use kotoyose_domain::{
    AuthConfig, ConfigV2, Connection, Driver, Isolation, Machine, ModelOverride, ModelRef, Place,
    Placement, normalize_provider, policy::normalize_path, policy::path_within,
    resolve::provider_key, resolve::resolve_connection, valid_slug,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Child の自動作成の記録。`children.json` の Child の `auto` に入れる。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoRecord {
    /// 自動で作った接続。キーは接続名。
    pub connections: BTreeMap<String, AutoConnection>,
    /// 自動で作った place。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<AutoPlace>,
    /// 手で消されたので作り直さない provider (正規化した名前)。
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub dismissed_providers: BTreeSet<String>,
    /// 自動で作った place を手で消されたので作り直さない。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub place_dismissed: bool,
    /// 前回の hello で adapter が見つからなかった provider (正規化した名前、自動接続が残っているものだけ)。
    /// 続けて 2 回の hello で欠けたときだけ接続を消す。CLI の更新中などの一時的な欠落で消さないため。
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub missing_providers: BTreeSet<String>,
    /// Child の許可フォルダに合わせ続ける place (Console の `Same as <child>`)。値は Host が最後に書いた `roots`。
    /// 今の `roots` がこの値と違えば、手で書き換えたとみなして合わせるのをやめる (狭めた place を広げないため)。
    /// 設定に項目を足すと前の版で起動できなくなるので、設定ではなくここに持つ。
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub following: BTreeMap<String, Vec<String>>,
}

/// 自動で作った接続 1 件の記録。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoConnection {
    /// 正規化した provider。
    pub provider: String,
    /// 作ったときの値の hash。今の値と違えば手で編集されたとみなす。
    pub hash: String,
}

/// 自動で作った place の記録。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoPlace {
    pub name: String,
    pub hash: String,
}

impl AutoRecord {
    /// この place が今も Child の許可フォルダに合わせているか。
    pub fn follows(&self, child: &str, name: &str, place: &Place) -> bool {
        matches!(&place.on, Machine::Child(on) if on == child)
            && self.following.get(name) == Some(&place.roots)
    }

    /// 「作り直す」用。手で消した扱い (dismissed) をすべて外す。
    /// 設定に無い接続・place の記録も、手で消されたものとして捨てる (外した直後に再び dismissed にしない)。
    fn forgiven(&self, config: &ConfigV2) -> Self {
        let mut next = self.clone();
        next.dismissed_providers.clear();
        next.place_dismissed = false;
        next.connections
            .retain(|name, _| config.connections.contains_key(name));
        if next
            .place
            .as_ref()
            .is_some_and(|place| !config.places.contains_key(&place.name))
        {
            next.place = None;
        }
        next
    }
}

/// hello の adapters をどう読むか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adapters<'a> {
    /// Child が今使える adapter の一覧。ここに無い adapter は「消えた」ものとして扱う。
    Reported(&'a [String]),
    /// 一覧が分からない。作りも消しもしない (手で消された接続の記録だけを更新する)。
    NotReported,
}

/// Children の詳細に出す理由の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    /// 接続を作った。
    Created,
    /// 同じ Child・driver・provider の接続が既にあるので作らなかった。
    Exists,
    /// 手で消されたので作らなかった (「作り直す」で外せる)。
    Dismissed,
    /// 知らない adapter なので作らなかった。
    UnknownAdapter,
    /// Child 名が設定の名前に使えないので何もしなかった。
    InvalidChildName,
    /// adapter が見つからなかったが、一時的な欠落かもしれないので、次の再接続でも見つからなければ消す。
    RemovalPending,
    /// adapter が無くなったので接続を消した。
    Removed,
    /// 手で編集されているので残した。
    KeptEdited,
    /// alias・combo が参照しているので残した。
    KeptReferenced,
    /// この接続を消すと compose alias が動かなくなるので残した。
    KeptComposeAlias,
    /// place を作った。
    PlaceCreated,
    /// その Child の place が既にあるので作らなかった。
    PlaceExists,
    /// 手で消されたので place を作らなかった。
    PlaceDismissed,
    /// workspace_roots が無いので place を作らなかった。
    PlaceNoRoots,
    /// 使える workspace_roots が無いので place を作らなかった。
    PlaceInvalidRoots,
    /// 解除に伴って place を消した。
    PlaceRemoved,
    /// 手で編集されているので place を残した。
    PlaceKeptEdited,
    /// alias・toolset が参照しているので place を残した。
    PlaceKeptReferenced,
    /// Child の許可フォルダが変わったので、合わせている place の `roots` を書き直した。
    PlaceFolders,
    /// 設定の検証を通らなかったので、その段階の変更をやめた。
    Rejected,
}

/// Children の詳細に出す理由 1 件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub kind: NoteKind,
    /// 対象 (接続名・place 名・adapter 名・provider)。
    pub subject: Option<String>,
    /// 表示用の文。
    pub message: String,
}

impl Note {
    fn new(kind: NoteKind, subject: impl Into<Option<String>>, message: String) -> Self {
        Self {
            kind,
            subject: subject.into(),
            message,
        }
    }
}

/// `reconcile` / `purge` の結果。適用するのは呼び出し側。
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// 次の設定。`config_changed` が false なら入力と同じ。
    pub config: ConfigV2,
    /// 次の記録。設定の保存に成功してから保存すること。
    pub record: AutoRecord,
    pub notes: Vec<Note>,
    pub config_changed: bool,
    pub record_changed: bool,
}

impl Plan {
    /// 設定も記録も変わらない (「変更なし」)。
    pub fn is_unchanged(&self) -> bool {
        !self.config_changed && !self.record_changed
    }
}

/// 作業中の設定・記録・理由。
#[derive(Clone)]
struct Draft {
    config: ConfigV2,
    record: AutoRecord,
    notes: Vec<Note>,
}

impl Draft {
    fn finish(self, before: &ConfigV2, record: &AutoRecord) -> Plan {
        Plan {
            config_changed: self.config != *before,
            record_changed: self.record != *record,
            config: self.config,
            record: self.record,
            notes: self.notes,
        }
    }

    /// 変更を試す。設定が変わったら `commit_config` と同じ検証・展開 (compose alias の展開) を通し、
    /// 通らなければ何も反映せず false を返す。
    fn try_apply(&mut self, apply: impl FnOnce(&mut Self)) -> bool {
        let mut trial = self.clone();
        apply(&mut trial);
        if trial.config != self.config {
            match trial.config.clone().into_materialized_yaml() {
                Ok((config, _)) => trial.config = config,
                Err(_) => return false,
            }
        }
        *self = trial;
        true
    }

    /// 段階ごと試す。通らなければ段階ごと捨てて、`subject` (対象の名前) つきで理由を残す。
    fn stage(&mut self, label: &str, subject: String, apply: impl FnOnce(&mut Self)) {
        if !self.try_apply(apply) {
            self.notes.push(Note::new(
                NoteKind::Rejected,
                subject,
                format!("Skipped {label}: the settings would not pass validation, so nothing was changed."),
            ));
        }
    }
}

/// Child の adapter から作る接続の素。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Target {
    driver: Driver,
    /// 正規化した provider。重複判定・記録・dismissed・照合に使う。
    provider: &'static str,
    /// 接続の `provider` に書く宣言 id。Child の ACP turn は `approved/{id}.json` をこの名前で開く。
    declaration_id: &'static str,
    /// 接続名の頭。
    prefix: &'static str,
}

fn target_for(adapter: &str) -> Option<Target> {
    let target = |driver, provider, declaration_id, prefix| Target {
        driver,
        provider,
        declaration_id,
        prefix,
    };
    Some(match adapter {
        "claude" | "claude.agent" | "claude.agent-sdk" => {
            target(Driver::Claude, "claude", "claude", "claude")
        }
        "codex" | "codex.app_server" | "codex.app-server" => {
            target(Driver::Codex, "codex", "codex", "codex")
        }
        other => match normalize_provider(other) {
            "antigravity" => target(Driver::Acp, "antigravity", "agy-cli", "agy"),
            "cursor" => target(Driver::Acp, "cursor", "cursor-cli", "cursor"),
            "grok" => target(Driver::Acp, "grok", "grok-build", "grok"),
            _ => return None,
        },
    })
}

/// 正規化 JSON (キーの順に並べた JSON) の SHA-256 を 16 進で返す。
fn digest(value: Value) -> String {
    fn canonical(value: Value) -> Value {
        match value {
            Value::Object(map) => {
                let mut entries: Vec<_> = map.into_iter().collect();
                entries.sort_by(|a, b| a.0.cmp(&b.0));
                Value::Object(
                    entries
                        .into_iter()
                        .map(|(key, value)| (key, canonical(value)))
                        .collect(),
                )
            }
            Value::Array(items) => Value::Array(items.into_iter().map(canonical).collect()),
            other => other,
        }
    }
    let bytes = serde_json::to_vec(&canonical(value)).expect("JSON value serializes");
    hex::encode(Sha256::digest(bytes))
}

fn to_json<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("config values serialize to JSON")
}

/// 自動作成が管理する項目だけの hash。将来 `Connection` に項目が増えても、既存の記録の hash はずれない。
fn connection_digest(connection: &Connection) -> String {
    let auth = match &connection.auth {
        AuthConfig::Subscription { config_dir, home } => {
            json!({"kind": "subscription", "config_dir": config_dir, "home": home})
        }
        other => json!({"kind": to_json(&other.kind())}),
    };
    digest(json!({
        "driver": to_json(&connection.driver),
        "auth": auth,
        "on": to_json(&connection.on),
        "provider": connection.provider,
        "data_policy": to_json(&connection.data_policy),
        "show_quota": connection.show_quota,
        "env": connection.env,
    }))
}

/// 自動作成が管理する項目だけの hash (`connection_digest` と同じ理由)。
fn place_digest(place: &Place) -> String {
    digest(json!({
        "on": to_json(&place.on),
        "isolation": to_json(&place.isolation),
        "cwd": place.cwd,
        "roots": place.roots,
        "description": place.description,
    }))
}

/// adapter の一覧を (正規化 provider → 作る素) に寄せる。重複は 1 件にし、知らないものは別に返す。
fn targets(adapters: &[String]) -> (BTreeMap<&'static str, Target>, BTreeSet<String>) {
    let mut found = BTreeMap::new();
    let mut unknown = BTreeSet::new();
    for adapter in adapters {
        match target_for(adapter) {
            Some(target) => {
                found.entry(target.provider).or_insert(target);
            }
            None => {
                unknown.insert(adapter.clone());
            }
        }
    }
    (found, unknown)
}

/// adapter が見つからない接続の扱い。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Absence {
    /// hello として数える。続けて 2 回欠けたときだけ消す。
    TwoHellos,
    /// 消さず、数えもしない (「作り直す」と、設定を on に戻したときの、保存済みの hello での作成)。
    /// 保存済みの hello に戻ってきた provider の欠けの印だけは外す。
    Ignore,
}

/// 未対応 adapter の理由として出す最大件数 (超えた分は 1 件にまとめる)。
const MAX_UNKNOWN_NOTES: usize = 16;
/// 理由に出す adapter 名の最大文字数 (Child が送る値なので切り詰める)。
const MAX_ADAPTER_NAME_CHARS: usize = 64;

fn clipped(name: &str) -> String {
    if name.chars().count() <= MAX_ADAPTER_NAME_CHARS {
        return name.to_owned();
    }
    let head: String = name.chars().take(MAX_ADAPTER_NAME_CHARS).collect();
    format!("{head}…")
}

/// 今の設定と Child の hello から、次の設定と記録を求める。
///
/// 1. 記録にあるのに設定に無い接続・place は手で消されたとみなし、dismissed にする。
/// 2. 使える adapter ごとに、同じ Child・driver・provider の接続が無く dismissed でなければ作る。
/// 3. 記録にある接続の adapter が **続けて 2 回の hello で** 見つからなければ、手で触られておらず参照もされていないものだけ消す。
///    1 回目は記録 (`missing_providers`) と理由だけ。戻ってきたら記録から外す。`[]` も同じ規則。
/// 4. Child に合わせている place の `roots` を、今の `workspace_roots` に直す。
/// 5. その Child の place が無ければ、`workspace_roots` から作る (place は消さない)。
pub fn reconcile(
    config: &ConfigV2,
    child: &str,
    adapters: Adapters<'_>,
    workspace_roots: &[String],
    record: &AutoRecord,
) -> Plan {
    reconcile_with(
        config,
        child,
        adapters,
        workspace_roots,
        record,
        Absence::TwoHellos,
    )
}

/// 設定を on に戻したときに、保存済みの hello で作成だけをやり直す。
/// その hello は既に数えられているかもしれないので、消さず、欠けを新しく数えもしない
/// (戻ってきた provider の欠けの印は外す)。
pub fn resync(
    config: &ConfigV2,
    child: &str,
    adapters: Adapters<'_>,
    workspace_roots: &[String],
    record: &AutoRecord,
) -> Plan {
    reconcile_with(
        config,
        child,
        adapters,
        workspace_roots,
        record,
        Absence::Ignore,
    )
}

/// 自動作成が off のときの hello。Child に合わせている place の `roots` だけを直す。
pub fn follow(
    config: &ConfigV2,
    child: &str,
    workspace_roots: &[String],
    record: &AutoRecord,
) -> Plan {
    let mut draft = Draft {
        config: config.clone(),
        record: record.clone(),
        notes: Vec::new(),
    };
    follow_places(&mut draft, child, workspace_roots);
    draft.finish(config, record)
}

fn reconcile_with(
    config: &ConfigV2,
    child: &str,
    adapters: Adapters<'_>,
    workspace_roots: &[String],
    record: &AutoRecord,
    absence: Absence,
) -> Plan {
    let mut draft = Draft {
        config: config.clone(),
        record: record.clone(),
        notes: Vec::new(),
    };
    if !valid_slug(child) {
        draft.notes.push(Note::new(
            NoteKind::InvalidChildName,
            child.to_owned(),
            format!(
                "Child name '{child}' can't be used as a settings name, so connections and the place are not created automatically."
            ),
        ));
        follow_places(&mut draft, child, workspace_roots);
        return draft.finish(config, record);
    }
    detect_dismissed(&mut draft);
    if let Adapters::Reported(adapters) = adapters {
        let (found, unknown) = targets(adapters);
        note_unknown(&mut draft, unknown);
        // 作るのも 1 件ずつ試す。1 つの provider が検証を通らなくても、他の作成は捨てない。
        for target in found.values() {
            let provider = target.provider;
            draft.stage(
                &format!("creating the {provider} connection"),
                provider.to_owned(),
                |draft| create_connection(draft, child, *target),
            );
        }
        match absence {
            Absence::TwoHellos => retire_absent(&mut draft, &found),
            Absence::Ignore => draft
                .record
                .missing_providers
                .retain(|provider| !found.contains_key(provider.as_str())),
        }
    }
    follow_places(&mut draft, child, workspace_roots);
    let place_name = free_name(child, |name| draft.config.places.contains_key(name));
    draft.stage("creating the place", place_name, |draft| {
        create_place(draft, child, workspace_roots);
    });
    draft.finish(config, record)
}

/// 記録にある接続のうち、adapter が見つからないものの扱いを決める。
/// 続けて 2 回見つからなければ消す。1 回目は記録と理由だけ。戻ってきたら記録から外す。
fn retire_absent(draft: &mut Draft, found: &BTreeMap<&'static str, Target>) {
    let absent: BTreeSet<String> = draft
        .record
        .connections
        .values()
        .map(|entry| entry.provider.clone())
        .filter(|provider| !found.contains_key(provider.as_str()))
        .collect();
    let confirmed: BTreeSet<String> = absent
        .intersection(&draft.record.missing_providers)
        .cloned()
        .collect();
    let unconfirmed: BTreeSet<String> = absent.difference(&confirmed).cloned().collect();
    // 1 回目の接続のうち、2 回目に実際に消せるものだけに予告を出す (残す接続は 2 回目の理由に任せる)。
    let mut probe = draft.clone();
    probe.notes.clear();
    remove_gone(&mut probe, |provider| unconfirmed.contains(provider));
    let will_be_removed: BTreeSet<&str> = probe
        .notes
        .iter()
        .filter(|note| note.kind == NoteKind::Removed)
        .filter_map(|note| note.subject.as_deref())
        .collect();
    for name in draft
        .record
        .connections
        .iter()
        .filter(|(name, entry)| {
            unconfirmed.contains(&entry.provider) && will_be_removed.contains(name.as_str())
        })
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>()
    {
        draft.notes.push(Note::new(
            NoteKind::RemovalPending,
            name.clone(),
            format!(
                "Adapter not found. Will remove connection '{name}' if the child still doesn't report it on the next reconnect."
            ),
        ));
    }
    // 消すのは 1 件ずつ試すので、段階には包まない。
    remove_gone(draft, |provider| confirmed.contains(provider));
    // 残っている接続のうち、まだ見つからないものだけを「前回欠けた」として覚える。
    let remaining: BTreeSet<&str> = draft
        .record
        .connections
        .values()
        .map(|entry| entry.provider.as_str())
        .collect();
    draft.record.missing_providers = absent
        .iter()
        .filter(|provider| remaining.contains(provider.as_str()))
        .cloned()
        .collect();
}

/// 未対応の adapter の理由。件数と名前の長さを抑える (Child が送る値なので)。
fn note_unknown(draft: &mut Draft, unknown: BTreeSet<String>) {
    let total = unknown.len();
    let shown = if total > MAX_UNKNOWN_NOTES {
        MAX_UNKNOWN_NOTES - 1
    } else {
        total
    };
    for adapter in unknown.iter().take(shown) {
        let adapter = clipped(adapter);
        draft.notes.push(Note::new(
            NoteKind::UnknownAdapter,
            adapter.clone(),
            format!("Adapter '{adapter}' is unsupported; no connection created."),
        ));
    }
    if total > shown {
        draft.notes.push(Note::new(
            NoteKind::UnknownAdapter,
            None::<String>,
            format!("{} more unsupported adapters.", total - shown),
        ));
    }
}

/// 「作り直す」。手で消した扱いをすべて外してから、作るだけの `reconcile` をする (何も消さない)。
/// 保存済みの hello は一時的に欠けた adapter を含むかもしれないので、消す側は次の実際の hello に任せる。
/// Child は再接続しないので、`children.json` に保存済みの adapters と workspace_roots を渡す。
pub fn recreate(
    config: &ConfigV2,
    child: &str,
    adapters: Adapters<'_>,
    workspace_roots: &[String],
    record: &AutoRecord,
) -> Plan {
    let mut plan = reconcile_with(
        config,
        child,
        adapters,
        workspace_roots,
        &record.forgiven(config),
        Absence::Ignore,
    );
    plan.record_changed = plan.record != *record;
    plan
}

/// Child の失効 (purge) 時の判定。自動で作った接続と place を、手で触られず参照もされていなければ消す。
/// 失効 (revoke) では何も消さないので、これは purge でだけ呼ぶ。
pub fn purge(config: &ConfigV2, record: &AutoRecord) -> Plan {
    let mut draft = Draft {
        config: config.clone(),
        record: record.clone(),
        notes: Vec::new(),
    };
    draft.record.connections.retain(|name, _| {
        // 設定に無い記録は、消す対象ではなく捨てるだけ。
        config.connections.contains_key(name)
    });
    remove_gone(&mut draft, |_| true);
    draft.record.missing_providers.clear();
    let place_name = draft
        .record
        .place
        .as_ref()
        .map(|place| place.name.clone())
        .unwrap_or_default();
    draft.stage("removing the place", place_name, remove_place);
    draft.finish(config, record)
}

/// 記録にあるのに設定に無い接続・place を、手で消されたものとして dismissed にする。
fn detect_dismissed(draft: &mut Draft) {
    let gone: Vec<String> = draft
        .record
        .connections
        .keys()
        .filter(|name| !draft.config.connections.contains_key(*name))
        .cloned()
        .collect();
    for name in gone {
        if let Some(entry) = draft.record.connections.remove(&name) {
            draft.record.dismissed_providers.insert(entry.provider);
        }
    }
    if draft
        .record
        .place
        .as_ref()
        .is_some_and(|place| !draft.config.places.contains_key(&place.name))
    {
        draft.record.place = None;
        draft.record.place_dismissed = true;
    }
}

/// 同じ Child・driver・正規化 provider の接続。
fn existing_connection<'a>(config: &'a ConfigV2, child: &str, target: Target) -> Option<&'a str> {
    config
        .connections
        .iter()
        .find(|(_, connection)| {
            connection.on == Placement::Child(child.to_owned())
                && connection.driver == target.driver
                && provider_key(connection) == target.provider
        })
        .map(|(name, _)| name.as_str())
}

/// 中身の `data_policy` / `show_quota` の写し元。同じ provider の Host の subscription 接続で、
/// `on: local` を優先し、同じなら名前順の先頭。
fn host_template<'a>(config: &'a ConfigV2, provider: &str) -> Option<&'a Connection> {
    config
        .connections
        .iter()
        .filter(|(_, connection)| {
            matches!(connection.auth, AuthConfig::Subscription { .. })
                && !matches!(connection.on, Placement::Child(_))
                && provider_key(connection) == provider
        })
        .min_by_key(|(name, connection)| (connection.on != Placement::Local, name.as_str()))
        .map(|(_, connection)| connection)
}

/// 使われていない名前。`base`、`base-2`、`base-3`…の順。
fn free_name(base: &str, used: impl Fn(&str) -> bool) -> String {
    if !used(base) {
        return base.to_owned();
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|name| !used(name))
        .expect("an unused suffix exists")
}

fn create_connection(draft: &mut Draft, child: &str, target: Target) {
    let provider = target.provider;
    if let Some(name) = existing_connection(&draft.config, child, target) {
        draft.notes.push(Note::new(
            NoteKind::Exists,
            name.to_owned(),
            format!(
                "Connection '{name}' already exists, so the {provider} connection is not created."
            ),
        ));
        return;
    }
    if draft.record.dismissed_providers.contains(provider) {
        draft.notes.push(Note::new(
            NoteKind::Dismissed,
            provider.to_owned(),
            format!(
                "The {provider} connection was removed by hand, so it won't be recreated. Use Recreate to bring it back."
            ),
        ));
        return;
    }
    let name = free_name(&format!("{}-child-{child}", target.prefix), |name| {
        draft.config.connections.contains_key(name)
    });
    let template = host_template(&draft.config, provider);
    let connection = Connection {
        driver: target.driver,
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
        on: Placement::Child(child.to_owned()),
        provider: Some(target.declaration_id.to_owned()),
        data_policy: template.map(|c| c.data_policy).unwrap_or_default(),
        show_quota: template.is_none_or(|c| c.show_quota),
        artifacts: false,
        env: BTreeMap::new(),
    };
    pin_new_connection(&mut draft.config, &name, &connection);
    draft.record.connections.insert(
        name.clone(),
        AutoConnection {
            provider: provider.to_owned(),
            hash: connection_digest(&connection),
        },
    );
    draft.config.connections.insert(name.clone(), connection);
    draft.notes.push(Note::new(
        NoteKind::Created,
        name.clone(),
        format!("Created connection '{name}' (provider: {provider})."),
    ));
}

/// `models.<ref>.connections` で接続を並べているモデルのうち、同じ provider の接続を含むものに、
/// 新しい接続を末尾へ足す。足すと「接続は同じ driver」の検証を壊すものは足さない。
fn pin_new_connection(config: &mut ConfigV2, name: &str, new: &Connection) {
    let provider = provider_key(new).to_owned();
    for (key, over) in &mut config.models {
        let Ok(model) = ModelRef::parse(key) else {
            continue;
        };
        if model.canonical().provider != provider || over.connections.is_empty() {
            continue;
        }
        let serving: Vec<&Connection> = over
            .connections
            .iter()
            .filter_map(|pinned| config.connections.get(pinned))
            .filter(|c| !matches!(c.auth, AuthConfig::Bridge { .. }) && provider_key(c) == provider)
            .collect();
        if !serving.is_empty()
            && serving.iter().all(|c| c.driver == new.driver)
            && !over.connections.iter().any(|pinned| pinned == name)
        {
            over.connections.push(name.to_owned());
        }
    }
}

/// 記録にある接続のうち `gone(provider)` のものを、消してよければ消す。残すときは理由を出す。
fn remove_gone(draft: &mut Draft, gone: impl Fn(&str) -> bool) {
    let mut removable = BTreeSet::new();
    let candidates: Vec<(String, AutoConnection)> = draft
        .record
        .connections
        .iter()
        .filter(|(_, entry)| gone(&entry.provider))
        .map(|(name, entry)| (name.clone(), entry.clone()))
        .collect();
    for (name, entry) in candidates {
        let Some(connection) = draft.config.connections.get(&name) else {
            continue;
        };
        if connection_digest(connection) != entry.hash {
            draft.notes.push(Note::new(
                NoteKind::KeptEdited,
                name.clone(),
                format!("Kept connection '{name}' because it was edited by hand."),
            ));
        } else if let Some(who) = referenced_by(&draft.config, &name) {
            draft.notes.push(Note::new(
                NoteKind::KeptReferenced,
                name.clone(),
                format!("Kept connection '{name}' because {who} references it."),
            ));
        } else {
            removable.insert(name);
        }
    }
    // 消すと compose alias が展開できなくなる接続は残す。残すと展開できる接続が増えるので、収まるまで繰り返す。
    while !removable.is_empty() {
        let mut after = draft.config.clone();
        for name in &removable {
            remove_connection(&mut after, name);
        }
        let Some((alias, saved)) = broken_compose_alias(&draft.config, &after, &removable) else {
            break;
        };
        for name in saved {
            removable.remove(&name);
            draft.notes.push(Note::new(
                NoteKind::KeptComposeAlias,
                name.clone(),
                format!(
                    "Kept connection '{name}' because removing it would leave alias '{alias}' (compose) without a connection."
                ),
            ));
        }
    }
    // 1 件ずつ試す。設定の検証を通らないものは残し、他の削除は巻き込まない。
    for name in removable {
        let removed = draft.try_apply(|trial| {
            remove_connection(&mut trial.config, &name);
            trial.record.connections.remove(&name);
        });
        let note = if removed {
            Note::new(
                NoteKind::Removed,
                name.clone(),
                format!("Removed connection '{name}' because its adapter is gone."),
            )
        } else {
            Note::new(
                NoteKind::Rejected,
                name.clone(),
                format!(
                    "Kept connection '{name}' because removing it would fail settings validation."
                ),
            )
        };
        draft.notes.push(note);
    }
}

/// flat alias の `connection` と combo の候補の `connection` から、この接続を参照しているものの説明。
/// 展開済みの compose alias は `connection` を持つが、別に判定するのでここでは数えない。
fn referenced_by(config: &ConfigV2, name: &str) -> Option<String> {
    config
        .aliases
        .iter()
        .find(|(_, alias)| alias.compose.is_none() && alias.connection == name)
        .map(|(alias, _)| format!("alias '{alias}'"))
        .or_else(|| {
            config
                .pools
                .iter()
                .find(|(_, pool)| {
                    pool.candidates
                        .iter()
                        .any(|candidate| candidate.connection.as_deref() == Some(name))
                })
                .map(|(pool, _)| format!("combo '{pool}'"))
        })
}

/// 接続を消したあとで、それまで解決できた compose alias (combo 以外) が解決できなくなるものを探す。
/// 見つけたら alias 名と、その alias が使える `removable` の接続を返す。
fn broken_compose_alias(
    before: &ConfigV2,
    after: &ConfigV2,
    removable: &BTreeSet<String>,
) -> Option<(String, Vec<String>)> {
    before.aliases.iter().find_map(|(alias_name, alias)| {
        let compose = alias.compose.as_ref()?;
        if !compose.model.contains('/')
            || resolve_connection(before, &compose.model, &compose.place).is_err()
            || resolve_connection(after, &compose.model, &compose.place).is_ok()
        {
            return None;
        }
        let model = ModelRef::parse(&compose.model).ok()?.canonical();
        let place = before.places.get(&compose.place)?;
        let saved: Vec<String> = removable
            .iter()
            .filter(|name| {
                before.connections.get(*name).is_some_and(|connection| {
                    provider_key(connection) == model.provider
                        && runs_on_place(&place.on, &connection.on)
                })
            })
            .cloned()
            .collect();
        (!saved.is_empty()).then(|| (alias_name.clone(), saved))
    })
}

/// 自動で作る接続は Child の接続だけなので、Child の place と同じ Child かだけを見る。
fn runs_on_place(machine: &Machine, on: &Placement) -> bool {
    matches!((machine, on), (Machine::Child(a), Placement::Child(b)) if a == b)
}

/// `delete_connection` (admin API) と同じ扱いで接続を消す。
/// `models.<ref>.connections` から外し、空になって何も上書きしていないエントリは消す。
fn remove_connection(config: &mut ConfigV2, name: &str) {
    config.connections.remove(name);
    if let Some(metadata) = config
        .settings
        .get_mut("migration_v1_subscription_secrets")
        .and_then(serde_yaml_ng::Value::as_mapping_mut)
    {
        metadata.remove(serde_yaml_ng::Value::String(name.to_owned()));
    }
    let mut unrestricted = Vec::new();
    for (key, over) in &mut config.models {
        let before = over.connections.len();
        over.connections.retain(|pinned| pinned != name);
        if over.connections.len() != before && over.connections.is_empty() {
            unrestricted.push(key.clone());
        }
    }
    config
        .models
        .retain(|key, over| !unrestricted.contains(key) || *over != ModelOverride::default());
}

/// place に使える `workspace_roots`。絶対パスでないものと重複を除く。
/// 重複は正規化したパスで判定する (大小文字・区切り・末尾の `/` の違い)。返すのは元の文字列。
pub fn usable_roots(workspace_roots: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    workspace_roots
        .iter()
        .filter(|root| normalize_path(root).is_ok_and(|normalized| seen.insert(normalized)))
        .cloned()
        .collect()
}

/// Child に合わせている place の `roots` を、Child の今の許可フォルダに直す。
/// Child が使えるフォルダを 1 つも出していないときは、前のままにする (空の `roots` は別の意味になる)。
fn follow_places(draft: &mut Draft, child: &str, workspace_roots: &[String]) {
    let following: Vec<String> = draft
        .record
        .following
        .keys()
        .filter(|name| {
            draft
                .config
                .places
                .get(*name)
                .is_some_and(|place| draft.record.follows(child, name, place))
        })
        .cloned()
        .collect();
    draft
        .record
        .following
        .retain(|name, _| following.contains(name));
    let roots = usable_roots(workspace_roots);
    if roots.is_empty() {
        return;
    }
    for name in following {
        if draft.config.places[&name].roots == roots {
            continue;
        }
        draft.stage(
            &format!("updating the folders of place '{name}'"),
            name.clone(),
            |draft| follow_place(draft, child, &name, &roots),
        );
    }
}

fn follow_place(draft: &mut Draft, child: &str, name: &str, roots: &[String]) {
    let Some(place) = draft.config.places.get_mut(name) else {
        return;
    };
    let before = place_digest(place);
    place.roots = roots.to_vec();
    // 既定のフォルダが許可から外れたら、許可の先頭へ移す。
    let outside = |cwd: &String| !roots.iter().any(|root| path_within(cwd, root) == Ok(true));
    if place.cwd.as_ref().is_some_and(outside) {
        place.cwd = roots.first().cloned();
    }
    // 自動で作ったままの place は、書き直したあとも「手で触られていない」扱いにする。
    if let Some(auto) = &mut draft.record.place
        && auto.name == name
        && auto.hash == before
    {
        auto.hash = place_digest(place);
    }
    draft
        .record
        .following
        .insert(name.to_owned(), roots.to_vec());
    draft.notes.push(Note::new(
        NoteKind::PlaceFolders,
        name.to_owned(),
        format!("Updated the folders of place '{name}' to match {child}."),
    ));
}

/// その Child の place が 1 つも無く、記録も手で消されていなければ、`workspace_roots` から作る。
fn create_place(draft: &mut Draft, child: &str, workspace_roots: &[String]) {
    let on = Machine::Child(child.to_owned());
    if let Some((name, _)) = draft.config.places.iter().find(|(_, place)| place.on == on) {
        draft.notes.push(Note::new(
            NoteKind::PlaceExists,
            name.clone(),
            format!("Place '{name}' already exists, so the place is not created."),
        ));
        return;
    }
    if draft.record.place_dismissed {
        draft.notes.push(Note::new(
            NoteKind::PlaceDismissed,
            None::<String>,
            "The place was removed by hand, so it won't be recreated. Use Recreate to bring it back."
                .to_owned(),
        ));
        return;
    }
    if workspace_roots.is_empty() {
        draft.notes.push(Note::new(
            NoteKind::PlaceNoRoots,
            None::<String>,
            "The child has no workspace_roots, so the place is not created.".to_owned(),
        ));
        return;
    }
    let roots = usable_roots(workspace_roots);
    let Some(cwd) = roots.first().cloned() else {
        draft.notes.push(Note::new(
            NoteKind::PlaceInvalidRoots,
            None::<String>,
            "The child's workspace_roots is not an absolute path, so the place is not created."
                .to_owned(),
        ));
        return;
    };
    let name = free_name(child, |name| draft.config.places.contains_key(name));
    let place = Place {
        on,
        isolation: Isolation::Local,
        cwd: Some(cwd),
        roots,
        description: None,
    };
    draft.record.place = Some(AutoPlace {
        name: name.clone(),
        hash: place_digest(&place),
    });
    draft
        .record
        .following
        .insert(name.clone(), place.roots.clone());
    draft.config.places.insert(name.clone(), place);
    draft.notes.push(Note::new(
        NoteKind::PlaceCreated,
        name.clone(),
        format!("Created place '{name}'."),
    ));
}

/// purge のとき、自動で作った place を、手で触られず参照もされていなければ消す。
fn remove_place(draft: &mut Draft) {
    let Some(entry) = draft.record.place.clone() else {
        return;
    };
    let name = entry.name;
    let Some(place) = draft.config.places.get(&name) else {
        draft.record.place = None;
        return;
    };
    if place_digest(place) != entry.hash {
        draft.notes.push(Note::new(
            NoteKind::PlaceKeptEdited,
            name.clone(),
            format!("Kept place '{name}' because it was edited by hand."),
        ));
        return;
    }
    if let Some(who) = place_referenced_by(&draft.config, &name) {
        draft.notes.push(Note::new(
            NoteKind::PlaceKeptReferenced,
            name.clone(),
            format!("Kept place '{name}' because {who} references it."),
        ));
        return;
    }
    draft.config.places.remove(&name);
    draft.record.place = None;
    draft.record.following.remove(&name);
    draft.notes.push(Note::new(
        NoteKind::PlaceRemoved,
        name.clone(),
        format!("Removed place '{name}'."),
    ));
}

/// compose alias の `place`、toolset と alias の `team.places` から、この place を参照しているものの説明。
fn place_referenced_by(config: &ConfigV2, name: &str) -> Option<String> {
    let names = |places: &[String]| places.iter().any(|place| place == name);
    config
        .aliases
        .iter()
        .find(|(_, alias)| {
            alias
                .compose
                .as_ref()
                .is_some_and(|compose| compose.place == name)
        })
        .map(|(alias, _)| format!("alias '{alias}'"))
        .or_else(|| {
            config
                .toolsets
                .iter()
                .find(|(_, toolset)| toolset.team.as_ref().is_some_and(|t| names(&t.places)))
                .map(|(toolset, _)| format!("toolset '{toolset}'"))
        })
        .or_else(|| {
            config
                .aliases
                .iter()
                .find(|(_, alias)| alias.team.as_ref().is_some_and(|t| names(&t.places)))
                .map(|(alias, _)| format!("the team of alias '{alias}'"))
        })
}

#[cfg(test)]
#[path = "child_auto_tests.rs"]
mod tests;
