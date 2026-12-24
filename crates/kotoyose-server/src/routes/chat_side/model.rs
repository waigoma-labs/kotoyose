//! サイドチャットで選べるモデルと、選択を実行先に直す規則。要求から受け取るのはモデルと effort だけで、
//! 接続はサーバーが設定から選ぶ。作業フォルダと場所は元の会話のまま。
use super::{Refusal, turn::PinnedRun};
use crate::routes::handoff::source_run;
use axum::http::StatusCode;
use kotoyose_domain::{
    ConfigV2, Connection, Driver, ModelRef, Placement, available_models, display_label,
    handoff_connection_allows,
    resolve::{Combination, adhoc_alias_name, effort_choices, provider_key},
};
use kotoyose_storage::InteractionRecord;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const BLOCKED: &str =
    "Needs your consent to share this conversation, which side chat doesn't ask for.";

/// 要求の `selection`。ほかの項目 (接続・場所・道具など) は読まない。
#[derive(Debug)]
pub(super) struct Choice {
    /// モデル参照 (`<provider>/<model>`)。
    model: String,
    effort: Option<String>,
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
        let effort = match &selection["effort"] {
            Value::Null => Some(None),
            value => value.as_str().map(|effort| Some(effort.to_owned())),
        };
        match (model, effort) {
            (Some(model), Some(effort)) => Ok(Some(Self {
                model: model.into(),
                effort,
            })),
            _ => Err(Refusal::invalid(
                "selection takes a model and an optional effort",
            )),
        }
    }
}

/// 道具を確実に消せる接続 (Host の claude と openai)。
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

/// 選べるモデル 1 件と、選ばれたときに使う接続。
pub(super) struct Target {
    reference: String,
    provider: String,
    label: String,
    connection: String,
    model: String,
    efforts: Vec<String>,
    default_effort: Option<String>,
    older: bool,
    /// 渡る行を、データポリシー上この接続へ渡せるか。
    allowed: bool,
}

/// `pins` (いまの指定と元の会話) の接続を優先して、モデルごとに接続を 1 つ決める。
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
    // 接続の一覧から、使える 1 本を選ぶ。全部断られるなら先頭を残して、理由つきで見せる。
    let pick = |reference: &str, offered: &[&str]| {
        let mut names: Vec<&str> = pins
            .iter()
            .filter(|pin| reference_of(config, pin).as_deref() == Some(reference))
            .map(|pin| pin.connection.as_str())
            .collect();
        names.extend(offered);
        names.retain(|name| config.connections.get(*name).is_some_and(runs_side_chat));
        let chosen = names.iter().find(|name| allowed(name));
        chosen
            .or_else(|| names.first())
            .map(|name| ((*name).to_owned(), chosen.is_some()))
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
            let (connection, allowed) = pick(&canonical(&model.model_ref), &offered)?;
            Some(Target {
                reference: model.model_ref,
                provider: model.provider,
                label: model.label,
                connection,
                model: model.model,
                efforts: model.efforts,
                default_effort: model.effort,
                older: !model.latest_in_family,
                allowed,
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
        let Some((connection, allowed)) = pick(&reference, &[]) else {
            continue;
        };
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
            connection,
            model: pin.model.clone(),
            efforts,
            default_effort: pin.effort.clone(),
            older: false,
            allowed,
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
        connection: target.connection.clone(),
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
        Some(json!({"model": listed.unwrap_or(reference), "effort": run.effort}))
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
                "disabled": (!target.allowed).then_some(BLOCKED),
            })
        })
        .collect();
    json!({
        "current": selected(current),
        "main": main.and_then(selected),
        "options": options,
    })
}
