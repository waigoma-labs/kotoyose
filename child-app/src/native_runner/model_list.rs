//! Host からの `model_list`: この Child の CLI にモデル一覧を尋ねる。prompt は送らない。
//!
//! 受け付けるのは Child のポリシーで有効な adapter だけで、それ以外は `unsupported`。
//! CLI は turn と同じ解決 (`official::resolve_native_cli` / `resolve_declaration_command`) で探し、
//! 認証は turn と同じ既定 (subscription、config_dir / home なし) で呼ぶ。
//! 失敗の理由は 3 種類だけで、コマンドライン・環境・標準エラーは Host へ返さない。
use super::{allowed, approved_declaration, emit, official, provider_declaration_id};
use crate::{
    frame::Frame,
    runner::Event,
    state::{Policy, Settings},
};
use anyhow::Result;
use kotoyose_domain::{AuthConfig, CliModel};
use kotoyose_protocol::{
    ModelListEntry, ModelListErrorKind, ModelListErrorPayload, ModelListRequest, ModelListResult,
    model_list_kinds,
};
use kotoyose_runtime::drivers::cli_models::{
    CliListFailure, acp_lists_models, list_acp, list_claude, list_codex,
};
use serde_json::Value;
use std::path::Path;
use tokio::sync::mpsc;

fn classify(failure: CliListFailure) -> ModelListErrorKind {
    match failure {
        CliListFailure::Unavailable => ModelListErrorKind::Unavailable,
        CliListFailure::TimedOut | CliListFailure::Failed => ModelListErrorKind::Failed,
    }
}

fn auth() -> AuthConfig {
    AuthConfig::Subscription {
        config_dir: None,
        home: None,
    }
}

/// `model_list` を処理する。成功は `model_list_result`、失敗は種類だけの `model_list_error`。
pub(super) async fn run(
    sender: &mpsc::Sender<Event>,
    id: u32,
    home: &Path,
    fingerprint: &str,
    policy: &Policy,
    payload: &Value,
) -> Result<()> {
    let error = |kind| {
        Frame::new(
            id,
            model_list_kinds::LIST_ERROR,
            serde_json::json!(ModelListErrorPayload { kind }),
        )
    };
    // 読めない要求は、CLI に触れずに failed で返す。
    let Ok(request) = serde_json::from_value::<ModelListRequest>(payload.clone()) else {
        return emit(sender, error(ModelListErrorKind::Failed)).await;
    };
    let frame = match list(home, fingerprint, policy, &request).await {
        Ok(models) => {
            // 件数と長さを上限に収める (Host も同じ上限で受ける)。
            let result = ModelListResult::bounded(models.into_iter().map(|model| ModelListEntry {
                id: model.id,
                label: model.label,
            }));
            // フレームの上限を超える一覧は、載せきれないので失敗として返す。
            Frame::try_new(
                id,
                model_list_kinds::LIST_RESULT,
                serde_json::to_value(result)?,
            )
            .unwrap_or_else(|_| error(ModelListErrorKind::Failed))
        }
        Err(kind) => error(kind),
    };
    emit(sender, frame).await
}

async fn list(
    home: &Path,
    fingerprint: &str,
    policy: &Policy,
    request: &ModelListRequest,
) -> Result<Vec<CliModel>, ModelListErrorKind> {
    match request.driver.as_str() {
        "claude" | "claude.agent" | "claude.agent-sdk" => {
            allowed(policy, &["claude", "claude.agent", "claude.agent-sdk"])
                .map_err(|_| ModelListErrorKind::Unsupported)?;
            let binary = official::resolve_native_cli(home, "claude", "claude");
            list_claude(&binary.to_string_lossy(), &auth(), false)
                .await
                .map_err(classify)
        }
        "codex" | "codex.app_server" | "codex.app-server" => {
            allowed(policy, &["codex", "codex.app_server", "codex.app-server"])
                .map_err(|_| ModelListErrorKind::Unsupported)?;
            let binary = official::resolve_native_cli(home, "codex", "codex");
            list_codex(&binary.to_string_lossy(), &auth(), false)
                .await
                .map_err(classify)
        }
        "acp" | "cli.acp" => list_acp_provider(home, fingerprint, policy, &request.provider).await,
        _ => Err(ModelListErrorKind::Unsupported),
    }
}

/// ACP 系は宣言 (provider id) で解決する。承認済みの宣言から、turn と同じ CLI の argv を得る。
async fn list_acp_provider(
    home: &Path,
    fingerprint: &str,
    policy: &Policy,
    provider: &str,
) -> Result<Vec<CliModel>, ModelListErrorKind> {
    if !acp_lists_models(provider) {
        return Err(ModelListErrorKind::Unsupported);
    }
    let no_payload = Value::Null;
    let id = provider_declaration_id(home, &no_payload, provider);
    let row = approved_declaration(home, fingerprint, id, None);
    let mut names = vec![id, provider];
    if let Ok(row) = &row {
        names.push(&row.id);
        names.push(&row.profile_id);
        names.extend(row.aliases.iter().map(String::as_str));
    }
    allowed(policy, &names).map_err(|_| ModelListErrorKind::Unsupported)?;
    // 未承認の宣言では何も実行しない。
    let row = row.map_err(|_| ModelListErrorKind::Unavailable)?;
    // turn が拒否する宣言 (隔離つき。一覧は read なので Windows の unrestricted の例外も無い) は一覧でも断る。
    if row.isolation.is_some() || row.acp.is_none() {
        return Err(ModelListErrorKind::Unsupported);
    }
    let settings = Settings::load(home).unwrap_or_default();
    let base = official::resolve_declaration_command(home, &row, &settings)
        .map_err(|_| ModelListErrorKind::Unavailable)?
        .argv;
    #[cfg(windows)]
    let inherited = inherited_env(|key| std::env::var_os(key));
    #[cfg(not(windows))]
    let inherited = Vec::new();
    list_acp(base, auth(), &row.id, false, &inherited)
        .await
        .map_err(classify)
}

/// Windows の ACP の turn が `windows::wrap` で親から引き継ぐ環境のうち、一覧に足すもの。
///
/// 一覧は `wrap` を通さない。`wrap` は turn の `AcpDriver` が `env_clear` で起動する先へ環境を渡すため、
/// 自分自身 (`--native-acp-launch`) を挟んで再起動する仕組みで、`list_acp` は自分で `Command` を組んで
/// 環境を直接足せるので、挟む必要がない。そのかわり `wrap` と同じ中身を渡す:
/// `CLAUDE_CONFIG_DIR` / `CODEX_HOME` / `GROK_HOME` / `CURSOR_CONFIG_DIR` と、`USERPROFILE` で
/// 常に上書きした `HOME` (`acp_data_env`)。
#[cfg(any(windows, test))]
fn inherited_env(
    parent: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Vec<(String, std::ffi::OsString)> {
    let env = [
        "USERPROFILE",
        "CLAUDE_CONFIG_DIR",
        "CODEX_HOME",
        "GROK_HOME",
        "CURSOR_CONFIG_DIR",
    ]
    .into_iter()
    .filter_map(|key| Some((key.into(), parent(key)?)))
    .collect();
    super::windows::acp_data_env(env)
        .into_iter()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value)))
        .collect()
}

#[cfg(test)]
#[path = "model_list_tests.rs"]
mod tests;
