use super::{chat_combo::combo_compose, expand_home, folders::place_roots};
use crate::{auth::RequireAdmin, child_hub::ChildHub, state::AppState};
use axum::{Json, extract::State};
use kotoyose_domain::{
    ApprovalMode, ConfigV2, Cost, Machine, Place, Surface, alias_model_ref,
    approval::{DEFAULT_PRESET, EFFORT_STEPS, PRESETS, ToolClass},
    available_models,
    resolve::model_place_matrix,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

pub async fn catalog(_admin: RequireAdmin, State(state): State<Arc<AppState>>) -> Json<Value> {
    // API のモデル一覧はキャッシュだけを使い、無ければ裏で取りに行く。待たせない。
    crate::agent_listing::sync(&state).await;
    crate::cli_listing::sync(&state).await;
    // 24 時間たった記録を外す。変わらなければ書かない。
    crate::model_unavailable::apply(&state).await;
    let api_models = crate::model_listing::cached_api_models(&state).await;
    let config = state.config.read().await;
    Json(catalog_view(
        &config,
        &state.child_hub,
        &api_models,
        &state.model_listing.agents,
        &state.model_listing.cli,
    ))
}

/// Console のカタログ。`api_models` は provider → API で得たモデル ID (取れていなければ空)。
fn catalog_view(
    config: &ConfigV2,
    hub: &ChildHub,
    api_models: &BTreeMap<String, Vec<String>>,
    agents: &crate::agent_listing::AgentListing,
    cli: &crate::cli_listing::CliListingCache,
) -> Value {
    let presets = PRESETS.map(|preset| {
        json!({
            "id": preset.id, "label": preset.label,
            "ceiling": preset.policy.ceiling, "rules": preset.policy.rules,
        })
    });
    let mut matrix = model_place_matrix(config, api_models);
    // 選択肢 (`models`) には未対応を含めない。Models ページだけが `unsupported_models` で並べる。
    let (supported, unsupported): (Vec<_>, Vec<_>) = available_models(config, api_models)
        .into_iter()
        .partition(|model| model.supported);
    let mut model_json = |model: kotoyose_domain::AvailableModel| {
        let places: BTreeMap<_, _> = matrix
            .remove(&model.model_ref)
            .unwrap_or_default()
            .into_iter()
            .map(|(place, result)| {
                let outcome = match result {
                    Ok(connection) => json!({"connection": connection}),
                    Err(error) => json!({"error": error}),
                };
                (place, outcome)
            })
            .collect();
        let description = config
            .models
            .get(&model.model_ref)
            .and_then(|over| over.description.clone());
        let strengths = config
            .models
            .get(&model.model_ref)
            .and_then(|over| over.strengths.clone());
        json!({
            "model_ref": model.model_ref, "provider": model.provider, "model": model.model,
            "label": model.label, "description": description, "strengths": strengths, "driver": model.driver,
            "effort": model.effort, "efforts": model.efforts, "cost": model.cost,
            "effort_options": model.effort_options,
            "context_window": model.context_window, "sources": model.sources,
            "places": places, "price": model.price, "family": model.family,
            "latest_in_family": model.latest_in_family, "released": model.released,
            "connections": model.connections, "connection_options": model.connection_options,
            "supported": model.supported, "not_offered": model.not_offered, "last_seen": model.last_seen,
            "unavailable": model.unavailable,
        })
    };
    let models: Vec<_> = supported.into_iter().map(&mut model_json).collect();
    let unsupported_models: Vec<_> = unsupported.into_iter().map(&mut model_json).collect();
    let unsupported_refs: std::collections::BTreeSet<_> = unsupported_models
        .iter()
        .filter_map(|model| model["model_ref"].as_str().map(str::to_owned))
        .collect();
    let toolsets: Vec<_> = config
        .toolsets
        .iter()
        .map(|(name, toolset)| {
            json!({
                "name": name, "description": toolset.description, "approval": toolset.approval,
                "prompts": toolset.prompts, "mcps": toolset.mcps, "skills": toolset.skills,
                "delegates": toolset.delegates, "skills_mode": toolset.skills_mode, "team": toolset.team,
            })
        })
        .collect();
    let places: Vec<_> = config
        .places
        .iter()
        .map(|(name, place)| {
            // Host の `~` はここで展開する。Console は roots と Host の絶対パスを文字列で突き合わせるため。
            let (mut cwd, roots) = (place.cwd.clone(), place_roots(place));
            if matches!(place.on, Machine::Host) {
                cwd.iter_mut().for_each(expand_home);
            }
            json!({
                "name": name, "on": place.on, "isolation": place.isolation,
                "description": place.description, "cwd": cwd, "roots": roots, "browse": browse_status(place, hub),
            })
        })
        .collect();
    let aliases: Vec<_> = config
        .aliases
        .iter()
        .map(|(name, alias)| {
            let form = if alias.compose.is_some() {
                "compose"
            } else {
                "flat"
            };
            let connection = config.connections.get(&alias.connection);
            let driver = connection.map(|conn| conn.driver);
            // combo を指す alias は候補ごとに実行先が決まるので、接続・場所の配置は持たない。
            let combo = combo_compose(config, name).map(|compose| &compose.model);
            let mut view = json!({
                "name": name, "form": form, "compose": alias.compose, "driver": driver,
                // Console が作業フォルダを送るかを決める。openai driver は使わない。
                "data_policy": connection.map(|conn| conn.data_policy),
                "uses_workspace": driver.map(|driver| driver != kotoyose_domain::Driver::Openai),
                "workspace_consent": connection.map(kotoyose_domain::resolve::workspace_consent),
                "model": alias.model, "model_ref": alias_model_ref(config, alias), "combo": combo,
                "place": alias.compose.as_ref().map(|compose| &compose.place),
                "placement": combo.is_none().then_some(&alias.place),
                "approval_preset": alias.approval_preset, "description": alias.description,
                "auto_mode": connection.map(|conn| auto_mode(agents, &alias.connection, conn)),
            });
            // 参照先が CLI の一覧から消えたとき。alias は読み込めるが、実行は失敗しうる。
            if alias_model_ref(config, alias)
                .is_some_and(|model_ref| unsupported_refs.contains(&model_ref))
            {
                view["model_warning"] =
                    json!("This model is no longer offered by the provider's CLI.");
            }
            view
        })
        .collect();
    let combos: Vec<_> = config
        .pools
        .iter()
        .map(|(name, pool)| {
            json!({
                "name": name, "description": pool.description,
                "cooldown_seconds": pool.cooldown_seconds, "candidates": pool.candidates,
            })
        })
        .collect();
    json!({
        "presets": presets,
        "default_preset": DEFAULT_PRESET,
        // Console は管理者で、client の上限を持たない。承認のプリセットは全て選べる。
        "allow_full": true,
        // `auto` の承認プリセットに対応するかを接続ごとに示す (`native` / `unsupported`)。
        "auto_mode": config.connections.iter().map(|(name, conn)| (name.clone(), auto_mode(agents, name, conn))).collect::<BTreeMap<_, _>>(),
        // 従来の alias のフォームで選べる Surface と Approval。`ALL` の順に並べる。
        "surfaces": Surface::ALL,
        "approval_modes": ApprovalMode::ALL,
        "costs": Cost::ALL,
        "tool_classes": ToolClass::ALL,
        "effort_steps": EFFORT_STEPS.into_iter().map(|(driver, steps)| {
            (json!(driver).as_str().expect("driver serializes as a string").to_owned(), steps)
        }).collect::<BTreeMap<_, _>>(),
        "models": models,
        "unsupported_models": unsupported_models,
        "model_sources": model_sources(config, hub, cli),
        "toolsets": toolsets,
        "places": places,
        "aliases": aliases,
        "combos": combos,
    })
}

fn auto_mode(
    agents: &crate::agent_listing::AgentListing,
    name: &str,
    connection: &kotoyose_domain::Connection,
) -> kotoyose_domain::approval::AutoMode {
    kotoyose_domain::approval::AutoMode::of(connection.driver, agents.auto_mode(name))
}

fn browse_status(place: &Place, hub: &ChildHub) -> &'static str {
    if place.roots.is_empty() {
        return "none";
    }
    match &place.on {
        Machine::Host => "host",
        Machine::Child(name) => match hub.child_info(name) {
            Some(info) if info.features.iter().any(|feature| feature == "folders/1") => "child",
            Some(_) => "child_unsupported",
            None => "child_offline",
        },
    }
}

/// provider ごとのモデル一覧の出どころ。subscription の CLI で一覧を取れる provider だけを載せる。
/// `host` が false なら、その provider の接続は全て Child にある。
/// `children` は Child 上の接続ごとの取得状態 (`cli_listing::CliListingCache::child_status`)。
/// 未接続・未対応の Child は取りに行かず、取得済みの結果があればそれが使われる。
fn model_sources(
    config: &ConfigV2,
    hub: &ChildHub,
    cli: &crate::cli_listing::CliListingCache,
) -> BTreeMap<String, Value> {
    let mut sources: BTreeMap<String, (bool, Vec<Value>)> = BTreeMap::new();
    for (name, connection) in &config.connections {
        let mut on_host = connection.clone();
        on_host.on = kotoyose_domain::Placement::Local;
        if kotoyose_runtime::drivers::cli_models::lists_models(&on_host) {
            let host = matches!(
                connection.on,
                kotoyose_domain::Placement::Local | kotoyose_domain::Placement::Isolated
            );
            let entry = sources
                .entry(kotoyose_domain::resolve::provider_key(connection).to_owned())
                .or_default();
            entry.0 |= host;
            if let Some(status) = cli.child_status(hub, name, connection) {
                entry.1.push(status);
            }
        }
    }
    sources
        .into_iter()
        .map(|(provider, (host, children))| {
            let listing = config.cli_models.get(&provider);
            let source = kotoyose_domain::cli_models::listing_source(listing);
            (
                provider,
                json!({
                    "source": source, "host": host, "children": children,
                    "fetched_at": listing.and_then(|l| l.fetched_at.clone()),
                    "error": listing.and_then(|l| l.error.clone()),
                    "count": listing.map_or(0, |l| l.current.len()),
                }),
            )
        })
        .collect()
}
