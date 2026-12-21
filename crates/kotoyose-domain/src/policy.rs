use crate::{
    Alias, ClientPolicy, Compose, ConfigV2, Connection, DataPolicy, DomainError, Placement,
    Surface,
    approval::{ApprovalPolicy, alias_ceiling},
    resolve::{combo_members, effective_preset, is_combo_name, provider_key},
};

/// Unix・Windows・UNC・~/ を字句的に正規化する。環境変数や HOME は読まない。
/// Windows は ASCII の大小文字を同一視する。相対パス・root 外への遡行は拒否する。
/// symlink と実ファイルの境界確認は I/O を担当する呼び出し側の責任。
pub fn normalize_path(path: &str) -> Result<String, DomainError> {
    let invalid = || DomainError::Validation("expected an absolute, lexical path".into());
    if path.contains('\0') {
        return Err(invalid());
    }
    let windows =
        path.as_bytes().get(1) == Some(&b':') || path.starts_with("\\\\") || path.starts_with("//");
    let path = if windows {
        path.replace('\\', "/").to_ascii_lowercase()
    } else {
        path.to_owned()
    };
    let (prefix, rest) = if windows && path.as_bytes().get(1) == Some(&b':') {
        if !path.as_bytes()[0].is_ascii_alphabetic() || path.as_bytes().get(2) != Some(&b'/') {
            return Err(invalid());
        }
        (path[..3].to_owned(), &path[3..])
    } else if windows && path.starts_with("//") {
        let mut parts = path[2..].splitn(3, '/');
        let server = parts
            .next()
            .filter(|s| !s.is_empty() && *s != "." && *s != "..")
            .ok_or_else(invalid)?;
        let share = parts
            .next()
            .filter(|s| !s.is_empty() && *s != "." && *s != "..")
            .ok_or_else(invalid)?;
        (format!("//{server}/{share}/"), parts.next().unwrap_or(""))
    } else if path.starts_with('/') {
        ("/".into(), path.trim_start_matches('/'))
    } else if path == "~" || path.starts_with("~/") {
        ("~/".into(), path.strip_prefix("~/").unwrap_or(""))
    } else {
        return Err(invalid());
    };
    let mut components = Vec::new();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if components.pop().is_none() {
                    return Err(invalid());
                }
            }
            _ => {
                if windows && (part.contains(':') || part.ends_with('.') || part.ends_with(' ')) {
                    return Err(invalid());
                }
                components.push(part);
            }
        }
    }
    Ok(format!("{prefix}{}", components.join("/")))
}
/// 正規化後、ディレクトリ要素の境界を含めて root 内か判定する。
pub fn path_within(path: &str, root: &str) -> Result<bool, DomainError> {
    let path = normalize_path(path)?;
    let root = normalize_path(root)?;
    Ok(path == root || path.starts_with(&format!("{}/", root.trim_end_matches('/'))))
}
/// 未指定時は設定 cwd (または None) を返す。変更時は opt-in と許可 root を要求する。
pub fn validate_cwd(
    alias: &Alias,
    requested_cwd: Option<&str>,
) -> Result<Option<String>, DomainError> {
    let Some(requested) = requested_cwd else {
        return alias.cwd.as_deref().map(normalize_path).transpose();
    };
    let requested = normalize_path(requested)?;
    if alias
        .cwd
        .as_deref()
        .map(normalize_path)
        .transpose()?
        .as_ref()
        == Some(&requested)
    {
        return Ok(Some(requested));
    }
    if !alias.allow_cwd_override {
        return Err(DomainError::PermissionDenied(
            "cwd override disabled".into(),
        ));
    }
    for root in &alias.cwd_allowed_roots {
        if path_within(&requested, root)? {
            return Ok(Some(requested));
        }
    }
    Err(DomainError::PermissionDenied(
        "cwd outside allowed roots".into(),
    ))
}
/// 具体的な alias を認可する。許可リスト・place・surface を照合する。
/// compose alias は事前に展開する。YAML から読み込む際は展開済みの設定が返る。
/// combo を指す compose alias は展開されないので、alias 自身のツールセット・承認・場所で判定する
/// (候補のモデルは認可に影響しない)。
/// alias 設定の cwd は管理者の決定として信頼し、client workspace_roots では制限しない (v1 と同じ)。
/// リクエストで指定された cwd は別途 validate_cwd と client workspace_roots の両方で検証する。
pub fn authorize_alias<'a>(
    client: &ClientPolicy,
    alias_name: &str,
    config: &'a ConfigV2,
) -> Result<&'a Alias, DomainError> {
    let alias = config
        .aliases
        .get(alias_name)
        .ok_or_else(|| DomainError::NotFound("alias".into()))?;
    let (place, ceiling) = match combo_compose(alias) {
        Some(compose) => {
            let place = config
                .places
                .get(&compose.place)
                .ok_or_else(|| DomainError::Validation("unknown place reference".into()))?;
            let toolset_approval = compose
                .toolset
                .as_ref()
                .and_then(|name| config.toolsets.get(name))
                .and_then(|toolset| toolset.approval);
            let preset = effective_preset(compose.approval, toolset_approval);
            (place.placement(), ApprovalPolicy::preset(preset).ceiling)
        }
        None => {
            if alias.compose.is_some() && alias.connection.is_empty() {
                return Err(DomainError::Validation(
                    "alias compose must be materialized before authorization".into(),
                ));
            }
            (alias.place.clone(), alias_ceiling(alias))
        }
    };
    if !client_grants_alias(client, alias_name)
        || !client.places.contains(&place)
        || !ceiling_allowed(client, ceiling)
    {
        return Err(DomainError::PermissionDenied(
            "alias exceeds client policy".into(),
        ));
    }
    Ok(alias)
}
/// combo を指す未展開の compose alias なら、その compose を返す。
fn combo_compose(alias: &Alias) -> Option<&Compose> {
    alias
        .compose
        .as_ref()
        .filter(|compose| alias.connection.is_empty() && is_combo_name(&compose.model))
}
/// Client の surface 上限と Full の明示許可を確認する。
pub fn ceiling_allowed(client: &ClientPolicy, ceiling: Surface) -> bool {
    ceiling <= client.max_surface && (ceiling != Surface::Full || client.allow_full)
}
/// Scope は完全一致で確認する。空リストや未知の scope に暗黙の権限は与えない。
pub fn authorize_scope(client: &ClientPolicy, scope: &str) -> Result<(), DomainError> {
    if client.scopes.iter().any(|s| s == scope) {
        Ok(())
    } else {
        Err(DomainError::PermissionDenied("missing client scope".into()))
    }
}
/// 引き継ぎ元の 1 ターンが動いた接続の記録。ターンの metadata (`run_connection`) に残る。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct SourceRun {
    /// `provider_key` で正規化した提供元。
    pub provider: String,
    /// そのターンを動かした時点の data_policy。
    pub data_policy: DataPolicy,
}

impl SourceRun {
    /// 接続からターン記録用の値を作る。
    pub fn of(connection: &Connection) -> Self {
        Self {
            provider: provider_key(connection).to_owned(),
            data_policy: connection.data_policy,
        }
    }
}

/// `HandoffRecord` の中で元の会話の policy を決める項目だけを取り出したもの。
/// domain は storage の型を知らないので、呼び出し側が写して渡す。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffSources {
    /// 引き継いだ turn の総数。
    pub turns_total: usize,
    /// `origins` が空でないか。
    pub has_origins: bool,
    /// `source_runs` の各行の `run.data_policy`。`None` は `run` が無い行 (不明)。
    pub run_policies: Vec<Option<DataPolicy>>,
}

impl HandoffSources {
    /// 引き継ぎが 1 件も無い記録 (先頭の turn の前で Rewind した場合など)。引き継ぎ無しとして扱う。
    fn is_empty(&self) -> bool {
        self.turns_total == 0 && !self.has_origins && self.run_policies.is_empty()
    }
}

/// 元の会話の送信元として、`target` (1 回呼び出しの接続の `data_policy`) へ渡してよいか。
/// 厳しさは NoTraining < TrainingAllowed < Unknown。`target` が `source` 以下のときだけ許す。
/// `origin_hint` と同じ提供元の例外は使わない。
///
/// - NoTraining の会話 → NoTraining の接続だけ
/// - TrainingAllowed の会話 → NoTraining か TrainingAllowed
/// - Unknown の会話 → どれでも
pub fn policy_allows(source: DataPolicy, target: DataPolicy) -> bool {
    rank(target) <= rank(source)
}

/// 厳しさの順位 (小さいほど厳しい)。網羅 match なので、variant を足すとここでコンパイルエラーになる。
fn rank(policy: DataPolicy) -> u8 {
    match policy {
        DataPolicy::NoTraining => 0,
        DataPolicy::TrainingAllowed => 1,
        DataPolicy::Unknown => 2,
    }
}

/// 2 つの policy のうち厳しい方。
fn stricter(a: DataPolicy, b: DataPolicy) -> DataPolicy {
    if rank(b) < rank(a) { b } else { a }
}

/// 元の会話の policy = 自分の最初の対象 turn を実際に動かした接続 (`own`) と、引き継ぎの
/// 各行の最小 (最も厳しいもの)。
///
/// - `own` が `None` (記録に値が無い・取得に失敗) は NoTraining
/// - `handoff` が `None`、または引き継ぎ 0 件の記録は、`own` だけで決める。
///   `handoff: None` は「記録なし」の意味だけ。記録の取得に失敗したときは、
///   呼び出し側が `own = None` (= NoTraining) を渡すこと
/// - 引き継ぎの行で `run` が無いもの (不明) は NoTraining
/// - `source_runs` が空なのに引き継ぎがある旧レコードも NoTraining
pub fn effective_source_policy(
    own: Option<DataPolicy>,
    handoff: Option<&HandoffSources>,
) -> DataPolicy {
    let own = own.unwrap_or(DataPolicy::NoTraining);
    let Some(handoff) = handoff.filter(|handoff| !handoff.is_empty()) else {
        return own;
    };
    if handoff.run_policies.is_empty() {
        return DataPolicy::NoTraining;
    }
    handoff
        .run_policies
        .iter()
        .map(|policy| policy.unwrap_or(DataPolicy::NoTraining))
        .fold(own, stricter)
}

/// 対象 alias が動かしうる接続の名前。combo を指す alias は、その場所で動かせる全候補。
pub fn handoff_connections(
    config: &ConfigV2,
    target_alias: &str,
) -> Result<Vec<String>, DomainError> {
    let alias = config
        .aliases
        .get(target_alias)
        .ok_or_else(|| DomainError::NotFound("target alias".into()))?;
    match combo_compose(alias) {
        Some(compose) => {
            let members: Vec<_> = combo_members(config, &compose.model, &compose.place)
                .into_iter()
                .filter_map(|member| member.runnable.ok())
                .collect();
            if members.is_empty() {
                return Err(DomainError::Validation(
                    "combo has no runnable members".into(),
                ));
            }
            Ok(members)
        }
        None => Ok(vec![alias.connection.clone()]),
    }
}

/// 承諾なしで、その行を渡す先の接続へ渡してよいか。
pub fn handoff_connection_allows(
    connection: &Connection,
    origin_hint: Option<&str>,
    run: Option<&SourceRun>,
) -> bool {
    let same_provider = run.is_some_and(|run| {
        run.data_policy != DataPolicy::NoTraining && run.provider == provider_key(connection)
    });
    same_provider || connection.data_policy.can_send(origin_hint)
}

/// 対象 alias への履歴転送を検証する。combo を指す alias は、その場所で動かせる全候補の接続を検証する。
/// origin 未指定・不明時は安全側に倒し、学習リスクのある接続を拒否する。
pub fn check_handoff_data_policy(
    config: &ConfigV2,
    target_alias: &str,
    origin_hint: Option<&str>,
) -> Result<(), DomainError> {
    check_handoff_row(config, target_alias, origin_hint, None, false)
}

/// 引き継ぎ元の 1 ターンを対象 alias へ渡してよいか。次のどれかなら許可する。
/// 渡す先が no_training / origin が public・personal / 利用者の承諾 (`consent`) /
/// そのターンが、渡す先と同じ提供元の no_training でない接続で動いていた (`run`)。
/// `run` が無い行 (古い記録・取り込み・不明) は `run` を使わず、従来どおり origin で判定する。
pub fn check_handoff_row(
    config: &ConfigV2,
    target_alias: &str,
    origin_hint: Option<&str>,
    run: Option<&SourceRun>,
    consent: bool,
) -> Result<(), DomainError> {
    for name in handoff_connections(config, target_alias)? {
        let connection = config
            .connections
            .get(&name)
            .ok_or_else(|| DomainError::NotFound("connection".into()))?;
        if !(consent || handoff_connection_allows(connection, origin_hint, run)) {
            return Err(DomainError::PolicyViolation(
                "handoff requires no_training or explicitly public/personal origin".into(),
            ));
        }
    }
    Ok(())
}
/// client の許可リストが alias を含むか。combo は許可リストに入れられないので、名前の一致か `*` だけ見る。
pub(crate) fn client_grants_alias(client: &ClientPolicy, alias: &str) -> bool {
    client
        .aliases
        .iter()
        .any(|name| name == "*" || name == alias)
}

pub(crate) fn validate_placement(place: &Placement) -> Result<(), DomainError> {
    if let Placement::Child(name) = place
        && !crate::config::valid_slug(name)
    {
        return Err(DomainError::Validation("invalid child name".into()));
    }
    Ok(())
}
