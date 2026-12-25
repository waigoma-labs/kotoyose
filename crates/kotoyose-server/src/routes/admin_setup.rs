//! 初回の案内画面に渡す、この機械の状態。
use super::admin_providers::{binary, binary_available};
use crate::auth::RequireAdmin;
use axum::Json;
use serde_json::{Map, Value, json};

/// 案内で扱う CLI。サブスクのログインで使えるものだけ。
const PROVIDERS: [&str; 5] = ["claude", "codex", "cursor", "grok", "antigravity"];

/// CLI が入っているかを、実行せずに調べる (版やログインの確認は、接続を作った後に行う)。
pub async fn show(_admin: RequireAdmin) -> Json<Value> {
    let tools: Map<String, Value> = PROVIDERS
        .into_iter()
        .map(|provider| {
            let installed = binary_available(&binary(provider));
            (provider.to_owned(), json!({"installed": installed}))
        })
        .collect();
    let home = std::env::var_os("HOME").map(|home| home.to_string_lossy().into_owned());
    Json(json!({"tools": tools, "home": home}))
}
