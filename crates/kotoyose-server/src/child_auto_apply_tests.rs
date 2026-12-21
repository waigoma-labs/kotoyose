//! 適用の順番 (世代の確認・commit の成否と記録の関係) を確かめる。実際の mTLS を通す確認は `tests/children/child_auto.rs`。
use super::*;
use crate::{AdminAuthConfig, child_mtls};
use axum::http::StatusCode;
use kotoyose_storage::StoragePool;
use std::path::PathBuf;
use tokio::sync::mpsc;

const BASE: &str = "version: 2
connections:
  claude-local: {driver: claude, auth: {kind: subscription}, data_policy: no_training}
";

/// Child `win` を `children.json` に持つ状態。`auto` は保存済みの記録。
fn state_with(
    config_path: Option<PathBuf>,
    auto: Option<Value>,
) -> (Arc<AppState>, tempfile::TempDir) {
    state_full(BASE, config_path, auto, false)
}

/// `config` の設定と、(失効していてもよい) 接続済みの Child `win` を持つ状態。
/// 保存済みの hello は adapters `["claude", "grok-build"]`・roots `["/work"]`。
fn state_full(
    config: &str,
    config_path: Option<PathBuf>,
    auto: Option<Value>,
    revoked: bool,
) -> (Arc<AppState>, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let mut child = json!({"name":"win","fingerprint":"f","cert_pem":"","generation":1,"revoked":revoked,
        "last_heartbeat":"2026-01-01T00:00:00Z","adapters":["claude","grok-build"],"workspace_roots":["/work"]});
    if let Some(auto) = auto {
        child["auto"] = auto;
    }
    std::fs::write(
        home.path().join("children.json"),
        serde_json::to_vec(&json!({"children":[child],"codes":[]})).unwrap(),
    )
    .unwrap();
    let state = AppState::new(
        ConfigV2::from_yaml_str(config).unwrap(),
        config_path,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        None,
    );
    child_mtls::initialize(home.path(), &state).unwrap();
    (state, home)
}

fn connect(state: &AppState) -> (String, mpsc::Receiver<kotoyose_protocol::Frame>) {
    let (tx, rx) = mpsc::channel(8);
    (
        state.child_hub.register_child_with_info("win", tx, None),
        rx,
    )
}

fn strings(items: &[&str]) -> Option<Vec<String>> {
    Some(items.iter().map(|item| (*item).to_owned()).collect())
}

fn saved_auto(state: &AppState) -> Option<Value> {
    registry(state).unwrap().auto("win")
}

/// 設定が変わる hello の例: claude の接続は手で消されている (記録にだけ残る) ので dismissed になり、grok が増える。
fn stale_record() -> Value {
    json!({"connections": {"claude-child-win": {"provider": "claude", "hash": "0"}}})
}

#[tokio::test]
async fn a_failed_commit_leaves_the_record_alone() {
    // 設定を書き込めない場所。commit_config が失敗する。
    let unwritable = PathBuf::from("/nonexistent-kotoyose-dir/config.yml");
    let (state, _home) = state_with(Some(unwritable), Some(stale_record()));
    let (id, _rx) = connect(&state);
    let before = state.config.read().await.clone();
    let result = on_hello(
        &state,
        "win",
        &id,
        strings(&["claude", "grok-build"]),
        vec!["/work".into()],
    )
    .await;
    assert!(result.is_err());
    // 記録は元のまま (dismissed に変えない)。設定も変わらない。
    assert_eq!(saved_auto(&state), Some(stale_record()));
    assert_eq!(*state.config.read().await, before);
    let notes = state.child_auto_notes.lock().unwrap()["win"].clone();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].kind, NoteKind::Rejected);

    // 同じ入力でも commit が通れば、記録も設定も進む (上の確認が空振りではないこと)。
    let (state, _home) = state_with(None, Some(stale_record()));
    let (id, _rx) = connect(&state);
    on_hello(
        &state,
        "win",
        &id,
        strings(&["claude", "grok-build"]),
        vec!["/work".into()],
    )
    .await
    .unwrap();
    let auto = saved_auto(&state).unwrap();
    assert_eq!(auto["dismissed_providers"], json!(["claude"]));
    assert!(auto["connections"]["grok-child-win"].is_object());
    assert!(
        state
            .config
            .read()
            .await
            .connections
            .contains_key("grok-child-win")
    );
}

#[tokio::test]
async fn a_hello_from_a_replaced_connection_is_not_applied() {
    let (state, _home) = state_with(None, None);
    let (old, _old_rx) = connect(&state);
    let (current, _rx) = connect(&state);
    assert!(!state.child_hub.is_current("win", &old));
    let before = state.config.read().await.clone();
    on_hello(
        &state,
        "win",
        &old,
        strings(&["claude"]),
        vec!["/work".into()],
    )
    .await
    .unwrap();
    assert_eq!(*state.config.read().await, before);
    assert_eq!(saved_auto(&state), None);
    assert!(state.child_auto_notes.lock().unwrap().is_empty());

    on_hello(
        &state,
        "win",
        &current,
        strings(&["claude"]),
        vec!["/work".into()],
    )
    .await
    .unwrap();
    assert!(
        state
            .config
            .read()
            .await
            .connections
            .contains_key("claude-child-win")
    );
    assert!(saved_auto(&state).is_some());
}

#[test]
fn hello_inputs_read_adapters_and_roots_like_the_registry_does() {
    let hello = json!({"adapters":["claude","x",1],"workspace_roots":["/old"],"workspace_policy":{"workspace_roots":["/a","/b"]}});
    let (adapters, roots) = hello_inputs(&hello);
    assert_eq!(adapters, strings(&["claude", "x"]));
    assert_eq!(roots, ["/a", "/b"]);
    // policy が無ければ上位の workspace_roots。adapters が無い古い Child は「一覧が分からない」。
    let old = json!({"workspace_roots":["/old"]});
    assert_eq!(hello_inputs(&old), (None, vec!["/old".to_owned()]));
    assert_eq!(hello_inputs(&json!({})), (None, Vec::new()));
}

#[test]
fn the_view_hides_hashes_and_lists_dismissed_and_notes() {
    let auto = json!({
        "connections": {"claude-child-win": {"provider": "claude", "hash": "secret-ish"}},
        "place": {"name": "win", "hash": "h"},
        "dismissed_providers": ["grok"],
        "place_dismissed": false,
    });
    let notes = [Note {
        kind: NoteKind::KeptEdited,
        subject: Some("claude-child-win".into()),
        message: "m".into(),
    }];
    let view = auto_view(Some(&auto), &notes, true);
    assert_eq!(view["enabled"], true);
    assert_eq!(
        view["connections"],
        json!({"claude-child-win": {"provider": "claude"}})
    );
    assert_eq!(view["place"], json!({"name": "win"}));
    assert_eq!(view["dismissed_providers"], json!(["grok"]));
    assert_eq!(view["notes"][0]["kind"], "kept_edited");
    assert!(!view.to_string().contains("hash"));
    // 記録が無い Child。
    let empty = auto_view(None, &[], false);
    assert_eq!(empty["connections"], json!({}));
    assert_eq!(empty["place"], Value::Null);
    assert_eq!(empty["enabled"], false);
}

/// 自動作成が済んだ状態 (接続 `claude-child-win` と place `win`、記録つき) を作る。
/// 設定は `config_path` で保存先を決められる (書き込めない場所にもできる)。
fn made_state(
    config_path: Option<PathBuf>,
    revoked: bool,
) -> (Arc<AppState>, tempfile::TempDir, Value) {
    let plan = reconcile(
        &ConfigV2::from_yaml_str(BASE).unwrap(),
        "win",
        Adapters::Reported(&["claude".to_owned()]),
        &["/work".to_owned()],
        &AutoRecord::default(),
    );
    let auto = serde_json::to_value(&plan.record).unwrap();
    let yaml = plan.config.to_yaml_string().unwrap();
    let (state, home) = state_full(&yaml, config_path, Some(auto.clone()), revoked);
    (state, home, auto)
}

fn unwritable() -> Option<PathBuf> {
    Some(PathBuf::from("/nonexistent-kotoyose-dir/config.yml"))
}

#[tokio::test]
async fn a_failed_commit_during_purge_is_a_500_and_changes_nothing() {
    let (state, _home, auto) = made_state(unwritable(), true);
    let before = state.config.read().await.clone();
    assert!(before.connections.contains_key("claude-child-win"));

    let error = purge_child(&state, "win").await.unwrap_err();
    assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(*state.config.read().await, before);
    assert_eq!(saved_auto(&state), Some(auto.clone()));

    // 管理 API の削除も 500 で、失効済みの Child の記録は残る (直して再実行できる)。
    let app = crate::build_router(state.clone());
    let request = axum::http::Request::builder()
        .method("DELETE")
        .uri("http://localhost/admin/children/win?purge=true")
        .header("authorization", "Basic YWRtaW46dGVzdC1zZWNyZXQ=")
        .header("origin", "http://localhost")
        .header("x-kotoyose-admin", "1")
        .body(axum::body::Body::empty())
        .unwrap();
    let response = tower::ServiceExt::oneshot(app, request).await.unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let kept = registry(&state).unwrap().child("win").expect("child kept");
    assert_eq!(kept["revoked"], true);
    assert_eq!(kept["auto"], auto);
    assert_eq!(*state.config.read().await, before);
}

#[tokio::test]
async fn a_failed_commit_during_recreate_is_a_500_and_keeps_the_record() {
    let (state, _home) = state_full(BASE, unwritable(), Some(stale_record()), false);
    let before = state.config.read().await.clone();
    let error = recreate_child(&state, "win").await.unwrap_err();
    assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(saved_auto(&state), Some(stale_record()));
    assert_eq!(*state.config.read().await, before);
}

#[tokio::test]
async fn recreate_refuses_a_revoked_child_and_a_turned_off_setting() {
    let (state, _home) = state_full(BASE, None, None, true);
    let error = recreate_child(&state, "win").await.unwrap_err();
    assert_eq!(error.status, StatusCode::CONFLICT);
    assert_eq!(error.detail, "child is revoked");

    let (state, _home) = state_full(BASE, None, None, false);
    state
        .config
        .write()
        .await
        .set_child_auto_connections(Some(false));
    let before = state.config.read().await.clone();
    let error = recreate_child(&state, "win").await.unwrap_err();
    assert_eq!(error.status, StatusCode::CONFLICT);
    assert_eq!(error.detail, "child auto connections are turned off");
    assert_eq!(*state.config.read().await, before);
    assert_eq!(saved_auto(&state), None);
}

#[tokio::test]
async fn a_child_that_never_connected_is_treated_as_not_reported() {
    let (state, home) = state_full(BASE, None, None, false);
    // 登録し直した直後の記録: adapters は空の初期値、roots は無く、一度も heartbeat が無い。
    let path = home.path().join("children.json");
    let mut data: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    data["children"][0]["last_heartbeat"] = Value::Null;
    data["children"][0]["adapters"] = json!(["claude"]);
    std::fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
    let state2 = AppState::new(
        ConfigV2::from_yaml_str(BASE).unwrap(),
        None,
        StoragePool::memory(),
        AdminAuthConfig::new("admin", None),
        None,
    );
    child_mtls::initialize(home.path(), &state2).unwrap();
    drop(state);
    recreate_child(&state2, "win").await.unwrap();
    let config = state2.config.read().await;
    // 保存済みの adapters があっても使わない。何も作らず、place も作らない。
    assert_eq!(config.connections.len(), 1);
    assert!(config.places.is_empty());
}

#[tokio::test]
async fn a_failed_record_save_after_a_commit_is_reported_but_the_config_stays_committed() {
    use std::os::unix::fs::PermissionsExt;
    let (state, home) = state_with(None, None);
    let (id, _rx) = connect(&state);
    // children.json の置き場を書き込み禁止にする (rename に失敗する)。
    std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
    let probe = home.path().join("probe");
    if std::fs::write(&probe, b"x").is_ok() {
        // root などで禁止が効かない環境では確かめられない。
        std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let result = on_hello(&state, "win", &id, strings(&["claude"]), vec![]).await;
    std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let error = result.unwrap_err();
    assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(error.detail, "child auto record write failed");
    assert!(
        state
            .config
            .read()
            .await
            .connections
            .contains_key("claude-child-win")
    );
    assert_eq!(saved_auto(&state), None);
    // 書けるようになれば、次の適用で記録が追いつく (既にある接続は重複して作らない)。
    on_hello(&state, "win", &id, strings(&["claude"]), vec![])
        .await
        .unwrap();
    assert_eq!(
        state
            .config
            .read()
            .await
            .connections
            .keys()
            .filter(|name| name.starts_with("claude-child-win"))
            .count(),
        1
    );
}

#[tokio::test]
async fn two_hellos_waiting_on_the_lock_apply_only_the_newer_connection() {
    let (state, _home) = state_with(None, None);
    let (old, _old_rx) = connect(&state);
    let (current, _rx) = connect(&state);
    // 設定のロックを握ったまま、古い世代と新しい世代の hello を並べて待たせる。
    let held = state.config.write().await;
    let spawn = |id: String, adapter: &'static str| {
        let state = state.clone();
        tokio::spawn(async move { on_hello(&state, "win", &id, strings(&[adapter]), vec![]).await })
    };
    let stale = spawn(old, "claude");
    let fresh = spawn(current, "grok-build");
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    drop(held);
    stale.await.unwrap().unwrap();
    fresh.await.unwrap().unwrap();
    let config = state.config.read().await;
    assert!(config.connections.contains_key("grok-child-win"));
    assert!(!config.connections.contains_key("claude-child-win"));
    let recorded = saved_auto(&state).unwrap();
    assert!(recorded["connections"].get("claude-child-win").is_none());
}
