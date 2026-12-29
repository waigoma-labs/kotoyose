use std::sync::Arc;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::response::Redirect;
use axum::routing::{MethodRouter, delete, get, post, put};
use tower_http::compression::{
    CompressionLayer,
    predicate::{Predicate, SizeAbove},
};
use tower_http::trace::TraceLayer;

use crate::console;
use crate::routes::{
    admin_api, admin_approval_judge, admin_auto_wake, admin_child_auto, admin_components,
    admin_crud, admin_library, admin_login, admin_mcp, admin_password, admin_providers, admin_push,
    admin_resume, admin_setup, admin_skill_limits, admin_source_inspection, admin_sources,
    admin_sources_settings, admin_storage, admin_title_generation, admin_turn_limit,
    admin_usage_windows, chat, children, declaration_bump, files, files_upload, folders, health,
    host_import, mcp_server, projects, session_settings, sessions, sessions_continue, tags,
};
use crate::state::AppState;

/// 管理 UI、管理 API、外部の読み取り API を一つのルータに束ねる。
pub fn build_router(state: Arc<AppState>) -> Router {
    // 弱い参照を持つので、`Arc::get_mut` で状態を組み立て終えたあと (ここ) で付ける。
    crate::queue::install_release_hook(&state);
    crate::push::install(&state);
    // コマンドの終わりを、表と親の会話の通知へ流す (同じく弱い参照。2 度目以降は何もしない)。
    state.commands.attach(&state);
    Router::new()
        .route("/health", get(health::health))
        .route("/v1/models", get(health::list_models))
        .route("/v1/sessions/export", get(sessions::export_sessions))
        .route("/v1/sessions", get(sessions::list_client_sessions))
        .route(
            "/v1/sessions/{*conversation_key}",
            get(sessions::client_session_detail),
        )
        .route(
            "/admin/login",
            get(console::login_page).post(console::login_submit),
        )
        .route("/admin/login/console.css", get(console::login_css))
        .route("/admin/login/favicon.svg", get(console::login_favicon))
        // ホーム画面への追加に使うファイル。認証なしで配るのはこの 3 経路だけ。
        .route("/admin/manifest.webmanifest", get(console::web_manifest))
        .route("/admin/sw.js", get(console::service_worker))
        .route("/admin/icons/{name}", get(console::app_icon))
        .route("/admin/logout", post(console::logout))
        .route("/admin/session", get(console::session_info))
        // ポートまでのアドレスを開いた人を画面へ送る。
        .route("/", get(|| async { Redirect::temporary("/admin/ui") }))
        .route("/admin/ui", get(console::admin_ui))
        .route(
            "/admin/ui/console/{version}/{*path}",
            get(console::console_asset),
        )
        .route(
            "/admin/sessions/settings",
            admin_session().put(session_settings::put_session_settings),
        )
        .route(
            "/admin/sessions/title",
            admin_session().put(sessions::put_session_title),
        )
        .route("/admin/sessions", get(sessions::list_admin_sessions))
        .route("/admin/session-facets", get(sessions::session_facets))
        .route("/admin/sessions/{*conversation_key}", admin_session())
        .route("/admin/interactions", get(sessions::list_interactions))
        .route(
            "/admin/interactions/{id}",
            get(sessions::interaction_detail),
        )
        .route(
            "/admin/interactions/{id}/events",
            get(sessions::interaction_events),
        )
        .route("/admin/stats", get(sessions::stats))
        .route("/admin/stats/hourly", get(sessions::hourly_stats))
        .route("/admin/config", get(admin_api::get_config))
        .route("/admin/clients", get(admin_api::list_clients))
        .route(
            "/admin/clients/{name}",
            put(admin_api::put_client).delete(admin_api::delete_client),
        )
        .route(
            "/admin/api-keys",
            get(admin_api::list_keys).post(admin_api::create_key),
        )
        .route("/admin/api-keys/{name}/revoke", post(admin_api::revoke_key))
        .route("/admin/api-keys/{name}", delete(admin_api::delete_key))
        .route("/admin/secrets", get(admin_api::list_secrets))
        .route(
            "/admin/secrets/{name}",
            put(admin_api::put_secret).delete(admin_api::delete_secret),
        )
        .route(
            "/admin/provider-declarations",
            get(admin_api::list_declarations).post(admin_api::upload_declaration),
        )
        .route(
            "/admin/provider-declarations/bundled/{id}",
            post(admin_api::offer_bundled),
        )
        .route(
            "/admin/provider-declarations/{id}",
            delete(admin_api::delete_declaration),
        )
        .route("/admin/machine", get(admin_api::machine))
        .route(
            "/admin/password",
            get(admin_password::get).put(admin_password::put),
        )
        .route("/admin/setup", get(admin_setup::show))
        .route(
            "/admin/setup/{provider}/install",
            post(admin_setup::install),
        )
        .route("/admin/push/key", get(admin_push::public_key))
        .route(
            "/admin/push/subscriptions",
            get(admin_push::list).post(admin_push::register),
        )
        .route("/admin/push/subscriptions/{id}", delete(admin_push::remove))
        .route(
            "/admin/push/subscriptions/{id}/test",
            post(admin_push::test),
        )
        .route(
            "/admin/child-updates",
            get(crate::routes::admin_child_updates::view),
        )
        .route(
            "/admin/child-updates/fetch",
            post(crate::routes::admin_child_updates::fetch),
        )
        .route(
            "/admin/child-updates/apply",
            post(children::update_all_apps),
        )
        .route(
            "/admin/host-update",
            get(crate::routes::admin_host_update::view),
        )
        .route(
            "/admin/host-update/check",
            post(crate::routes::admin_host_update::check),
        )
        .route(
            "/admin/host-update/download",
            post(crate::routes::admin_host_update::download),
        )
        .route(
            "/admin/host-update/apply",
            post(crate::routes::admin_host_update::apply),
        )
        .route(
            "/admin/host-update/restart",
            post(crate::routes::admin_host_update::restart),
        )
        .route(
            "/admin/host-update/cancel",
            post(crate::routes::admin_host_update::cancel),
        )
        .route(
            "/v1/mcp",
            post(mcp_server::post)
                .get(mcp_server::method_not_allowed)
                .layer(DefaultBodyLimit::max(
                    kotoyose_protocol::delegation_relay::MAX_BODY,
                )),
        )
        .route(
            "/v1/bridge/anthropic/v1/messages",
            post(crate::claude_bridge::messages).layer(bridge_body_limit()),
        )
        .route(
            "/v1/bridge/anthropic/v1/messages/count_tokens",
            post(crate::claude_bridge::count_tokens).layer(bridge_body_limit()),
        )
        .route(
            "/v1/chat/completions",
            post(chat::client).layer(DefaultBodyLimit::max(CHAT_BODY_LIMIT)),
        )
        .route(
            "/admin/chat/completions",
            post(chat::admin).layer(DefaultBodyLimit::max(CHAT_BODY_LIMIT)),
        )
        .route(
            "/admin/chat/conversation-agents/{*conversation_key}",
            get(crate::routes::chat_agents::conversation),
        )
        .route(
            "/admin/chat/agents",
            get(crate::routes::chat_agents::summary),
        )
        .route(
            "/admin/chat/agents/{task_id}/cancel",
            post(crate::routes::chat_agents::cancel),
        )
        .route(
            "/admin/chat/commands/{key}",
            get(crate::routes::chat_commands::list),
        )
        .route(
            "/admin/chat/commands/{key}/{id}/cancel",
            post(crate::routes::chat_commands::cancel),
        )
        .route(
            "/admin/chat/memo/{key}",
            get(crate::routes::chat_memo::list).post(crate::routes::chat_memo::add),
        )
        .route(
            "/admin/chat/memo/{key}/done",
            axum::routing::delete(crate::routes::chat_memo::clear_done),
        )
        .route(
            "/admin/chat/memo/{key}/{id}",
            axum::routing::patch(crate::routes::chat_memo::patch)
                .delete(crate::routes::chat_memo::remove),
        )
        .route(
            "/admin/chat/poll/{key}",
            get(crate::routes::chat_agents::poll),
        )
        .route(
            "/admin/chat/queue/{key}",
            get(crate::queue::list)
                .post(crate::queue::post)
                .delete(crate::queue::delete_all)
                .layer(DefaultBodyLimit::max(CHAT_BODY_LIMIT)),
        )
        .route(
            "/admin/chat/limit/{key}",
            post(crate::routes::chat_limit::act),
        )
        .route(
            "/admin/chat/queue/{key}/send-now",
            post(crate::queue::send_now),
        )
        .route(
            "/admin/chat/queue/{key}/{id}",
            axum::routing::patch(crate::queue::patch_item)
                .delete(crate::queue::delete_item)
                .layer(DefaultBodyLimit::max(CHAT_BODY_LIMIT)),
        )
        .route(
            "/admin/chat/side/{key}",
            get(crate::routes::chat_side::get)
                .post(crate::routes::chat_side::post)
                .delete(crate::routes::chat_side::delete),
        )
        .route("/admin/chat/attention", get(crate::routes::attention::list))
        .route("/admin/chat/seen", post(crate::routes::attention::seen))
        .route("/admin/chat/turns", get(crate::routes::turns::list))
        .route(
            "/admin/chat/turns/{turn_id}/events",
            get(crate::routes::turns::events),
        )
        .route(
            "/admin/chat/turns/{turn_id}/cancel",
            post(crate::routes::turns::cancel),
        )
        .route(
            "/admin/chat/turns/{turn_id}/steer",
            post(crate::queue::steer).layer(DefaultBodyLimit::max(STEER_BODY_LIMIT)),
        )
        .route(
            "/admin/chat/turns/{turn_id}/steer/{steer_id}",
            axum::routing::delete(crate::queue::delete_steer),
        )
        .route("/v1/chat/approvals/{id}", post(chat::client_approval))
        .route("/admin/chat/approvals/{id}", post(chat::admin_approval))
        .route("/v1/sessions/continue", post(sessions_continue::client))
        .route(
            "/admin/sessions/continue",
            admin_session().post(sessions_continue::admin),
        )
        .route(
            "/admin/sessions/handoff-preview",
            admin_session().post(sessions_continue::preview),
        )
        .route(
            "/admin/session-handoffs/tail",
            get(sessions::admin_handoff_tail),
        )
        .route("/child/ws", get(children::websocket))
        .route("/admin/children", get(children::list))
        .route("/admin/children/enroll", post(children::enroll))
        .route(
            "/admin/children/enrollment",
            get(children::enrollment_defaults).post(children::enable_listener),
        )
        .route("/admin/children/{name}", delete(children::delete))
        .route("/admin/children/{name}/update", post(children::update_app))
        .route(
            "/admin/children/{name}/auto/recreate",
            post(children::recreate_auto),
        )
        .route(
            "/admin/children/{name}/home-folders",
            get(folders::list_child_home),
        )
        .route("/admin/children/{name}/status", post(children::command))
        .route("/admin/children/{name}/collect", post(children::command))
        .route(
            "/admin/children/{name}/push-declarations",
            post(children::command),
        )
        .route("/admin/pools/state", get(admin_crud::pool_state))
        .route("/admin/reload", post(admin_crud::reload))
        .route(
            "/admin/browse",
            get(admin_crud::browse).post(admin_crud::create_folder),
        )
        .route("/admin/imports/run", post(host_import::run))
        .route("/admin/imports/collect", post(host_import::collect))
        .route(
            "/admin/provider-declarations/{id}/bump-version",
            post(declaration_bump::bump),
        )
        .route("/admin/providers/presets", get(admin_providers::presets))
        .route("/admin/connections", get(admin_providers::connections))
        .route(
            "/admin/connections/{name}",
            put(admin_providers::put_connection)
                .post(admin_providers::put_connection)
                .delete(admin_crud::delete_connection),
        )
        .route(
            "/admin/connections/{name}/probe",
            post(admin_providers::probe),
        )
        .route(
            "/admin/connections/{name}/refresh",
            post(admin_providers::probe),
        )
        .route(
            "/admin/connections/{name}/check",
            post(admin_providers::check_connection),
        )
        .route("/admin/connections/{name}/login", post(admin_login::start))
        .route(
            "/admin/connections/{name}/login/{session_id}",
            get(admin_login::get).delete(admin_login::cancel),
        )
        .route(
            "/admin/connections/{name}/login/{session_id}/code",
            post(admin_login::code),
        )
        .route("/admin/connections/refresh", post(admin_providers::refresh))
        .route("/admin/tools", get(admin_providers::tools))
        .route(
            "/admin/settings/skill-limits",
            get(admin_skill_limits::get).put(admin_skill_limits::put),
        )
        .route(
            "/admin/settings/child-auto-connections",
            get(admin_child_auto::get).put(admin_child_auto::put),
        )
        .route(
            "/admin/settings/title-generation",
            get(admin_title_generation::get).put(admin_title_generation::put),
        )
        .route(
            "/admin/settings/approval-judge",
            get(admin_approval_judge::get).put(admin_approval_judge::put),
        )
        .route(
            "/admin/approval-decisions",
            get(admin_approval_judge::decisions),
        )
        .route(
            "/admin/settings/storage",
            get(admin_storage::get).put(admin_storage::put),
        )
        .route(
            "/admin/settings/storage/backup",
            post(admin_storage::backup),
        )
        .route(
            "/admin/settings/auto-wake",
            get(admin_auto_wake::get).put(admin_auto_wake::put),
        )
        .route(
            "/admin/settings/resume-after-restart",
            get(admin_resume::get).put(admin_resume::put),
        )
        .route(
            "/admin/settings/resume-after-limit",
            get(admin_resume::get_limit).put(admin_resume::put_limit),
        )
        .route(
            "/admin/settings/turn-timeout",
            get(admin_turn_limit::get).put(admin_turn_limit::put),
        )
        .route(
            "/admin/settings/sources-github-token",
            get(admin_sources_settings::get).put(admin_sources_settings::put),
        )
        .route(
            "/admin/settings/provider-order",
            put(admin_providers::put_settings),
        )
        .route("/admin/models", get(admin_crud::models))
        .route("/admin/models/refresh", post(crate::model_listing::refresh))
        .route(
            "/admin/models/{model_ref}",
            get(admin_crud::get_model)
                .put(admin_crud::put_model)
                .delete(admin_crud::delete_model),
        )
        .route("/admin/toolsets", get(admin_crud::toolsets))
        .route(
            "/admin/toolsets/{name}",
            put(admin_crud::put_toolset).delete(admin_crud::delete_toolset),
        )
        .route("/admin/components/catalog", get(admin_components::catalog))
        .route("/admin/places", get(admin_crud::places))
        .route(
            "/admin/places/{name}",
            put(admin_crud::put_place).delete(admin_crud::delete_place),
        )
        // 同じ位置のパラメータは `{name}` に揃える (ルータはパラメータ名の衝突を拒否する)。
        .route(
            "/admin/places/{name}/folders",
            get(folders::list).post(folders::create),
        )
        .route("/admin/places/{name}/folders/recent", get(folders::recent))
        .route("/admin/places/{name}/file", get(files::read))
        .route("/admin/files", post(files_upload::create))
        .route(
            "/admin/files/{id}",
            get(files_upload::status).delete(files_upload::remove),
        )
        .route("/admin/files/{id}/content", put(files_upload::chunk))
        .route("/admin/files/{id}/complete", post(files_upload::complete))
        .route("/admin/files/{id}/deliver", post(files_upload::deliver))
        .route("/admin/places/{name}/file/download", get(files::download))
        .route("/admin/places/{name}/file/image", get(files::image))
        .route("/admin/tags", get(tags::list))
        .route("/admin/tags/{kind}/{name}", put(tags::put))
        .route("/admin/projects", get(projects::list))
        .route("/admin/project-order", put(projects::reorder))
        .route(
            "/admin/projects/{name}",
            put(projects::put).delete(projects::delete),
        )
        .route("/admin/aliases", get(admin_crud::aliases))
        .route(
            "/admin/aliases/{name}",
            put(admin_crud::put_alias).delete(admin_crud::delete_alias),
        )
        .route("/admin/pools", get(admin_crud::pools))
        .route(
            "/admin/pools/{name}",
            put(admin_crud::put_pool).delete(admin_crud::delete_pool),
        )
        .route(
            "/admin/sources",
            get(admin_sources::list).post(admin_sources::install),
        )
        .route("/admin/sources/catalog", post(admin_sources::catalog))
        .route("/admin/sources/preview", post(admin_sources::preview))
        .route(
            "/admin/settings/source-inspection",
            get(admin_source_inspection::get).put(admin_source_inspection::put),
        )
        .route(
            "/admin/settings/usage-windows",
            get(admin_usage_windows::get).put(admin_usage_windows::put),
        )
        .route(
            "/admin/settings/usage-windows/{connection}/start",
            post(admin_usage_windows::start),
        )
        .route("/admin/sources/inspect", post(admin_sources::inspect))
        .route("/admin/sources/check", post(admin_sources::check_all))
        .route("/admin/sources/{id}", delete(admin_sources::forget))
        .route("/admin/sources/{id}/update", post(admin_sources::update))
        .route("/admin/sources/{id}/check", post(admin_sources::check))
        .route(
            "/admin/sources/{id}/inspect",
            post(admin_sources::inspect_source),
        )
        .route(
            "/admin/sources/{id}/drafts/{draft}/enable",
            post(admin_sources::enable_draft),
        )
        .route(
            "/admin/sources/{id}/drafts/{draft}",
            delete(admin_sources::discard_draft),
        )
        .route(
            "/admin/mcp-origins/{name}",
            put(admin_sources::put_origin).delete(admin_sources::delete_origin),
        )
        .route("/admin/mcps", get(admin_mcp::list))
        .route(
            "/admin/mcps/status",
            get(crate::routes::mcp_status::overview),
        )
        .route(
            "/admin/mcps/status/refresh",
            post(crate::routes::mcp_status::refresh),
        )
        .route("/admin/mcps/check", post(admin_mcp::check_draft))
        .route("/admin/mcps/{name}/rename", post(admin_mcp::rename))
        .route(
            "/admin/mcps/{name}",
            put(admin_crud::put_mcp).delete(admin_crud::delete_mcp),
        )
        .route("/admin/mcps/{name}/check", post(admin_mcp::check))
        .route(
            "/admin/mcps/{name}/move-secrets",
            post(admin_mcp::move_secrets),
        )
        .route("/admin/prompts", get(admin_library::prompts))
        .route(
            "/admin/prompts/{name}",
            put(admin_library::put_prompt)
                .delete(admin_library::delete_prompt)
                .layer(library_body_limit()),
        )
        .route("/admin/skills", get(admin_library::skills))
        .route(
            "/admin/skills/{name}",
            put(admin_library::put_skill)
                .delete(admin_library::delete_skill)
                .layer(library_body_limit()),
        )
        .route("/admin/library/{kind}", get(admin_library::list))
        .route(
            "/admin/library/{kind}/{name}",
            get(admin_library::get_entry),
        )
        .route(
            "/admin/library/{kind}/{name}/content",
            put(admin_library::put_content).layer(library_body_limit()),
        )
        .route(
            "/admin/library/{kind}/{name}/import",
            post(admin_library::import),
        )
        .route(
            "/admin/library/{kind}/{name}/rename",
            post(admin_library::rename),
        )
        .route(
            "/admin/library/skills/{name}/files/{*path}",
            get(admin_library::get_file)
                .put(admin_library::put_file)
                .delete(admin_library::delete_file)
                .layer(library_body_limit()),
        )
        .layer(TraceLayer::new_for_http())
        // 会話の一覧や履歴の JSON は、圧縮すると数分の 1 になる。流れてくる応答 (SSE) と、すでに圧縮した画面のファイルは触らない。
        .layer(CompressionLayer::new().compress_when(SizeAbove::new(COMPRESS_FROM).and(is_json)))
        .with_state(state)
}

/// 小さな応答は 1 回で届くので、圧縮しても速くならない。
const COMPRESS_FROM: u16 = 1024;

fn is_json(
    _: axum::http::StatusCode,
    _: axum::http::Version,
    headers: &axum::http::HeaderMap,
    _: &axum::http::Extensions,
) -> bool {
    headers
        .get(axum::http::header::CONTENT_TYPE)
        .is_some_and(|kind| kind.as_bytes().starts_with(b"application/json"))
}

/// チャット API の本文上限。base64 の画像 (1 枚 20 MiB まで、最大 20 枚) を載せるため 64 MiB とする。
const CHAT_BODY_LIMIT: usize = 64 * 1024 * 1024;
/// 途中指示は本文だけ (driver が受けるのは 64 KiB まで。それを超える分はキューへ回すので少し余裕を持たせる)。
const STEER_BODY_LIMIT: usize = 1024 * 1024;

/// 上限を 1 バイト超えた本文もハンドラーまで通し、Anthropic 形式の 413 を返せるようにする。
fn bridge_body_limit() -> DefaultBodyLimit {
    DefaultBodyLimit::max(crate::claude_bridge::MAX_BODY + 1)
}

/// Library の本文・ファイルを書く API の本文上限。設定で上げられる 1 ファイルの最大値に合わせる。
/// 実際の上限は設定値で検証し、これは JSON のエスケープ分も含めて受け取れるようにするためのもの。
fn library_body_limit() -> DefaultBodyLimit {
    DefaultBodyLimit::max(2 * kotoyose_domain::SkillLimits::MAX_FILE_BYTES + 64 * 1024)
}

fn admin_session() -> MethodRouter<Arc<AppState>> {
    get(sessions::admin_session_detail).delete(sessions::delete_admin_session)
}
