use super::chat::require_admin_csrf;
use crate::{
    auth::RequireAdmin, child_address, child_registry::PurgeOutcome, error::AppError,
    settings_file, state::AppState,
};
use axum::{
    Json,
    extract::{
        Path, Query, State,
        ws::{Message, WebSocketUpgrade},
    },
    http::{StatusCode, request::Parts},
    response::Response,
};
use futures_util::{SinkExt, StreamExt};
use kotoyose_protocol::{decode_frame, encode_frame};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{net::Ipv4Addr, sync::Arc, time::Duration};
#[derive(Deserialize)]
pub struct Enrollment {
    name: String,
    address: Option<String>,
}
pub async fn list(_admin: RequireAdmin, State(state): State<Arc<AppState>>) -> Json<Value> {
    let online = state.child_hub.names();
    let (auto_enabled, places) = {
        let config = state.config.read().await;
        (
            crate::child_auto_apply::auto_enabled(&config),
            config.places.clone(),
        )
    };
    let offers = crate::child_remote_update::offers(&state).await;
    let mut children = state.registered_children();
    for name in &online {
        if !children.iter().any(|child| child["name"] == *name) {
            children.push(json!({"name":name}));
        }
    }
    for child in &mut children {
        let connected = child["revoked"] != true
            && child["name"]
                .as_str()
                .is_some_and(|name| online.iter().any(|n| n == name));
        let status = if child["revoked"] == true {
            "revoked"
        } else if connected {
            "online"
        } else if child["last_heartbeat"].is_null() {
            "waiting"
        } else {
            "disconnected"
        };
        child["connected"] = json!(connected);
        child["state"] = json!(status);
        child["status"] = json!(status);
        child["child_state"] = json!(status);
        if connected
            && let Some(info) = child["name"]
                .as_str()
                .and_then(|name| state.child_hub.child_info(name))
        {
            child["info"] = json!({"platform": info.platform, "features": info.features, "providers": info.providers, "workspace_roots": info.workspace_roots});
        }
        if child["revoked"] != true
            && let Some(name) = child["name"].as_str().map(str::to_owned)
        {
            child["update"] = state
                .child_updates
                .view(&name, &offers, std::time::Instant::now());
        }
        // 自動作成の状態。`children.json` の記録のうち、hash は出さない。
        child["auto"] = crate::child_auto_apply::view_for(&state, child, &places, auto_enabled);
        child.as_object_mut().expect("child").remove("cert_pem");
    }
    Json(json!({"children":children}))
}
/// Host ヘッダーのホスト名と、Console を開いているポート。
fn console_authority(parts: &Parts) -> Option<axum::http::uri::Authority> {
    parts
        .headers
        .get(axum::http::header::HOST)?
        .to_str()
        .ok()?
        .parse()
        .ok()
}

const CHILD_PORT: &str = "KOTOYOSE_CHILD_PORT";

fn configured_child_port() -> u16 {
    child_address::child_port(std::env::var("KOTOYOSE_CHILD_PORT").ok().as_deref())
}

/// 住所欄が空のときに登録コードへ入れる Child 接続先。
/// `KOTOYOSE_CHILD_ADDRESS` があればそれを、なければ `<Host ヘッダーのホスト名>:<KOTOYOSE_CHILD_PORT>` を使う。
fn default_address(parts: &Parts) -> String {
    resolve_default_address(
        std::env::var("KOTOYOSE_CHILD_ADDRESS").ok().as_deref(),
        configured_child_port(),
        console_authority(parts).as_ref(),
        &child_address::own_addresses(),
    )
}

fn is_loopback(host: &str) -> bool {
    host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// `KOTOYOSE_CHILD_ADDRESS` が使えない形なら、そのまま返す (画面に出し、発行のときに断る)。
fn resolve_default_address(
    configured: Option<&str>,
    port: u16,
    console: Option<&axum::http::uri::Authority>,
    own: &[(&'static str, Ipv4Addr)],
) -> String {
    if let Some(address) = configured.map(str::trim).filter(|value| !value.is_empty()) {
        let console_port = console.and_then(|authority| authority.port_u16());
        return child_address::normalize(address, port, console_port)
            .unwrap_or_else(|| address.to_owned());
    }
    let host = console.map_or("localhost", |authority| authority.host());
    // この PC で開いた画面の住所 (127.0.0.1) は、ほかの PC からは届かない。
    if is_loopback(host)
        && let Some((_, ip)) = own.first()
    {
        return format!("{ip}:{port}");
    }
    format!("{host}:{port}")
}

/// 登録コードを発行する前に、住所欄が空のときの接続先と Child 用リスナーの有無を返す。
pub async fn enrollment_defaults(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    let configured =
        std::env::var("KOTOYOSE_CHILD_PORT").is_ok_and(|value| !value.trim().is_empty());
    let port = configured_child_port();
    let error = state.child_listener_error.get();
    let waiting = match state.settings_file.as_deref() {
        Some(path) if !configured => {
            settings_file::written(&settings_file::read(path)?, CHILD_PORT)?.is_some()
        }
        _ => false,
    };
    let addresses: Vec<Value> = child_address::own_addresses()
        .into_iter()
        .map(|(kind, ip)| json!({"kind": kind, "address": format!("{ip}:{port}")}))
        .collect();
    Ok(Json(json!({
        "default_address": default_address(&parts),
        "child_port": port,
        "listening": configured && error.is_none(),
        "error": error,
        "addresses": addresses,
        // 画面から受け口を有効にできるか。書いたが、まだ起動し直していないときは `waiting`。
        "can_enable": state.settings_file.is_some(),
        "waiting": waiting,
        "windows": cfg!(windows),
    })))
}

/// 空いているポートを探す範囲。
const PORT_TRIES: u16 = 10;

/// Child の受け口のポートを設定ファイルに書く。効くのは次の起動から。
pub async fn enable_listener(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let path = settings_file::path(
        &state,
        "This Host reads its settings from the environment. Set KOTOYOSE_CHILD_PORT there.",
    )?;
    let port = (child_address::DEFAULT_PORT..child_address::DEFAULT_PORT + PORT_TRIES)
        .find(|port| std::net::TcpListener::bind(("0.0.0.0", *port)).is_ok())
        .ok_or_else(|| {
            AppError::new(
                StatusCode::CONFLICT,
                "No free port was found for children. Set KOTOYOSE_CHILD_PORT in host.env.",
            )
        })?;
    let _writing = settings_file::lock();
    let text = settings_file::read(path)?;
    // 壊れた行があると次の起動で断られるので、書く前に確かめる。
    settings_file::written(&text, CHILD_PORT)?;
    let text = kotoyose_runtime::env_file::with_value(&text, CHILD_PORT, &port.to_string());
    settings_file::replace(path, &text)?;
    tracing::info!(port, "children can connect from the next start");
    Ok(Json(json!({"port": port})))
}
pub async fn enroll(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
    Json(body): Json<Enrollment>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    if !crate::child_registry::valid_name(&body.name) {
        return Err(AppError::new(StatusCode::BAD_REQUEST, "invalid child name"));
    }
    if let Some(registry) = state
        .child_registry
        .read()
        .expect("child registry slot")
        .as_ref()
    {
        let address = body
            .address
            .map(|address| address.trim().to_owned())
            .filter(|address| !address.is_empty())
            .unwrap_or_else(|| default_address(&parts));
        let console_port = console_authority(&parts).and_then(|authority| authority.port_u16());
        let address = child_address::normalize(&address, configured_child_port(), console_port)
            .ok_or_else(|| AppError::new(StatusCode::BAD_REQUEST, child_address::INVALID))?;
        let (code, expires_at) = registry
            .issue(&address, Some(&body.name), Duration::from_secs(300))
            .map_err(|_| {
                AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "enrollment issue failed")
            })?;
        return Ok(Json(
            json!({"code":code,"enrollment_code":code,"expires_in":300,"expires_at":expires_at,"address":address,"fingerprint":registry.host_fingerprint,"installer":crate::child_update_fetch::installer()}),
        ));
    }
    let code = state
        .child_hub
        .issue_enrollment(body.name, Duration::from_secs(300));
    Ok(Json(
        json!({"code":code,"enrollment_code":code,"expires_in":300}),
    ))
}
/// `purge=1`、`purge=true`、`purge=yes` で失効済みの登録を削除する。
#[derive(Deserialize, Default)]
pub struct DeleteQuery {
    purge: Option<String>,
}

pub async fn delete(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Query(query): Query<DeleteQuery>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let purging = matches!(query.purge.as_deref(), Some("1" | "true" | "yes"));
    // 失効済みの Child を消す前に、自動で作った接続と place を片付ける (設定の保存に失敗したら消さない)。
    // 失効 (revoke) では何も消さない。
    let auto_notes = if purging {
        crate::child_auto_apply::purge_child(&state, &name).await?
    } else {
        Vec::new()
    };
    let status = {
        let registry = state.child_registry.read().expect("child registry slot");
        if purging {
            let outcome = registry
                .as_ref()
                .map_or(Ok(PurgeOutcome::NotFound), |registry| {
                    registry.purge_revoked(&name)
                })
                .map_err(|_| {
                    AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "child deletion failed")
                })?;
            match outcome {
                PurgeOutcome::Deleted => "deleted",
                PurgeOutcome::NotRevoked => {
                    return Err(AppError::new(
                        StatusCode::CONFLICT,
                        "revoke child before deleting",
                    ));
                }
                PurgeOutcome::NotFound => {
                    return Err(AppError::new(StatusCode::NOT_FOUND, "child not found"));
                }
            }
        } else {
            if let Some(registry) = registry.as_ref() {
                registry.revoke(&name).map_err(|_| {
                    AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "child revocation failed")
                })?;
            }
            "ok"
        }
    };
    state.child_hub.remove(&name);
    state.child_updates.forget(&name);
    if purging {
        crate::child_auto_apply::forget(&state, &name);
        return Ok(Json(json!({"status":status,"auto_notes":auto_notes})));
    }
    Ok(Json(json!({"status":status})))
}

/// `POST /admin/children/{name}/update` — 今の公開パッケージへの更新を、その Child に頼む。
/// 本文は読まない (何を入れるかは Host の公開だけで決まる)。頼めないときは 409 と `reason`。
pub async fn update_app(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    parts: Parts,
) -> Result<(StatusCode, Json<Value>), AppError> {
    require_admin_csrf(&parts)?;
    if !update_targets(&state).contains(&name) {
        return Err(AppError::new(StatusCode::NOT_FOUND, "child not found"));
    }
    Ok(
        match crate::child_remote_update::start(&state, &name).await {
            Ok(version) => (
                StatusCode::ACCEPTED,
                Json(json!({"status":"requested","version":version})),
            ),
            Err(reason) => (
                StatusCode::CONFLICT,
                Json(json!({"detail":reason.message(),"reason":reason})),
            ),
        },
    )
}

/// `POST /admin/child-updates/apply` — 頼める Child の全部に頼み、残りは理由ごとに返す。
pub async fn update_all_apps(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let mut requested = Vec::new();
    let mut skipped = Vec::new();
    for name in update_targets(&state) {
        match crate::child_remote_update::start(&state, &name).await {
            Ok(version) => requested.push(json!({"name":name,"version":version})),
            Err(reason) => skipped.push(json!({"name":name,"reason":reason})),
        }
    }
    Ok(Json(json!({"requested":requested,"skipped":skipped})))
}

/// 失効していない登録済みの Child と、接続中の Child (名前順)。
fn update_targets(state: &AppState) -> std::collections::BTreeSet<String> {
    let registered = state.registered_children();
    let revoked = |name: &str| {
        registered
            .iter()
            .any(|child| child["name"] == name && child["revoked"] == true)
    };
    registered
        .iter()
        .filter_map(|child| child["name"].as_str().map(str::to_owned))
        .chain(state.child_hub.names())
        .filter(|name| !revoked(name))
        .collect()
}

/// `POST /admin/children/{name}/auto/recreate` — 手で消した接続・place の扱い (dismissed) を外し、
/// `children.json` に保存済みの adapters / workspace_roots で、その場で自動作成をやり直す。
/// Child が未接続でも動く。戻りは `{status, auto}` (`auto` は Children の一覧と同じ形)。
pub async fn recreate_auto(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    parts: Parts,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    let auto = crate::child_auto_apply::recreate_child(&state, &name).await?;
    Ok(Json(json!({"status":"ok","auto":auto})))
}
pub async fn command(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    parts: Parts,
    Json(body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    require_admin_csrf(&parts)?;
    if parts.uri.path().ends_with("/push-declarations") {
        let rows = state.declarations.read().await.clone();
        state
            .child_hub
            .send_provider_catalog(&name, "provider_catalog", &rows)
            .await
            .map_err(|_| AppError::new(StatusCode::SERVICE_UNAVAILABLE, "child unavailable"))?;
        return Ok(Json(json!({"status":"sent"})));
    }
    let kind = match parts.uri.path().rsplit('/').next() {
        Some("status") => "status",
        Some("collect") => "session_collect",
        _ => "provider_declarations",
    };
    if kind == "session_collect" {
        // 範囲指定の収集は、取り込み済みの記録と食い違うので使わない (指紋は全期間の収集だけ)。
        let all_time = body.get("since").is_none_or(Value::is_null);
        let mut body = body;
        if all_time
            && let Some(object) = body.as_object_mut()
            && !object.contains_key("known_files")
        {
            object.insert("known_files".into(), state.host_imports.child_known(&name));
        }
        let (terminal, response) = state
            .child_hub
            .request_control_typed(
                &name,
                kind,
                body,
                Duration::from_secs(120),
                Some("session_collect_cancel"),
            )
            .await
            .map_err(|_| {
                AppError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "child collection unavailable",
                )
            })?;
        if terminal.ends_with("error") {
            return Err(AppError::new(
                StatusCode::BAD_GATEWAY,
                "child collection failed",
            ));
        }
        let (imported, replaced) = ingest_batches(&state, &name, &response).await?;
        if all_time {
            state.host_imports.record_child(&name, &response);
        }
        let batches = response["batches"].as_array().map_or(0, Vec::len);
        let result = response.get("result").unwrap_or(&response);
        return Ok(Json(
            json!({"status":"ok","imported":imported,"replaced":replaced,"batches":batches,"result":result}),
        ));
    }
    let response = state
        .child_hub
        .request_control(&name, kind, body)
        .await
        .map_err(|_| AppError::new(StatusCode::SERVICE_UNAVAILABLE, "child unavailable"))?;
    Ok(Json(response))
}
#[derive(Deserialize)]
pub struct WsQuery {
    code: String,
}
pub async fn websocket(
    State(state): State<Arc<AppState>>,
    Query(query): Query<WsQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, AppError> {
    let name = state
        .child_hub
        .verify_enrollment(&query.code)
        .ok_or_else(|| AppError::new(StatusCode::UNAUTHORIZED, "invalid or expired enrollment"))?;
    Ok(ws.on_upgrade(move |socket| async move {
        let (mut sink,mut source)=socket.split();
        let (tx,mut rx)=tokio::sync::mpsc::channel(64);
        let id=state.child_hub.register_child(&name,tx);
        loop { tokio::select! {
            frame=rx.recv() => { let Some(frame)=frame else {break}; let Ok(bytes)=encode_frame(frame.stream,&frame.kind,&frame.payload) else {break}; if sink.send(Message::Binary(bytes)).await.is_err(){break;} }
            message=source.next() => { match message {
                Some(Ok(Message::Binary(bytes))) => { let Ok(frame)=decode_frame(&bytes) else {break}; if !state.child_hub.is_current(&name,&id) { break; }
                    if state.child_hub.handle_incoming_frame(&name,frame).await.is_err(){break;} }
                Some(Ok(Message::Ping(bytes))) => { if sink.send(Message::Pong(bytes)).await.is_err(){break;} }
                Some(Ok(Message::Pong(_))) => {},
                _ => break,
            } }
        } }
        state.child_hub.disconnect(&name,&id);
    }))
}

async fn ingest_batches(
    state: &AppState,
    child: &str,
    response: &Value,
) -> Result<(usize, usize), AppError> {
    let mut writer = super::host_import::ImportWriter::new(state, Some(child));
    for batch in response["batches"].as_array().into_iter().flatten() {
        // An old child sends no flag: treat it as windowed, so nothing is replaced from a partial view.
        let windowed = batch["windowed"].as_bool().unwrap_or(true);
        // Cursor エディタの会話は、CLI と同じ source_kind (cursor) でも会話キーを分ける。
        let editor = batch["source_kind"] == kotoyose_storage::importer::cursor_editor::SOURCE;
        for item in batch
            .get("turns")
            .or_else(|| batch.get("sessions"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let turn = kotoyose_storage::ImportedTurn::deserialize(item)
                .map_err(|_| AppError::new(StatusCode::BAD_GATEWAY, "invalid collected turn"))?;
            let key_source = if editor {
                kotoyose_storage::importer::cursor_editor::SOURCE
            } else {
                turn.source_kind.as_str()
            };
            let sweep_epoch = turn.source_kind == "cursor" && !editor && !windowed;
            let row = kotoyose_storage::SessionImport {
                key: format!("child:{child}:{key_source}:{}", turn.session_id),
                legacy: false,
                turn,
            };
            writer.push(row, sweep_epoch).await?;
        }
    }
    writer.flush().await?;
    Ok((writer.counts.imported, writer.counts.replaced))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn collected_turns_are_completed_and_duplicates_are_skipped() {
        let state = AppState::new(
            kotoyose_domain::ConfigV2::default(),
            None,
            kotoyose_storage::StoragePool::memory(),
            crate::AdminAuthConfig::new("admin", None),
            None,
        );
        let turn = json!({"source_kind":"claude","session_id":"native","turn_index":0,"prompt":"hello","response":"sk-ant-secret","model":"claude","session_title":"title sk-ant-secret","received_at":"2026-01-01T00:00:00Z","completed_at":"2026-01-01T00:00:01Z","tokens_in":3,"tokens_out":5,"is_subagent":false});
        let response =
            json!({"batches":[{"turns":[turn.clone(),turn.clone()]},{"sessions":[turn]}]});
        assert_eq!(
            ingest_batches(&state, "child", &response).await.unwrap().0,
            1
        );
        assert_eq!(
            ingest_batches(&state, "child", &response).await.unwrap().0,
            0
        );
        let detail = state
            .sessions
            .get_session_detail("child:child:claude:native", None, None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(detail.interactions[0].status, "completed");
        assert_eq!(
            detail.interactions[0].response.as_deref(),
            Some("[REDACTED]")
        );
        assert_eq!(detail.interactions[0].tokens_in, Some(3));
        assert_eq!(
            detail.interactions[0].metadata["session_title"],
            "title [REDACTED]"
        );
        let mut same_prompt = response["batches"][0]["turns"][0].clone();
        same_prompt["received_at"] = json!("2026-01-01T00:01:00Z");
        let mut other_session = same_prompt.clone();
        other_session["session_id"] = json!("other");
        assert_eq!(
            ingest_batches(
                &state,
                "child",
                &json!({"batches":[{"turns":[same_prompt,other_session]}]})
            )
            .await
            .unwrap()
            .0,
            2
        );
    }

    #[test]
    fn child_fingerprints_are_kept_per_child_and_only_for_units_sent_in_full() {
        let imports = crate::routes::host_import::HostImports::default();
        let batch = |hash: &str, nanos: u64, complete: bool| json!({"source_path_hash":hash,"file_mtime_ns":nanos,"file_size":7,"complete":complete,"turns":[]});
        let long = format!("sha256:{}", "ab".repeat(32));
        // 同じ単位が複数 batch に分かれ、最後が不完全 (件数の上限) なら記録しない。
        imports.record_child(
            "c",
            &json!({"batches":[batch(&long, 5, true), batch("sha256:cccccccccccccccc0000", 9, true),
                batch("sha256:dddddddddddddddd0000", 1, true), batch("sha256:dddddddddddddddd0000", 1, false)]}),
        );
        let known = imports.child_known("c");
        assert_eq!(known["abababababababab"], json!([5, 7]));
        assert_eq!(known["cccccccccccccccc"], json!([9, 7]));
        assert!(known.get("dddddddddddddddd").is_none());
        assert_eq!(imports.child_known("other"), json!({}));
        // 古い child (complete を送らない) の batch は記録しない。
        imports.record_child("old", &json!({"batches":[{"source_path_hash":long,"file_mtime_ns":1,"file_size":1,"turns":[]}]}));
        assert_eq!(imports.child_known("old"), json!({}));
        // 変更された単位は新しい指紋で上書きされ、不完全になったら消える。
        imports.record_child("c", &json!({"batches":[batch(&long, 6, true)]}));
        assert_eq!(imports.child_known("c")["abababababababab"], json!([6, 7]));
        imports.record_child("c", &json!({"batches":[batch(&long, 8, false)]}));
        assert!(imports.child_known("c").get("abababababababab").is_none());
    }

    #[tokio::test]
    async fn cursor_editor_batches_get_their_own_keys_and_never_sweep_cli_rows() {
        let state = AppState::new(
            kotoyose_domain::ConfigV2::default(),
            None,
            kotoyose_storage::StoragePool::memory(),
            crate::AdminAuthConfig::new("admin", Some("token".into())),
            None,
        );
        // 同じ id の Cursor CLI の 1970 年の行。エディタの取り込みでは消えない。
        let cli = state
            .sessions
            .record_received(kotoyose_storage::InteractionRecord {
                conversation_key: Some("child:c:cursor:comp".into()),
                source: Some("child:c".into()),
                prompt: "<user_info>old".into(),
                received_at: chrono::DateTime::UNIX_EPOCH,
                ..Default::default()
            })
            .await
            .unwrap();
        let turn = |prompt: &str, subagent: bool| json!({"source_kind":"cursor","session_id":"comp","turn_index":0,"prompt":prompt,"response":"yo","model":"m","session_title":"t","received_at":"2026-11-30T06:48:00Z","completed_at":"2026-11-30T06:48:05Z","tokens_in":null,"tokens_out":null,"is_subagent":subagent});
        let response = json!({"batches":[{"source_kind":"cursor-editor","windowed":false,"turns":[turn("hi", true)]}]});
        assert_eq!(
            ingest_batches(&state, "c", &response).await.unwrap(),
            (1, 0)
        );
        assert!(state.sessions.find_by_id(cli).await.unwrap().is_some());
        let detail = state
            .sessions
            .get_session_detail("child:c:cursor-editor:comp", None, None, None)
            .await
            .unwrap()
            .unwrap();
        let row = &detail.interactions[0];
        assert_eq!(row.provider.as_deref(), Some("cursor"));
        assert_eq!(row.source.as_deref(), Some("child:c"));
        // subagent は Cursor 方針でツール起動として分かれる。
        assert_eq!(row.metadata["import_by_tool"], true);
        assert!(
            state
                .sessions
                .get_session_detail("child:c:cursor:comp", None, None, None)
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            ingest_batches(&state, "c", &response).await.unwrap(),
            (0, 0)
        );
    }

    #[tokio::test]
    async fn child_cursor_turns_replace_only_their_own_epoch_rows() {
        let state = AppState::new(
            kotoyose_domain::ConfigV2::default(),
            None,
            kotoyose_storage::StoragePool::memory(),
            crate::AdminAuthConfig::new("admin", Some("token".into())),
            None,
        );
        let epoch = |key: &'static str, source: &'static str| {
            let state = state.clone();
            async move {
                state
                    .sessions
                    .record_received(kotoyose_storage::InteractionRecord {
                        conversation_key: Some(key.into()),
                        source: Some(source.into()),
                        prompt: "<user_info>old".into(),
                        received_at: chrono::DateTime::UNIX_EPOCH,
                        ..Default::default()
                    })
                    .await
                    .unwrap()
            }
        };
        let old = epoch("child:c:cursor:s", "child:c").await;
        let other_child = epoch("child:c:cursor:s", "child:d").await;
        let other_session = epoch("child:c:cursor:t", "child:c").await;
        let turn = json!({"source_kind":"cursor","session_id":"s","turn_index":0,"prompt":"hi","response":"yo","model":"m","session_title":null,"received_at":"2026-11-30T06:48:00Z","completed_at":"2026-11-30T06:48:00Z","tokens_in":null,"tokens_out":null,"is_subagent":false});
        // A windowed batch, or one from an old child with no flag, must not sweep.
        let mut windowed = json!({"batches":[{"turns":[turn.clone()]}]});
        windowed["batches"][0]["windowed"] = json!(true);
        let mut flagless = json!({"batches":[{"turns":[turn.clone()]}]});
        flagless["batches"][0]["turns"][0]["prompt"] = json!("hello");
        for batch in [&windowed, &flagless] {
            assert_eq!(ingest_batches(&state, "c", batch).await.unwrap(), (1, 0));
            assert!(state.sessions.find_by_id(old).await.unwrap().is_some());
        }
        let mut response = json!({"batches":[{"turns":[turn]}]});
        response["batches"][0]["windowed"] = json!(false);
        response["batches"][0]["turns"][0]["prompt"] = json!("again");
        assert_eq!(
            ingest_batches(&state, "c", &response).await.unwrap(),
            (1, 1)
        );
        assert!(state.sessions.find_by_id(old).await.unwrap().is_none());
        for id in [other_child, other_session] {
            assert!(state.sessions.find_by_id(id).await.unwrap().is_some());
        }
        assert_eq!(
            ingest_batches(&state, "c", &response).await.unwrap(),
            (0, 0)
        );
    }

    #[tokio::test]
    async fn collected_turns_keep_their_launcher_and_own_runs_are_skipped() {
        let state = AppState::new(
            kotoyose_domain::ConfigV2::default(),
            None,
            kotoyose_storage::StoragePool::memory(),
            crate::AdminAuthConfig::new("admin", None),
            None,
        );
        let turn = |session: &str, launcher: Value| json!({"source_kind":"codex","session_id":session,"turn_index":0,"prompt":"hi","response":"yo","model":"m","session_title":null,"received_at":"2026-01-01T00:00:00Z","completed_at":"2026-01-01T00:00:01Z","tokens_in":null,"tokens_out":null,"is_subagent":false,"launcher":launcher});
        let response = json!({"batches":[{"turns":[turn("tool", json!("codex_exec")), turn("own", json!("kotoyose")), turn("plain", Value::Null)]}]});
        assert_eq!(ingest_batches(&state, "c", &response).await.unwrap().0, 2);
        let metadata = |key: &'static str| {
            let state = state.clone();
            async move {
                state
                    .sessions
                    .get_session_detail(key, None, None, None)
                    .await
                    .unwrap()
            }
        };
        let tool = metadata("child:c:codex:tool").await.unwrap();
        assert_eq!(tool.interactions[0].metadata["import_by_tool"], true);
        let plain = metadata("child:c:codex:plain").await.unwrap();
        // launcher が不明なら分類しない (Mine のまま、後で分かれば書き足せる)。
        assert!(
            plain.interactions[0]
                .metadata
                .get("import_by_tool")
                .is_none()
        );
        assert!(metadata("child:c:codex:own").await.is_none());
        // 2 回目は重複で、分類済みの行は変わらない。
        assert_eq!(ingest_batches(&state, "c", &response).await.unwrap().0, 0);
    }

    #[tokio::test]
    async fn earlier_child_rows_are_filed_by_a_later_collect_and_own_copies_leave_mine() {
        let state = AppState::new(
            kotoyose_domain::ConfigV2::default(),
            None,
            kotoyose_storage::StoragePool::memory(),
            crate::AdminAuthConfig::new("admin", None),
            None,
        );
        let turn = |session: &str, prompt: &str, launcher: Value| json!({"source_kind":"codex","session_id":session,"turn_index":0,"prompt":prompt,"response":"yo","model":"m","session_title":null,"received_at":"2026-01-01T00:00:00Z","completed_at":"2026-01-01T00:00:01Z","tokens_in":null,"tokens_out":null,"is_subagent":false,"launcher":launcher});
        // launcher 不明で取り込んだ行 → 後の取り込みで分かれば書き足す。
        let unknown = json!({"batches":[{"turns":[turn("a", "one", Value::Null), turn("k", "one", Value::Null)]}]});
        assert_eq!(ingest_batches(&state, "c", &unknown).await.unwrap().0, 2);
        let known = json!({"batches":[{"turns":[turn("a", "one", json!("codex_exec")), turn("k", "one", json!("kotoyose"))]}]});
        assert_eq!(ingest_batches(&state, "c", &known).await.unwrap().0, 0);
        let row = |key: &'static str| {
            let state = state.clone();
            async move {
                state
                    .sessions
                    .get_session_detail(key, None, None, None)
                    .await
                    .unwrap()
                    .unwrap()
                    .interactions[0]
                    .metadata
                    .clone()
            }
        };
        let a = row("child:c:codex:a").await;
        assert_eq!(
            (a["import_by_tool"].clone(), a["import_launcher"].clone()),
            (json!(true), json!("codex_exec"))
        );
        let k = row("child:c:codex:k").await;
        assert_eq!(
            (k["import_by_tool"].clone(), k["import_launcher"].clone()),
            (json!(true), json!("kotoyose"))
        );
        // 新しい行を足すと、範囲外で重複に当たらなかった過去の行にも書き足す。
        let older = json!({"batches":[{"turns":[turn("b", "old", Value::Null)]}]});
        ingest_batches(&state, "c", &older).await.unwrap();
        let codex_new =
            json!({"batches":[{"turns":[turn("b", "new", json!("codex_python_sdk"))]}]});
        assert_eq!(ingest_batches(&state, "c", &codex_new).await.unwrap().0, 1);
        let detail = state
            .sessions
            .get_session_detail("child:c:codex:b", None, None, None)
            .await
            .unwrap()
            .unwrap();
        assert!(
            detail
                .interactions
                .iter()
                .all(|r| r.metadata["import_by_tool"] == true)
        );
    }
}

#[cfg(test)]
mod default_address_tests {
    use super::resolve_default_address;

    fn resolve(configured: Option<&str>, port: u16, console: Option<&str>) -> String {
        let console = console.map(|value| value.parse().unwrap());
        resolve_default_address(
            configured,
            port,
            console.as_ref(),
            &[("network", "192.168.1.5".parse().unwrap())],
        )
    }

    #[test]
    fn a_console_opened_on_this_machine_offers_an_address_others_can_reach() {
        for console in ["127.0.0.1:8000", "localhost:8000", "[::1]:8000"] {
            assert_eq!(resolve(None, 8443, Some(console)), "192.168.1.5:8443");
        }
        assert_eq!(resolve(None, 8443, Some("10.0.0.2:8000")), "10.0.0.2:8443");
    }

    #[test]
    fn configured_address_wins_over_the_host_header() {
        for (configured, expected) in [
            ("10.0.0.5:9000", "10.0.0.5:9000"),
            ("https://host.tail.ts.net/", "host.tail.ts.net:8443"),
            ("http://console.lan:8000", "console.lan:8443"),
            // 直せないものは、画面で気づけるようにそのまま見せる。
            ("not a host", "not a host"),
        ] {
            assert_eq!(
                resolve(Some(configured), 8443, Some("console.lan:8000")),
                expected
            );
        }
    }

    #[test]
    fn host_header_hostname_gets_the_child_port() {
        assert_eq!(
            resolve(None, 9443, Some("console.lan:8000")),
            "console.lan:9443"
        );
        assert_eq!(
            resolve(Some("  "), 8443, Some("192.168.1.4")),
            "192.168.1.4:8443"
        );
        assert_eq!(resolve(None, 8443, None), "192.168.1.5:8443");
        assert_eq!(
            resolve_default_address(None, 8443, None, &[]),
            "localhost:8443"
        );
    }
}
