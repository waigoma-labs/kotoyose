//! サイドチャットで選べるモデルと、選択を実行先に直す規則。要求から受け取るのはモデル・effort・接続だけで、
//! 接続は設定がそのモデルに挙げるものに限り、指定が無ければサーバーが選ぶ。作業フォルダと場所は元の会話のまま。
use super::{
    Refusal,
    turn::{Offers, PinnedRun},
};
use crate::routes::handoff::source_run;
use axum::http::StatusCode;
use kotoyose_domain::{
    ConfigV2, Connection, Driver, ModelRef, Placement, available_models, display_label,
    handoff_connection_allows,
    resolve::{Combination, adhoc_alias_name, effort_choices, provider_key},
};
use kotoyose_storage::InteractionRecord;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const BLOCKED: &str =
    "Needs your consent to share this conversation, which side chat doesn't ask for.";

/// 要求の `selection`。ほかの項目 (場所・道具など) は読まない。
#[derive(Debug)]
pub(super) struct Choice {
    /// モデル参照 (`<provider>/<model>`)。
    model: String,
    effort: Option<String>,
    /// 接続名。無ければサーバーが選ぶ。
    connection: Option<String>,
}

impl Choice {
    pub(super) fn parse(body: &Value) -> Result<Option<Self>, Refusal> {
        let selection = &body["selection"];
        if selection.is_null() {
            return Ok(None);
        }
        let model = selection["model"]
            .as_str()
            .filter(|model| !model.is_empty());
        // 無いか文字列。それ以外は形の誤り (`None`)。
        let optional = |value: &Value| match value {
            Value::Null => Some(None),
            value => value.as_str().map(|text| Some(text.to_owned())),
        };
        match (
            model,
            optional(&selection["effort"]),
            optional(&selection["connection"]),
        ) {
            (Some(model), Some(effort), Some(connection)) => Ok(Some(Self {
                model: model.into(),
                effort,
                connection,
            })),
            _ => Err(Refusal::invalid(
                "selection takes a model and an optional effort and connection",
            )),
        }
    }
}

/// 道具を確実に絞れる接続 (Host の claude と openai)。
pub(super) fn runs_side_chat(connection: &Connection) -> bool {
    matches!(connection.driver, Driver::Claude | Driver::Openai)
        && !matches!(connection.on, Placement::Child(_))
}

fn canonical(reference: &str) -> String {
    ModelRef::parse(reference).map_or_else(
        |_| reference.to_owned(),
        |model| model.canonical().to_string(),
    )
}

fn reference_of(config: &ConfigV2, run: &PinnedRun) -> Option<String> {
    let connection = config.connections.get(&run.connection)?;
    Some(canonical(&format!(
        "{}/{}",
        provider_key(connection),
        run.model
    )))
}

/// 選べる接続 1 件。
struct Offered {
    name: String,
    /// 渡る行を、データポリシー上この接続へ渡せるか。
    allowed: bool,
}

/// 選べるモデル 1 件。
pub(super) struct Target {
    reference: String,
    provider: String,
    label: String,
    /// 空にしない。先に挙がるほど優先する。
    connections: Vec<Offered>,
    model: String,
    efforts: Vec<String>,
    default_effort: Option<String>,
    older: bool,
}

impl Target {
    /// 接続の指定が無いときに使う 1 本。全部断られるなら先頭を残して、理由つきで見せる。
    fn default_connection(&self) -> &Offered {
        self.connections
            .iter()
            .find(|offered| offered.allowed)
            .unwrap_or(&self.connections[0])
    }
}

/// モデルごとに、選べる接続を `pins` (いまの指定と元の会話) の接続を先にして並べる。
/// `rows` は質問と一緒に渡る行の全部。
pub(super) fn targets(
    config: &ConfigV2,
    api_models: &BTreeMap<String, Vec<String>>,
    pins: &[&PinnedRun],
    rows: &[InteractionRecord],
) -> Vec<Target> {
    let allowed = |name: &str| {
        let connection = &config.connections[name];
        rows.iter().all(|row| {
            handoff_connection_allows(
                connection,
                row.metadata["origin_hint"].as_str(),
                source_run(row).as_ref(),
            )
        })
    };
    let usable = |reference: &str, offered: &[&str]| {
        let mut names: Vec<&str> = pins
            .iter()
            .filter(|pin| reference_of(config, pin).as_deref() == Some(reference))
            .map(|pin| pin.connection.as_str())
            .collect();
        names.extend(offered);
        let mut seen = BTreeSet::new();
        names.retain(|name| {
            seen.insert(*name) && config.connections.get(*name).is_some_and(runs_side_chat)
        });
        names
            .into_iter()
            .map(|name| Offered {
                name: name.to_owned(),
                allowed: allowed(name),
            })
            .collect::<Vec<_>>()
    };
    let mut targets: Vec<Target> = available_models(config, api_models)
        .into_iter()
        .filter(|model| model.supported)
        .filter_map(|model| {
            let offered: Vec<&str> = model
                .connections
                .iter()
                .map(|connection| connection.name.as_str())
                .collect();
            let connections = usable(&canonical(&model.model_ref), &offered);
            (!connections.is_empty()).then_some(Target {
                reference: model.model_ref,
                provider: model.provider,
                label: model.label,
                connections,
                model: model.model,
                efforts: model.efforts,
                default_effort: model.effort,
                older: !model.latest_in_family,
            })
        })
        .collect();
    // 一覧に無いモデル (alias にだけ書いた名前など) でも、いま使っている指定は選び直せる。
    for pin in pins {
        let Some(reference) = reference_of(config, pin) else {
            continue;
        };
        if let Some(target) = targets
            .iter_mut()
            .find(|target| canonical(&target.reference) == reference)
        {
            if let Some(effort) = &pin.effort
                && !target.efforts.contains(effort)
            {
                target.efforts.push(effort.clone());
            }
            continue;
        }
        let connections = usable(&reference, &[]);
        if connections.is_empty() {
            continue;
        }
        let mut efforts = effort_choices(config, &reference);
        if let Some(effort) = &pin.effort
            && !efforts.contains(effort)
        {
            efforts.push(effort.clone());
        }
        targets.push(Target {
            provider: reference.split('/').next().unwrap_or_default().to_owned(),
            label: display_label(&pin.model),
            reference,
            connections,
            model: pin.model.clone(),
            efforts,
            default_effort: pin.effort.clone(),
            older: false,
        });
    }
    targets
}

/// 選択を実行先にする。`base` はいまの指定、`main` は元の会話の指定で、同じ組み合わせならその指定に戻る。
pub(super) fn resolve(
    config: &ConfigV2,
    targets: &[Target],
    base: &PinnedRun,
    main: Option<&PinnedRun>,
    choice: &Choice,
) -> Result<PinnedRun, Refusal> {
    let wanted = canonical(&choice.model);
    let same = |pin: &&PinnedRun| {
        pin.effort == choice.effort
            && choice
                .connection
                .as_ref()
                .is_none_or(|name| *name == pin.connection)
            && config
                .connections
                .get(&pin.connection)
                .is_some_and(runs_side_chat)
            && reference_of(config, pin).as_deref() == Some(wanted.as_str())
    };
    if let Some(pin) = [Some(base), main].into_iter().flatten().find(same) {
        return Ok(PinnedRun {
            cwd: base.cwd.clone(),
            place: base.place.clone(),
            ..pin.clone()
        });
    }
    let unavailable = |message: &str| {
        Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "side_model_unavailable",
            message,
        )
    };
    let target = targets
        .iter()
        .find(|target| canonical(&target.reference) == wanted)
        .ok_or_else(|| unavailable("this model is not available to side chat"))?;
    let effort = match &choice.effort {
        Some(effort) if target.efforts.contains(effort) => Some(effort.clone()),
        Some(_) => return Err(unavailable("this model does not offer that effort")),
        None => target.default_effort.clone(),
    };
    // 要求の名前は信用しない。このモデルに挙げた接続だけを使う。
    let connection = match &choice.connection {
        Some(wanted) => target
            .connections
            .iter()
            .find(|offered| offered.name == *wanted)
            .ok_or_else(|| unavailable("this connection does not run this model in side chat"))?,
        None => target.default_connection(),
    };
    // 行の `model` に実際のモデルが残るように、元の alias 名は使わない。
    let alias = adhoc_alias_name(&Combination {
        model: &target.reference,
        effort: effort.as_deref(),
        toolset: None,
        place: &base.place.name(),
        approval: None,
        connection: None,
    });
    Ok(PinnedRun {
        alias,
        connection: connection.name.clone(),
        model: target.model.clone(),
        effort,
        cwd: base.cwd.clone(),
        place: base.place.clone(),
    })
}

/// 画面の選択肢と、いまの指定。
pub(super) fn view(
    config: &ConfigV2,
    targets: &[Target],
    current: &PinnedRun,
    main: Option<&PinnedRun>,
) -> Value {
    let selected = |run: &PinnedRun| {
        let reference = reference_of(config, run)?;
        let listed = targets
            .iter()
            .find(|target| canonical(&target.reference) == reference)
            .map(|target| target.reference.clone());
        Some(json!({
            "model": listed.unwrap_or(reference),
            "effort": run.effort,
            "connection": run.connection,
        }))
    };
    // 名前・認証の種類・使える道具だけを出す。秘密も接続先も出さない。
    let offer = |offered: &Offered| {
        let connection = &config.connections[&offered.name];
        let offers = Offers::of(connection, current.cwd.as_deref());
        json!({
            "name": offered.name,
            "auth": connection.auth.kind(),
            "files": offers.files,
            "web_search": offers.web,
            "disabled": (!offered.allowed).then_some(BLOCKED),
        })
    };
    let options: Vec<_> = targets
        .iter()
        .map(|target| {
            json!({
                "model": target.reference,
                "provider": target.provider,
                "label": target.label,
                "efforts": target.efforts,
                "default_effort": target.default_effort,
                "older": target.older,
                "disabled": (!target.default_connection().allowed).then_some(BLOCKED),
                "connections": target.connections.iter().map(offer).collect::<Vec<_>>(),
                "default_connection": target.default_connection().name,
            })
        })
        .collect();
    json!({
        "current": selected(current),
        "main": main.and_then(selected),
        "options": options,
    })
}
