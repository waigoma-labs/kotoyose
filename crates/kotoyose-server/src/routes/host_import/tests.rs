//! Host の取り込み (`/admin/imports/collect` と `/admin/imports/run`) の振る舞い。
use crate::{AdminAuthConfig, AppState, build_router};
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
use tower::ServiceExt;

/// 取り込み先の一時ホームを持つ状態とルーター。
struct Harness {
    home: tempfile::TempDir,
    state: Arc<AppState>,
    app: axum::Router,
}

fn state_with_home(home: &Path) -> (Arc<AppState>, axum::Router) {
    let mut state = AppState::new(
        kotoyose_domain::ConfigV2::default(),
        None,
        kotoyose_storage::StoragePool::memory(),
        AdminAuthConfig::new("admin", Some("token".into())),
        None,
    );
    Arc::get_mut(&mut state).unwrap().import_home = Some(home.to_owned());
    let app = build_router(state.clone());
    (state, app)
}

fn harness() -> Harness {
    let home = tempfile::tempdir().unwrap();
    let (state, app) = state_with_home(home.path());
    Harness { home, state, app }
}

fn post(path: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(format!("http://localhost{path}"))
        .header(
            "authorization",
            format!("Basic {}", STANDARD.encode("admin:token")),
        )
        .header("origin", "http://localhost")
        .header("x-kotoyose-admin", "1")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn call(app: &axum::Router, path: &str, body: Value) -> (StatusCode, Value) {
    let response = app.clone().oneshot(post(path, body)).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// 更新時刻を固定したセッションファイルを書く。
fn write_session(path: &Path, session: &str, turns: &[(&str, &str)], seconds: u64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut text = String::new();
    for (prompt, stamp) in turns {
        text.push_str(&json!({"type":"user","sessionId":session,"timestamp":stamp,"message":{"content":prompt}}).to_string());
        text.push('\n');
        text.push_str(&json!({"type":"assistant","timestamp":stamp,"message":{"model":"m","content":[{"type":"text","text":"reply"}]}}).to_string());
        text.push('\n');
    }
    std::fs::write(path, text).unwrap();
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_times(
        std::fs::FileTimes::new()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds)),
    )
    .unwrap();
}

fn claude(h: &Harness, name: &str) -> std::path::PathBuf {
    h.home.path().join(".claude/projects/p").join(name)
}

const T1: &str = "2026-01-01T00:00:00Z";
const T2: &str = "2026-03-01T00:00:00Z";

#[tokio::test]
async fn collecting_twice_imports_once_and_counts_unchanged_files() {
    let h = harness();
    write_session(&claude(&h, "a.jsonl"), "sa", &[("hello", T1)], 100);
    let (status, first) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["imported"], 1);
    assert_eq!(first["files_processed"], 1);
    assert_eq!(first["files_remaining"], 0);
    let (_, second) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(second["imported"], 0);
    assert_eq!(second["files_processed"], 0);
    assert_eq!(second["files_unchanged"], 1);
    let detail = h
        .state
        .sessions
        .get_session_detail("host:claude:sa", None, None, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(detail.interactions[0].source.as_deref(), Some("import"));
    assert_eq!(detail.interactions[0].status, "completed");
}

#[tokio::test]
async fn changed_file_is_read_again_and_only_new_turns_are_stored() {
    let h = harness();
    let path = claude(&h, "a.jsonl");
    write_session(&path, "sa", &[("one", T1)], 100);
    call(&h.app, "/admin/imports/collect", json!({})).await;
    write_session(&path, "sa", &[("one", T1), ("two", T2)], 200);
    let (_, again) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(again["imported"], 1);
    assert_eq!(again["duplicates"], 1);
    assert_eq!(again["files_unchanged"], 0);
}

#[tokio::test]
async fn paging_reduces_files_remaining_to_zero() {
    let h = harness();
    for (index, name) in ["a", "b", "c"].iter().enumerate() {
        write_session(
            &claude(&h, &format!("{name}.jsonl")),
            name,
            &[(name, T1)],
            100 + index as u64,
        );
    }
    let mut remaining = Vec::new();
    let mut imported = 0;
    loop {
        let (status, page) = call(&h.app, "/admin/imports/collect", json!({"max_files":1})).await;
        assert_eq!(status, StatusCode::OK);
        remaining.push(page["files_remaining"].as_u64().unwrap());
        imported += page["imported"].as_u64().unwrap();
        if page["files_remaining"] == 0 {
            break;
        }
    }
    assert_eq!(remaining, vec![2, 1, 0]);
    assert_eq!(imported, 3);
}

#[tokio::test]
async fn since_limits_turns_and_a_wider_range_later_still_reads_the_file() {
    let h = harness();
    write_session(
        &claude(&h, "a.jsonl"),
        "sa",
        &[("old", T1), ("new", T2)],
        1_790_000_000,
    );
    let (_, narrow) = call(
        &h.app,
        "/admin/imports/collect",
        json!({"since":"2026-02-01T00:00:00Z"}),
    )
    .await;
    assert_eq!(narrow["imported"], 1);
    // 狭い範囲で処理したファイルは、全期間の要求では変更なしとして飛ばさない。
    let (_, wide) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(wide["imported"], 1);
    assert_eq!(wide["duplicates"], 1);
    assert_eq!(wide["files_unchanged"], 0);
    let (_, none) = call(
        &h.app,
        "/admin/imports/collect",
        json!({"since":"2999-01-01T00:00:00Z"}),
    )
    .await;
    assert_eq!(none["files_processed"], 0);
}

#[tokio::test]
async fn secrets_are_redacted_before_storing() {
    let h = harness();
    write_session(
        &claude(&h, "a.jsonl"),
        "sa",
        &[("use sk-secret123 now", T1)],
        100,
    );
    call(&h.app, "/admin/imports/collect", json!({})).await;
    let detail = h
        .state
        .sessions
        .get_session_detail("host:claude:sa", None, None, None)
        .await
        .unwrap()
        .unwrap();
    assert!(!detail.interactions[0].prompt.contains("sk-secret123"));
    assert!(detail.interactions[0].prompt.contains("[REDACTED]"));
}

#[tokio::test]
async fn turns_stored_by_the_old_run_endpoint_are_duplicates() {
    let h = harness();
    write_session(&claude(&h, "a.jsonl"), "legacy", &[("hello", T1)], 100);
    let id = h
        .state
        .sessions
        .record_received(kotoyose_storage::InteractionRecord {
            conversation_key: Some("legacy".into()),
            runtime_session_id: Some("legacy".into()),
            source: Some("import".into()),
            prompt: "hello".into(),
            received_at: T1.parse().unwrap(),
            ..Default::default()
        })
        .await
        .unwrap();
    h.state
        .sessions
        .record_completed(id, "reply", None, None)
        .await
        .unwrap();
    let (_, result) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(result["imported"], 0);
    assert_eq!(result["duplicates"], 1);
}

#[tokio::test]
async fn sessions_kotoyose_ran_itself_are_not_imported_again() {
    let h = harness();
    write_session(&claude(&h, "a.jsonl"), "mine", &[("hello", T1)], 100);
    h.state
        .sessions
        .record_received(kotoyose_storage::InteractionRecord {
            conversation_key: Some("console-chat".into()),
            runtime_session_id: Some("mine".into()),
            source: Some("console".into()),
            prompt: "hello".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let (_, result) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(result["imported"], 0);
    assert_eq!(result["skipped_own"], 1);
}

#[tokio::test]
async fn unreadable_file_is_reported_once_and_not_retried() {
    let h = harness();
    let bad = claude(&h, "bad.jsonl");
    std::fs::create_dir_all(bad.parent().unwrap()).unwrap();
    std::fs::write(&bad, "{not json\n").unwrap();
    let (_, first) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(first["errors"].as_array().unwrap().len(), 1);
    let error = &first["errors"][0];
    assert_eq!(error["source"], "claude");
    assert_eq!(error["message"], "could not be read");
    assert!(
        error["file"]
            .as_str()
            .unwrap()
            .starts_with("~/.claude/projects/p/")
    );
    assert!(
        !error["file"]
            .as_str()
            .unwrap()
            .contains(h.home.path().to_str().unwrap())
    );
    let (_, second) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(second["errors"].as_array().unwrap().len(), 0);
    assert_eq!(second["files_unchanged"], 1);
}

#[tokio::test]
async fn a_second_collection_while_one_runs_gets_409() {
    let h = harness();
    let running = h.state.host_imports.running.try_lock().unwrap();
    let (status, body) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "import_in_progress");
    drop(running);
    let (status, _) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn invalid_requests_are_rejected_and_missing_folders_are_skipped() {
    let h = harness();
    let (status, _) = call(
        &h.app,
        "/admin/imports/collect",
        json!({"source_kind":"vim"}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = call(
        &h.app,
        "/admin/imports/collect",
        json!({"since":"yesterday"}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, empty) = call(
        &h.app,
        "/admin/imports/collect",
        json!({"source_kind":"grok"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty["files_processed"], 0);
    assert_eq!(empty["errors"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn running_the_import_on_a_folder_reads_every_session_and_is_idempotent() {
    let h = harness();
    write_session(
        &claude(&h, "a.jsonl"),
        "sa",
        &[("hello sk-secret123", T1)],
        100,
    );
    write_session(&claude(&h, "b.jsonl"), "sb", &[("world", T1)], 101);
    let folder = h.home.path().join(".claude/projects");
    let (status, first) = call(
        &h.app,
        "/admin/imports/run",
        json!({"source_kind":"claude","path":folder}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["imported"], 2);
    assert_eq!(first["files_processed"], 2);
    let detail = h
        .state
        .sessions
        .get_session_detail("host:claude:sa", None, None, None)
        .await
        .unwrap()
        .unwrap();
    assert!(!detail.interactions[0].prompt.contains("sk-secret123"));
    let (_, again) = call(
        &h.app,
        "/admin/imports/run",
        json!({"source_kind":"claude","path":claude(&h, "a.jsonl")}),
    )
    .await;
    assert_eq!(again["imported"], 0);
    assert_eq!(again["duplicates"], 1);
    // 一括収集とも重複しない。
    let (_, collected) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(collected["imported"], 0);
}

#[tokio::test]
async fn run_accepts_cursor_and_grok_session_folders_only() {
    let h = harness();
    let chats = h.home.path().join(".cursor/chats");
    let sessions = h.home.path().join(".grok/sessions");
    std::fs::create_dir_all(&chats).unwrap();
    std::fs::create_dir_all(&sessions).unwrap();
    for (kind, folder) in [("cursor", &chats), ("grok", &sessions)] {
        let (status, body) = call(
            &h.app,
            "/admin/imports/run",
            json!({"source_kind":kind,"path":folder}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{kind}");
        assert_eq!(body["files_processed"], 0);
    }
    // 親のフォルダ (設定や認証情報を含む) は許可しない。
    for parent in [".cursor", ".grok"] {
        let (status, _) = call(
            &h.app,
            "/admin/imports/run",
            json!({"source_kind":"cursor","path":h.home.path().join(parent)}),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{parent}");
    }
    let (status, _) = call(
        &h.app,
        "/admin/imports/run",
        json!({"source_kind":"vim","path":chats}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[cfg(unix)]
#[tokio::test]
async fn a_root_that_cannot_be_scanned_is_reported_as_a_folder_not_a_file() {
    let h = harness();
    let real = h.home.path().join("elsewhere");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::create_dir_all(h.home.path().join(".codex")).unwrap();
    std::os::unix::fs::symlink(&real, h.home.path().join(".codex/sessions")).unwrap();
    let (_, page) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(page["errors"].as_array().unwrap().len(), 0);
    let scan = page["scan_errors"].as_array().unwrap();
    assert_eq!(scan.len(), 1);
    assert_eq!(scan[0]["source"], "codex");
    assert_eq!(scan[0]["file"], "~/.codex/sessions");
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_home_still_collects() {
    let base = tempfile::tempdir().unwrap();
    let real = base.path().join("real");
    let link = base.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    write_session(
        &real.join(".claude/projects/p/a.jsonl"),
        "sa",
        &[("hello", T1)],
        100,
    );
    let (_, app) = state_with_home(&link);
    let (_, page) = call(&app, "/admin/imports/collect", json!({})).await;
    assert_eq!(page["imported"], 1);
    assert_eq!(page["scan_errors"].as_array().unwrap().len(), 0);
}

/// 取り込みが始まった (ロックが取られた) のを見てからリクエストを捨て、取り込みが最後まで走ることを確かめる。
async fn drop_midway_and_check(h: &Harness, path: &str, body: Value) {
    use std::future::Future;
    let mut request = Box::pin(h.app.clone().oneshot(post(path, body)));
    // リクエストが起こされるたびに確かめる。排他を取る前に blocking thread を待つ経路 (`run` のパスの解決)
    // があるので、譲る回数では待てない。
    let started = std::future::poll_fn(|cx| {
        let done = request.as_mut().poll(cx).is_ready();
        assert!(!done, "the request finished before it could be dropped");
        if h.state.host_imports.running.try_lock().is_err() {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(20), started)
        .await
        .expect("the import never started while the request was pending");
    drop(request);
    let mut waited = 0;
    while h.state.host_imports.running.try_lock().is_err() {
        waited += 1;
        assert!(waited < 500, "the import never finished");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let mut stored = 0;
    for index in 0..30 {
        let detail = h
            .state
            .sessions
            .get_session_detail(&format!("host:claude:s{index}"), None, None, None)
            .await
            .unwrap();
        for interaction in detail.iter().flat_map(|d| &d.interactions) {
            assert_eq!(interaction.status, "completed");
            stored += 1;
        }
    }
    assert_eq!(stored, 60, "the dropped request still imported everything");
}

fn many_sessions(h: &Harness) {
    for index in 0..30 {
        write_session(
            &claude(h, &format!("{index}.jsonl")),
            &format!("s{index}"),
            &[("hello", T1), ("again", T2)],
            100 + index,
        );
    }
}

#[tokio::test]
async fn dropping_a_collect_request_does_not_strand_half_written_turns() {
    let h = harness();
    many_sessions(&h);
    drop_midway_and_check(&h, "/admin/imports/collect", json!({"max_files":30})).await;
}

#[tokio::test]
async fn dropping_a_run_request_does_not_strand_half_written_turns() {
    let h = harness();
    many_sessions(&h);
    let folder = h.home.path().join(".claude/projects");
    drop_midway_and_check(
        &h,
        "/admin/imports/run",
        json!({"source_kind":"claude","path":folder}),
    )
    .await;
}

#[tokio::test]
async fn a_session_that_becomes_kotoyoses_own_later_is_skipped_on_the_next_collect() {
    let h = harness();
    let path = claude(&h, "a.jsonl");
    write_session(&path, "sx", &[("one", T1)], 100);
    let (_, first) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(first["imported"], 1);
    // その会話を Kotoyose で続けると、同じ session id の新しいターンは自分の実行になる。
    h.state
        .sessions
        .record_received(kotoyose_storage::InteractionRecord {
            conversation_key: Some("console-chat".into()),
            runtime_session_id: Some("sx".into()),
            source: Some("console".into()),
            prompt: "two".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    write_session(&path, "sx", &[("one", T1), ("two", T2)], 200);
    let (_, second) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(second["imported"], 0);
    assert_eq!(second["skipped_own"], 1);
}

/// Codex のセッションファイル (originator 付き) を書く。
fn write_codex(h: &Harness, name: &str, session: &str, originator: &str) {
    let path = h.home.path().join(".codex/sessions").join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let lines = [
        json!({"type":"session_meta","payload":{"id":session,"originator":originator}}),
        json!({"type":"event_msg","timestamp":T1,"payload":{"type":"user_message","message":"hi"}}),
        json!({"type":"event_msg","timestamp":T1,"payload":{"type":"agent_message","message":"yo"}}),
    ];
    let text: Vec<String> = lines.iter().map(Value::to_string).collect();
    std::fs::write(path, text.join("\n") + "\n").unwrap();
}

async fn metadata_of(h: &Harness, key: &str) -> Value {
    let detail = h
        .state
        .sessions
        .get_session_detail(key, None, None, None)
        .await
        .unwrap()
        .unwrap();
    detail.interactions[0].metadata.clone()
}

#[tokio::test]
async fn sessions_started_by_tools_are_marked_and_counted() {
    let h = harness();
    write_codex(&h, "a.jsonl", "tool", "codex_exec");
    write_codex(&h, "b.jsonl", "human", "codex-tui");
    write_codex(&h, "c.jsonl", "mine", "kotoyose");
    let (_, page) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(page["imported"], 2);
    assert_eq!(page["by_tool"], 1);
    assert_eq!(page["skipped_own"], 1);
    let tool = metadata_of(&h, "host:codex:tool").await;
    assert_eq!(tool["import_by_tool"], true);
    assert_eq!(tool["import_launcher"], "codex_exec");
    assert_eq!(
        metadata_of(&h, "host:codex:human").await["import_by_tool"],
        false
    );
    assert!(
        h.state
            .sessions
            .get_session_detail("host:codex:mine", None, None, None)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_later_collect_files_earlier_imports_that_have_no_classification() {
    let h = harness();
    write_codex(&h, "a.jsonl", "old", "codex_python_sdk");
    // 分類を持たない過去の取り込み行 (本文は同じ)。
    let id = h
        .state
        .sessions
        .record_received(kotoyose_storage::InteractionRecord {
            conversation_key: Some("host:codex:old".into()),
            runtime_session_id: Some("old".into()),
            provider: Some("codex".into()),
            source: Some("import".into()),
            prompt: "hi".into(),
            received_at: T1.parse().unwrap(),
            metadata: json!({"session_title":null}),
            ..Default::default()
        })
        .await
        .unwrap();
    h.state
        .sessions
        .record_completed(id, "yo", None, None)
        .await
        .unwrap();
    let (_, page) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(page["imported"], 0);
    assert_eq!(page["duplicates"], 1);
    assert_eq!(
        page["by_tool"], 0,
        "backfilled rows are not counted as imported"
    );
    let metadata = metadata_of(&h, "host:codex:old").await;
    assert_eq!(metadata["import_by_tool"], true);
    assert_eq!(metadata["import_launcher"], "codex_python_sdk");
}

/// 分類を持たない過去の取り込み行を入れる。
async fn legacy_row(h: &Harness, key: &str, session: &str, prompt: &str) -> i64 {
    let id = h
        .state
        .sessions
        .record_received(kotoyose_storage::InteractionRecord {
            conversation_key: Some(key.into()),
            runtime_session_id: Some(session.into()),
            provider: Some("codex".into()),
            source: Some("import".into()),
            prompt: prompt.into(),
            received_at: "2025-01-01T00:00:00Z".parse().unwrap(),
            ..Default::default()
        })
        .await
        .unwrap();
    h.state
        .sessions
        .record_completed(id, "r", None, None)
        .await
        .unwrap();
    id
}

async fn row_metadata(h: &Harness, id: i64) -> Value {
    h.state
        .sessions
        .find_by_id(id)
        .await
        .unwrap()
        .unwrap()
        .metadata
}

#[tokio::test]
async fn an_unknown_launcher_is_not_stamped_and_a_later_collect_that_knows_it_files_the_row() {
    let h = harness();
    let path = claude(&h, "a.jsonl");
    write_session(&path, "sa", &[("hello", T1)], 100);
    call(&h.app, "/admin/imports/collect", json!({})).await;
    let metadata = metadata_of(&h, "host:claude:sa").await;
    assert!(metadata.get("import_by_tool").is_none());
    assert!(metadata.get("import_launcher").is_none());
    // entrypoint が分かるようになったファイルで再収集する。
    let text = std::fs::read_to_string(&path).unwrap().replace(
        "\"type\":\"user\"",
        "\"entrypoint\":\"sdk-cli\",\"type\":\"user\"",
    );
    std::fs::write(&path, text).unwrap();
    write_touch(&path, 200);
    let (_, page) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(page["imported"], 0);
    assert_eq!(
        metadata_of(&h, "host:claude:sa").await["import_by_tool"],
        true
    );
}

fn write_touch(path: &Path, seconds: u64) {
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_times(
        std::fs::FileTimes::new()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds)),
    )
    .unwrap();
}

#[tokio::test]
async fn a_fresh_insert_also_files_older_rows_of_the_session_that_no_duplicate_reached() {
    let h = harness();
    write_codex(&h, "a.jsonl", "s", "codex_exec");
    // ファイルには無い古いターン (重複に当たらない) と、旧 run のキーの行。
    let old = legacy_row(&h, "host:codex:s", "s", "an older prompt").await;
    let legacy = legacy_row(&h, "s", "s", "another old prompt").await;
    let (_, page) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(page["imported"], 1);
    for id in [old, legacy] {
        assert_eq!(row_metadata(&h, id).await["import_by_tool"], true);
    }
}

#[tokio::test]
async fn old_copies_of_kotoyoses_own_codex_runs_are_filed_out_of_mine() {
    let h = harness();
    write_codex(&h, "c.jsonl", "mine", "kotoyose");
    let copy = legacy_row(&h, "host:codex:mine", "mine", "hi").await;
    let legacy = legacy_row(&h, "mine", "mine", "hi").await;
    let (_, page) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(page["imported"], 0);
    assert_eq!(page["skipped_own"], 1);
    for id in [copy, legacy] {
        let metadata = row_metadata(&h, id).await;
        assert_eq!(metadata["import_by_tool"], true);
        assert_eq!(metadata["import_launcher"], "kotoyose");
    }
}

/// 1 ターンだけの Cursor store.db (時刻はタグから読まれる) を既定のフォルダへ書く。
fn write_cursor(h: &Harness, agent: &str) {
    let dir = h.home.path().join(".cursor/chats/ws").join(agent);
    std::fs::create_dir_all(&dir).unwrap();
    kotoyose_storage::testing::cursor_store(
        &dir,
        json!({"agentId":agent,"createdAt":1_796_021_315_001_i64}),
        &[
            (
                13,
                json!({"role":"user","content":[{"type":"text","text":"<timestamp>Monday, Nov 30, 2026, 3:48 PM (UTC+9)</timestamp>\n<user_query>hi</user_query>"}]}),
            ),
            (
                13,
                json!({"role":"assistant","content":[{"type":"text","text":"yo"}]}),
            ),
        ],
    );
}

async fn epoch_row(h: &Harness, key: &str, source: &str, prompt: &str) -> i64 {
    let id = h
        .state
        .sessions
        .record_received(kotoyose_storage::InteractionRecord {
            conversation_key: Some(key.into()),
            provider: Some("cursor".into()),
            source: Some(source.into()),
            prompt: prompt.into(),
            received_at: chrono::DateTime::UNIX_EPOCH,
            ..Default::default()
        })
        .await
        .unwrap();
    h.state
        .sessions
        .record_completed(id, "r", None, None)
        .await
        .unwrap();
    id
}

#[tokio::test]
async fn collecting_cursor_replaces_the_rows_the_old_parser_dated_1970() {
    let h = harness();
    write_cursor(&h, "agent");
    let old = epoch_row(&h, "host:cursor:agent", "import", "<user_info>junk").await;
    let other_session = epoch_row(&h, "host:cursor:elsewhere", "import", "keep").await;
    let other_source = epoch_row(&h, "host:cursor:agent", "child:x", "keep").await;
    let (_, page) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(
        (page["imported"].clone(), page["replaced"].clone()),
        (json!(1), json!(1))
    );
    assert!(h.state.sessions.find_by_id(old).await.unwrap().is_none());
    for id in [other_session, other_source] {
        assert!(h.state.sessions.find_by_id(id).await.unwrap().is_some());
    }
    let detail = h
        .state
        .sessions
        .get_session_detail("host:cursor:agent", None, None, None)
        .await
        .unwrap()
        .unwrap();
    let imported: Vec<_> = detail
        .interactions
        .iter()
        .filter(|r| r.source.as_deref() == Some("import"))
        .collect();
    assert_eq!(imported.len(), 1);
    assert_eq!(
        imported[0].received_at.to_rfc3339(),
        "2026-11-30T06:48:00+00:00"
    );
    // 2 回目は何も消さず、何も足さない。
    let run = call(
        &h.app,
        "/admin/imports/run",
        json!({"source_kind":"cursor","path":h.home.path().join(".cursor/chats")}),
    )
    .await
    .1;
    assert_eq!(
        (
            run["imported"].clone(),
            run["duplicates"].clone(),
            run["replaced"].clone()
        ),
        (json!(0), json!(1), json!(0))
    );
}

// ---- Cursor エディタ (globalStorage/state.vscdb) ----

const EDITOR_BASE: i64 = 1_796_021_315_000;

fn editor_iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap()
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

/// ホームの `.config/Cursor/User/globalStorage` に、3 つの composer を持つ DB を作る。
/// `old` は一番古い会話、`new` は新しい会話、`sub` は subagent。
fn write_editor(h: &Harness) -> kotoyose_storage::testing::EditorDb {
    let dir = h.home.path().join(".config/Cursor/User/globalStorage");
    std::fs::create_dir_all(&dir).unwrap();
    let db = kotoyose_storage::testing::EditorDb::new(&dir, true);
    for (id, offset, subagent) in [
        ("old", 0, false),
        ("new", 1_000_000, false),
        ("sub", 2_000_000, true),
    ] {
        let created = EDITOR_BASE + offset;
        db.composer(
            id,
            json!({"createdAt":created,"lastUpdatedAt":created+2_000,"name":format!("{id} chat"),
                "modelConfig":{"modelName":"gpt-5.2"},
                "fullConversationHeadersOnly":[{"bubbleId":"u"},{"bubbleId":"a"}]}),
        );
        db.header(id, created, Some(created + 2_000), subagent);
        db.bubble(
            id,
            "u",
            1,
            &format!("question {id}"),
            Some(&editor_iso(created + 1_000)),
            json!({}),
        );
        db.bubble(
            id,
            "a",
            2,
            &format!("answer {id}"),
            Some(&editor_iso(created + 2_000)),
            json!({}),
        );
    }
    db
}

#[tokio::test]
async fn collecting_the_cursor_editor_files_its_chats_under_cursor_and_apart_from_the_cli() {
    let h = harness();
    let _db = write_editor(&h);
    write_cursor(&h, "agent");
    let (status, page) = call(
        &h.app,
        "/admin/imports/collect",
        json!({"source_kind":"cursor-editor"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (
            page["imported"].clone(),
            page["files_processed"].clone(),
            page["by_tool"].clone()
        ),
        (json!(3), json!(3), json!(1))
    );
    assert_eq!(page["scan_errors"], json!([]));
    let detail = h
        .state
        .sessions
        .get_session_detail("host:cursor-editor:new", None, None, None)
        .await
        .unwrap()
        .unwrap();
    let row = &detail.interactions[0];
    assert_eq!(row.provider.as_deref(), Some("cursor"));
    assert_eq!(row.source.as_deref(), Some("import"));
    assert_eq!(row.model, "gpt-5.2");
    assert_eq!(row.prompt, "question new");
    assert_eq!(row.metadata["session_title"], "new chat");
    assert_eq!(row.received_at.timestamp_millis(), EDITOR_BASE + 1_001_000);
    // subagent は Automated に分かれる。
    assert_eq!(
        metadata_of(&h, "host:cursor-editor:sub").await["import_by_tool"],
        true
    );
    assert_eq!(
        metadata_of(&h, "host:cursor-editor:new").await["is_subagent"],
        false
    );
    // CLI のキーとは混ざらない (CLI は別に取り込む)。
    assert!(
        h.state
            .sessions
            .get_session_detail("host:cursor:old", None, None, None)
            .await
            .unwrap()
            .is_none()
    );
    let (_, cli) = call(
        &h.app,
        "/admin/imports/collect",
        json!({"source_kind":"cursor"}),
    )
    .await;
    assert_eq!(cli["imported"], 1);
    assert_eq!(cli["files_processed"], 1);
}

#[tokio::test]
async fn an_unchanged_composer_is_not_read_again_and_a_changed_one_adds_only_new_turns() {
    let h = harness();
    let db = write_editor(&h);
    let body = json!({"source_kind":"cursor-editor"});
    call(&h.app, "/admin/imports/collect", body.clone()).await;
    // 本文を書き換えても、更新時刻と bubble の数が同じなら読み直さない (指紋は composer 単位)。
    db.conn
        .execute(
            "UPDATE cursorDiskKV SET value=?1 WHERE key='bubbleId:old:u'",
            [
                json!({"type":1,"text":"REWRITTEN","createdAt":editor_iso(EDITOR_BASE + 1_000)})
                    .to_string()
                    .into_bytes(),
            ],
        )
        .unwrap();
    let (_, same) = call(&h.app, "/admin/imports/collect", body.clone()).await;
    assert_eq!(
        (
            same["files_processed"].clone(),
            same["files_unchanged"].clone()
        ),
        (json!(0), json!(3))
    );
    assert_eq!(same["imported"], 0);
    // 新しいターンと更新時刻を書いた composer だけが読み直される。
    let created = EDITOR_BASE + 1_000_000;
    db.bubble(
        "new",
        "u2",
        1,
        "follow up",
        Some(&editor_iso(created + 3_000)),
        json!({}),
    );
    db.bubble(
        "new",
        "a2",
        2,
        "follow answer",
        Some(&editor_iso(created + 4_000)),
        json!({}),
    );
    db.conn
        .execute(
            "UPDATE cursorDiskKV SET value=?1 WHERE key='composerData:new'",
            [json!({"createdAt":created,"lastUpdatedAt":created+4_000,
                "fullConversationHeadersOnly":[{"bubbleId":"u"},{"bubbleId":"a"},{"bubbleId":"u2"},{"bubbleId":"a2"}]})
            .to_string().into_bytes()],
        )
        .unwrap();
    db.conn
        .execute(
            "UPDATE composerHeaders SET lastUpdatedAt=?1 WHERE composerId='new'",
            [created + 4_000],
        )
        .unwrap();
    let (_, again) = call(&h.app, "/admin/imports/collect", body).await;
    assert_eq!(
        (
            again["files_processed"].clone(),
            again["files_unchanged"].clone()
        ),
        (json!(1), json!(2))
    );
    assert_eq!(
        (again["imported"].clone(), again["duplicates"].clone()),
        (json!(1), json!(1))
    );
}

#[tokio::test]
async fn composers_are_paged_by_max_files_newest_first() {
    let h = harness();
    let _db = write_editor(&h);
    let mut remaining = vec![];
    let mut order = vec![];
    for _ in 0..3 {
        let (_, page) = call(
            &h.app,
            "/admin/imports/collect",
            json!({"source_kind":"cursor-editor","max_files":1}),
        )
        .await;
        remaining.push(page["files_remaining"].as_u64().unwrap());
        for id in ["sub", "new", "old"] {
            if !order.contains(&id)
                && h.state
                    .sessions
                    .get_session_detail(&format!("host:cursor-editor:{id}"), None, None, None)
                    .await
                    .unwrap()
                    .is_some()
            {
                order.push(id);
            }
        }
    }
    assert_eq!(remaining, vec![2, 1, 0]);
    assert_eq!(order, vec!["sub", "new", "old"]);
}

#[tokio::test]
async fn since_skips_older_composers_without_reading_them() {
    let h = harness();
    let _db = write_editor(&h);
    let since = editor_iso(EDITOR_BASE + 500_000);
    let (_, page) = call(
        &h.app,
        "/admin/imports/collect",
        json!({"source_kind":"cursor-editor","since":since}),
    )
    .await;
    assert_eq!(
        (page["files_processed"].clone(), page["imported"].clone()),
        (json!(2), json!(2))
    );
    assert!(
        h.state
            .sessions
            .get_session_detail("host:cursor-editor:old", None, None, None)
            .await
            .unwrap()
            .is_none()
    );
    // 広い範囲で続けると、old だけが残っていて読まれる。
    let (_, wide) = call(
        &h.app,
        "/admin/imports/collect",
        json!({"source_kind":"cursor-editor"}),
    )
    .await;
    assert_eq!(
        (wide["files_processed"].clone(), wide["imported"].clone()),
        (json!(3), json!(1))
    );
}

#[tokio::test]
async fn a_missing_editor_database_adds_nothing_and_all_includes_the_editor() {
    let h = harness();
    let (status, page) = call(
        &h.app,
        "/admin/imports/collect",
        json!({"source_kind":"cursor-editor"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (
            page["files_processed"].clone(),
            page["scan_errors"].clone(),
            page["errors"].clone()
        ),
        (json!(0), json!([]), json!([]))
    );
    let _db = write_editor(&h);
    let (_, all) = call(&h.app, "/admin/imports/collect", json!({})).await;
    assert_eq!(all["imported"], 3);
    // フォルダ指定の取り込みは Cursor エディタを受け付けない。
    let (status, _) = call(
        &h.app,
        "/admin/imports/run",
        json!({"source_kind":"cursor-editor","path":h.home.path().join(".config")}),
    )
    .await;
    assert_ne!(status, StatusCode::OK);
}

#[tokio::test]
async fn an_unreadable_editor_database_is_reported_as_a_scan_error() {
    let h = harness();
    let dir = h.home.path().join(".config/Cursor/User/globalStorage");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("state.vscdb"),
        b"definitely not a sqlite database file",
    )
    .unwrap();
    let (status, page) = call(
        &h.app,
        "/admin/imports/collect",
        json!({"source_kind":"cursor-editor"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["scan_errors"][0]["source"], "cursor-editor");
    assert_eq!(
        page["scan_errors"][0]["file"],
        "~/.config/Cursor/User/globalStorage/state.vscdb"
    );
}

fn editor_chat(db: &kotoyose_storage::testing::EditorDb, id: &str, updated: i64, data: Value) {
    let mut data = data;
    data["createdAt"] = json!(updated - 2_000);
    data["lastUpdatedAt"] = json!(updated);
    db.composer(id, data);
    db.header(id, updated - 2_000, Some(updated), false);
    db.bubble(
        id,
        "u",
        1,
        &format!("q {id}"),
        Some(&editor_iso(updated - 1_000)),
        json!({}),
    );
}

#[tokio::test]
async fn composers_still_being_written_are_left_unread_unremembered_and_counted_as_remaining() {
    let h = harness();
    let db = write_editor(&h);
    let now = chrono::Utc::now().timestamp_millis();
    // 10 秒前に更新 (窓の中)、古いが header が生成中、古いが composerData が生成中。
    editor_chat(&db, "fresh", now - 10_000, json!({}));
    editor_chat(&db, "gen-header", EDITOR_BASE, json!({}));
    db.header_value("gen-header", &json!({"status":"generating"}));
    editor_chat(&db, "gen-data", EDITOR_BASE, json!({"status":"generating"}));
    let body = json!({"source_kind":"cursor-editor"});
    let (_, page) = call(&h.app, "/admin/imports/collect", body.clone()).await;
    // 落ち着いた 3 つだけが読まれ、3 つは残りとして数える。
    assert_eq!(
        (
            page["files_processed"].clone(),
            page["imported"].clone(),
            page["files_remaining"].clone()
        ),
        (json!(3), json!(3), json!(3))
    );
    for id in ["fresh", "gen-header", "gen-data"] {
        assert!(
            h.state
                .sessions
                .get_session_detail(&format!("host:cursor-editor:{id}"), None, None, None)
                .await
                .unwrap()
                .is_none(),
            "{id}"
        );
    }
    // 記録されていないので、次の収集でも同じく残りとして数える。
    let (_, again) = call(&h.app, "/admin/imports/collect", body.clone()).await;
    assert_eq!(
        (
            again["files_processed"].clone(),
            again["files_unchanged"].clone(),
            again["files_remaining"].clone()
        ),
        (json!(0), json!(3), json!(3))
    );
    // 生成が終わった (status が completed) composer は、次に読まれる。
    db.conn
        .execute(
            "UPDATE cursorDiskKV SET value=?1 WHERE key='composerData:gen-data'",
            [json!({"createdAt":EDITOR_BASE-2_000,"lastUpdatedAt":EDITOR_BASE+1,"status":"completed"}).to_string().into_bytes()],
        )
        .unwrap();
    db.conn
        .execute(
            "UPDATE composerHeaders SET lastUpdatedAt=?1 WHERE composerId='gen-data'",
            [EDITOR_BASE + 1],
        )
        .unwrap();
    let (_, done) = call(&h.app, "/admin/imports/collect", body).await;
    assert_eq!(
        (
            done["files_processed"].clone(),
            done["files_remaining"].clone()
        ),
        (json!(1), json!(2))
    );
}

#[tokio::test]
async fn a_composer_that_fails_to_parse_is_not_remembered_and_is_retried() {
    let h = harness();
    let db = write_editor(&h);
    editor_chat(&db, "broken", EDITOR_BASE, json!({}));
    db.conn
        .execute(
            "UPDATE cursorDiskKV SET value=?1 WHERE key='composerData:broken'",
            [b"{ not json".to_vec()],
        )
        .unwrap();
    let body = json!({"source_kind":"cursor-editor"});
    let (_, first) = call(&h.app, "/admin/imports/collect", body.clone()).await;
    assert_eq!(first["errors"].as_array().unwrap().len(), 1);
    assert_eq!(first["imported"], 3);
    let (_, second) = call(&h.app, "/admin/imports/collect", body.clone()).await;
    // 読めた 3 つは変更なし。失敗した 1 つだけがもう一度読まれる。
    assert_eq!(
        (
            second["files_processed"].clone(),
            second["files_unchanged"].clone(),
            second["errors"].as_array().unwrap().len()
        ),
        (json!(1), json!(3), 1)
    );
    // 直ったら取り込まれる。
    db.conn
        .execute(
            "UPDATE cursorDiskKV SET value=?1 WHERE key='composerData:broken'",
            [json!({"createdAt":EDITOR_BASE-2_000})
                .to_string()
                .into_bytes()],
        )
        .unwrap();
    let (_, fixed) = call(&h.app, "/admin/imports/collect", body).await;
    assert_eq!(
        (fixed["imported"].clone(), fixed["errors"].clone()),
        (json!(1), json!([]))
    );
}

#[tokio::test]
async fn a_composer_deferred_on_its_status_does_not_use_a_page_slot() {
    let h = harness();
    let db = write_editor(&h);
    // 一番新しい `sub` は composerData の status が生成中。
    db.conn
        .execute(
            "UPDATE cursorDiskKV SET value=?1 WHERE key='composerData:sub'",
            [json!({"createdAt":EDITOR_BASE+2_000_000,"lastUpdatedAt":EDITOR_BASE+2_002_000,"status":"generating"}).to_string().into_bytes()],
        )
        .unwrap();
    let body = json!({"source_kind":"cursor-editor","max_files":1});
    let (_, page) = call(&h.app, "/admin/imports/collect", body).await;
    // 1 件分の枠は、生成中の sub ではなく次の new に使われる。残りは sub (生成中) と old。
    assert_eq!(
        (page["files_processed"].clone(), page["imported"].clone()),
        (json!(1), json!(1))
    );
    assert_eq!(page["files_remaining"], 2);
    assert!(
        h.state
            .sessions
            .get_session_detail("host:cursor-editor:new", None, None, None)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn import_batches_preserve_duplicate_priority_and_backfill_within_the_batch() {
    use kotoyose_storage::{ImportedTurn, SessionImport, StoragePool};
    let mut pools = vec![StoragePool::memory()];
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        pools.push(StoragePool::connect(Some(&url)).await.unwrap());
    }
    for pool in pools {
        let state = AppState::new(
            Default::default(),
            None,
            pool,
            AdminAuthConfig::new("admin", None),
            None,
        );
        let legacy = format!("import-test-{}", uuid::Uuid::new_v4());
        let key = format!("host:codex:{legacy}");
        let stamp = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let row = |index: usize, tool: bool| SessionImport {
            key: key.clone(),
            legacy: true,
            turn: ImportedTurn {
                session_id: legacy.clone(),
                source_kind: "codex".into(),
                launcher: tool.then(|| "codex_exec".to_owned()),
                turn_index: index,
                received_at: stamp + chrono::Duration::seconds(index as i64),
                completed_at: stamp + chrono::Duration::seconds(index as i64 + 1),
                prompt: format!("質問 {index}"),
                response: "回答".into(),
                model: "model".into(),
                is_subagent: false,
                session_title: None,
                tokens_in: Some(3),
                tokens_out: Some(5),
            },
        };
        let mut old = row(2, false);
        old.key.clone_from(&legacy);
        state
            .sessions
            .record_imports("import", vec![old])
            .await
            .unwrap();
        let mut writer = super::ImportWriter::new(&state, None);
        writer.push(row(0, false), false).await.unwrap();
        writer.push(row(0, true), false).await.unwrap();
        for i in 1..70 {
            writer.push(row(i, true), false).await.unwrap();
        }
        writer.push(row(0, true), false).await.unwrap();
        writer.flush().await.unwrap();
        assert_eq!(writer.counts.imported, 69);
        assert_eq!(writer.counts.duplicates, 3);
        let detail = state
            .sessions
            .get_session_detail(&key, None, None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(detail.interactions.len(), 69);
        let first = &detail.interactions[0];
        assert_eq!(first.prompt, "質問 0");
        assert_eq!(first.prompt_chars, 4);
        assert_eq!(first.response_chars, Some(2));
        assert_eq!(first.tokens_out, Some(5));
        assert_eq!(first.status, "completed");
        assert_eq!(first.metadata["import_by_tool"], true);
        assert!(first.completed_at.is_some());
        let probes = [row(2, false), row(0, false), row(100, false)];
        assert_eq!(
            state.sessions.import_matches(&probes).await.unwrap(),
            [Some(legacy.clone()), Some(key.clone()), None]
        );
        state
            .sessions
            .record_imports("import", vec![row(2, true)])
            .await
            .unwrap();
        assert_eq!(
            state.sessions.import_matches(&probes).await.unwrap()[0].as_deref(),
            Some(key.as_str())
        );
        state.sessions.delete_session(&key).await.unwrap();
        state.sessions.delete_session(&legacy).await.unwrap();
        assert_eq!(
            state.sessions.import_matches(&probes).await.unwrap(),
            [None, None, None]
        );
    }
}
