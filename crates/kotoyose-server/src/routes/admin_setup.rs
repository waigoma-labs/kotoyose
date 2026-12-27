//! 初回の案内画面に渡す、この機械の状態。
use super::admin_providers::{binary, binary_available};
use crate::auth::RequireAdmin;
use axum::Json;
use kotoyose_domain::normalize_provider;
use kotoyose_protocol::bundled_declarations;
use serde_json::{Map, Value, json};

/// 案内で扱う CLI。サブスクのログインで使えるものだけ。
const PROVIDERS: [&str; 5] = ["claude", "codex", "cursor", "grok", "antigravity"];

/// この機械で使える、公式のインストールコマンド (同梱の宣言から)。無ければ None。
fn install_command(provider: &str) -> Option<String> {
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
        .map(|installer| installer.display_command())
}

/// CLI が入っているかを、実行せずに調べる (版やログインの確認は、接続を作った後に行う)。
pub async fn show(_admin: RequireAdmin) -> Json<Value> {
    let tools: Map<String, Value> = PROVIDERS
        .into_iter()
        .map(|provider| {
            let installed = binary_available(&binary(provider));
            (
                provider.to_owned(),
                json!({"installed": installed, "install": install_command(provider)}),
            )
        })
        .collect();
    let home = kotoyose_runtime::home::user_home().map(|home| home.to_string_lossy().into_owned());
    Json(json!({"tools": tools, "home": home}))
}
