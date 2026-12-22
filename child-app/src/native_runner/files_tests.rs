//! Child のファイル読み取り。roots の交差の外は、Host が許しても読まない。
use super::{super::protected::Protected, run};
use crate::{
    frame::{Frame, Operation},
    runner::Event,
    state::Policy,
};
use serde_json::{Value, json};
use std::path::Path;
use tokio::sync::mpsc;

fn policy(roots: &[&Path]) -> Policy {
    Policy {
        workspace_roots: roots.iter().map(|p| p.to_path_buf()).collect(),
        ..Policy::default()
    }
}

async fn read(policy: &Policy, payload: Value) -> Frame {
    let (tx, mut rx) = mpsc::channel(4);
    let protected = Protected::new(Path::new("/nonexistent-state"), None);
    run(&tx, 7, policy, protected, &payload).await.unwrap();
    match rx.recv().await {
        Some(Event::Read(Ok(Some(frame)))) => frame,
        _ => panic!("no frame emitted"),
    }
}

#[test]
fn file_read_terminal_kinds() {
    let op = Operation::FileRead;
    assert_eq!(Operation::start("file_read"), Some(op));
    assert_eq!(op.cancel(), "file_read_cancel");
    assert_eq!(op.output("file_read_result"), Some(true));
    assert_eq!(op.output("file_read_error"), Some(true));
    assert_eq!(op.output("result"), None);
    let frame = op.error(3, "boom", "");
    assert_eq!(frame.envelope.kind, "file_read_error");
    assert_eq!(frame.payload().unwrap(), json!({"message":"boom"}));
}

#[test]
fn features_include_files() {
    assert!(super::super::features("linux-x64", false).contains(&kotoyose_protocol::FILES_FEATURE));
}

#[tokio::test]
async fn reads_inside_and_rejects_outside_the_policy_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let allowed = base.join("allowed");
    std::fs::create_dir_all(&allowed).unwrap();
    std::fs::write(allowed.join("a.txt"), "hello").unwrap();
    std::fs::write(base.join("secret.txt"), "x").unwrap();
    let policy = policy(&[&allowed]);
    // Host が base 全体を roots に送っても、policy の交差 (allowed) の外は読めない。
    let roots = json!([base, allowed]);

    let ok = read(
        &policy,
        json!({"path": allowed.join("a.txt"), "roots": roots, "max_bytes": 1_048_576}),
    )
    .await;
    assert_eq!(ok.envelope.kind, "file_read_result");
    assert_eq!(ok.payload().unwrap()["content"], "hello");

    let denied = read(
        &policy,
        json!({"path": base.join("secret.txt"), "roots": roots, "max_bytes": 1_048_576}),
    )
    .await;
    assert_eq!(denied.envelope.kind, "file_read_error");
    assert_eq!(denied.payload().unwrap()["reason"], "outside_roots");

    let missing = read(
        &policy,
        json!({"path": allowed.join("none"), "roots": roots, "max_bytes": 1}),
    )
    .await;
    assert_eq!(missing.payload().unwrap()["reason"], "not_found");
}

#[tokio::test]
async fn caps_max_bytes_at_the_child_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    std::fs::write(base.join("big.txt"), "a".repeat(1_048_576 + 10)).unwrap();
    let policy = policy(&[&base]);
    let frame = read(
        &policy,
        json!({"path": base.join("big.txt"), "roots": [base], "max_bytes": u64::MAX}),
    )
    .await;
    let payload = frame.payload().unwrap();
    assert_eq!(payload["truncated"], true);
    // JSON にしたとき通常レコード (1 MiB) に収まるよう、Child が読む量を縮めている。
    let len = payload["content"].as_str().unwrap().len();
    assert!(len > 0 && len < 1_048_576, "{len}");
}

#[tokio::test]
async fn preview_refuses_protected_places_inside_the_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    std::fs::create_dir(base.join("state")).unwrap();
    std::fs::write(base.join("state/key.pem"), "secret").unwrap();
    std::fs::write(base.join("a.txt"), "hello").unwrap();
    let policy = policy(&[&base]);

    for (name, reason) in [("state/key.pem", Some("protected")), ("a.txt", None)] {
        let (tx, mut rx) = mpsc::channel(4);
        let payload = json!({"path": base.join(name), "roots": [base], "max_bytes": 1_048_576});
        let protected = Protected::new(&base.join("state"), None);
        run(&tx, 7, &policy, protected, &payload).await.unwrap();
        let Some(Event::Read(Ok(Some(frame)))) = rx.recv().await else {
            panic!("no frame emitted");
        };
        let body = frame.payload().unwrap();
        assert_eq!(body["reason"].as_str(), reason, "{name}");
        assert!(!body.to_string().contains("secret"));
    }
}
