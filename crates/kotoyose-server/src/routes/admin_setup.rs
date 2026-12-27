//! 初回の案内画面に渡す、この機械の状態。
use super::admin_providers::{binary, binary_available};
use crate::{
    auth::RequireAdmin,
    cli_install::{self, Install},
    error::AppError,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
    http::{StatusCode, request::Parts},
};
use kotoyose_domain::normalize_provider;
use kotoyose_protocol::{OfficialInstaller, bundled_declarations};
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// 案内で扱う CLI。サブスクのログインで使えるものだけ。
const PROVIDERS: [&str; 5] = ["claude", "codex", "cursor", "grok", "antigravity"];

/// この機械で使える公式インストーラー (同梱の宣言から)。無ければ None。
fn official_installer(provider: &str) -> Option<OfficialInstaller> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    bundled_declarations()
        .into_iter()
        .find(|row| normalize_provider(&row.profile_id) == provider)?
        .platforms
        .into_iter()
        .find(|pin| pin.os == std::env::consts::OS && pin.arch == arch)?
        .official_installer
}

/// CLI が入っているかを、実行せずに調べる (版やログインの確認は、接続を作った後に行う)。
pub async fn show(_admin: RequireAdmin, State(state): State<Arc<AppState>>) -> Json<Value> {
    let tools: Map<String, Value> = PROVIDERS
        .into_iter()
        .map(|provider| {
            let install = state.cli_installs.get(provider);
            let row = json!({
                "installed": binary_available(&binary(provider)),
                "install": official_installer(provider).map(|official| official.display_command()),
                "installing": install == Some(Install::Running),
                "install_error": match install {
                    Some(Install::Failed(reason)) => Some(reason),
                    _ => None,
                },
            });
            (provider.to_owned(), row)
        })
        .collect();
    let home = kotoyose_runtime::home::user_home().map(|home| home.to_string_lossy().into_owned());
    Json(json!({"tools": tools, "home": home}))
}

/// 公式インストーラーを裏で始める。進み具合は [`show`] で見る。
pub async fn install(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(provider): Path<String>,
    parts: Parts,
) -> Result<StatusCode, AppError> {
    super::chat::require_admin_csrf(&parts)?;
    let (provider, official) = PROVIDERS
        .into_iter()
        .find(|known| *known == provider)
        .and_then(|known| Some((known, official_installer(known)?)))
        .ok_or_else(|| {
            AppError::new(
                StatusCode::NOT_FOUND,
                "Kotoyose cannot install this tool on this machine.",
            )
        })?;
    let conflict = |message: &str| AppError::new(StatusCode::CONFLICT, message);
    if binary_available(&binary(provider)) {
        return Err(conflict("This tool is already installed."));
    }
    let work = state
        .work
        .enter()
        .map_err(|_| conflict("Kotoyose is about to restart. Try again in a moment."))?;
    let run = cli_install::install(official, move || binary_available(&binary(provider)));
    if !state.cli_installs.start(provider, work, run) {
        return Err(conflict("This tool is already being installed."));
    }
    Ok(StatusCode::ACCEPTED)
}
