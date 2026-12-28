//! Kotoyose v2 の HTTP サーバ。
//!
//! 管理コンソール、管理 API、API キーで絞った読み取りを提供する。
//! Runtime と ChildHub を通じたチャット、承認、セッション継続を提供する。

mod admin_sessions;
mod agent_listing;
mod auth;
mod child_address;
pub mod child_auto;
mod child_auto_apply;
mod child_delegation;
pub mod child_hub;
mod child_hub_commands;
mod child_hub_folders;
mod child_hub_skills;
pub mod child_mtls;
pub mod child_registry;
mod child_relay;
mod child_remote_update;
mod child_update;
mod child_update_fetch;
mod claude_bridge;
mod claude_sessions;
mod cli_install;
mod cli_listing;
pub mod commands;
mod console;
pub mod delegation;
pub mod error;
pub mod files;
mod host_mcp_catalog;
mod host_mcp_gateway;
pub mod host_update;
mod key_table;
mod key_usage;
mod library;
mod linked_paths;
mod mcp;
pub mod mcp_bridge;
mod model_listing;
mod model_unavailable;
mod oneshot;
mod openrouter_key;
mod push;
mod queue;
mod router;
mod routes;
mod session_folder;
mod settings_file;
mod sources;
pub mod startup;
mod state;
pub mod storage_choice;
mod title;
pub mod turns;
pub mod usage_windows;
pub mod work_gauge;

/// 委譲など、HTTP を介さない turn の開始口。
pub mod turn_start {
    pub use crate::routes::chat_turn::{
        ChildAdvice, DelegatedFrom, StartFailure, TurnOrigin, TurnStart, start_turn, try_start_turn,
    };
}

pub use auth::AdminAuthConfig;
pub use child_hub::ChildHub;
pub use child_hub_folders::ChildFolderError;
pub use child_hub_skills::ChildSkillError;
pub use console::{console_version, warm_console};
pub use router::build_router;
pub use routes::admin_providers::warm_provider_cache;
pub use routes::health::instance_id;
/// 起動時に 1 度呼ぶ。ACP 接続と subscription CLI のモデル探索を裏で始める (待たない)。
pub async fn warm_agent_models(state: std::sync::Arc<AppState>) {
    state.model_listing.cli.enable();
    agent_listing::sync(&state).await;
    cli_listing::sync(&state).await;
}
/// 待ち受け開始後に 1 度呼ぶ。Child 更新パッケージの取り込みを裏で始める (待たない)。
/// `KOTOYOSE_CHILD_UPDATES_FETCH=off` なら何もしない。
pub fn spawn_child_update_fetch(state: &std::sync::Arc<AppState>) {
    drop(
        state
            .child_update_fetch
            .spawn_auto(state.update_dir.clone()),
    );
}
/// 起動時に 1 度呼ぶ。前の実行が残した添付を片付け、以後は定期的に掃除する。要求を受け付ける前に呼ぶ。
pub async fn start_file_inbox(state: &std::sync::Arc<AppState>) {
    state.files.recover(&state.sessions).await;
    state.files.spawn_sweeper(state.sessions.clone());
}
/// 起動時に 1 度呼ぶ。保存済みの Web Push の購読を数える。
pub async fn start_push(state: &std::sync::Arc<AppState>) {
    state.push.load().await;
}
pub use key_usage::{KeyStatus, KeyUsage};
pub use queue::hold_on_startup as hold_queues_on_startup;
pub use state::{AppState, PoolRuntimeState};

/// 管理ログインのセッションをファイルに残し、前の起動の分を読み戻す。起動の直後、`state` を共有する前に呼ぶ。
/// 呼ばなければメモリだけに持つ。認証なし (`KOTOYOSE_TOKEN` 未設定) ではファイルに触らない。
pub fn persist_admin_sessions(state: &mut std::sync::Arc<AppState>) {
    let state = std::sync::Arc::get_mut(state).expect("AppState is not shared yet");
    if let Some(token) = &state.auth.admin_token {
        state.admin_sessions = std::sync::Arc::new(admin_sessions::AdminSessionStore::persistent(
            token,
            admin_sessions::default_path(),
        ));
    }
}

pub(crate) const ADMIN_OWNER: &str = "admin";
