//! 1 MiB を超える turn は `turn-large/1` を広告した Child にだけ送る。
use kotoyose_protocol::{MAX_RECORD, TURN_LARGE_FEATURE, TurnStartRequest};
use kotoyose_server::{ChildHub, child_hub::ChildHelloInfo};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::mpsc;

fn request(text_bytes: usize) -> TurnStartRequest {
    serde_json::from_value(json!({"alias": "a", "prompt": "x".repeat(text_bytes)}))
        .expect("turn request")
}

fn info(features: &[&str]) -> ChildHelloInfo {
    ChildHelloInfo {
        features: features.iter().map(|f| (*f).into()).collect(),
        ..ChildHelloInfo::default()
    }
}

#[tokio::test]
async fn old_child_fails_only_the_large_turn() {
    let hub = Arc::new(ChildHub::default());
    let (tx, mut child) = mpsc::channel(4);
    hub.register_child_with_info("old", tx, Some(info(&[])));
    let error = hub
        .dispatch_turn("old", request(2 * MAX_RECORD))
        .await
        .err()
        .expect("large turn is refused");
    assert!(
        error.to_string().contains("too old for large attachments"),
        "{error}"
    );
    // 失敗した turn の cancel だけは届き得るが、turn 本体は送られない。
    while let Ok(frame) = child.try_recv() {
        assert_ne!(frame.kind, "turn");
    }

    // 小さな turn は従来どおり送る。
    let _stream = hub
        .dispatch_turn("old", request(1024))
        .await
        .expect("small turn");
    loop {
        if child.recv().await.unwrap().kind == "turn" {
            break;
        }
    }
}

#[tokio::test]
async fn new_child_receives_the_large_turn() {
    let hub = Arc::new(ChildHub::default());
    let (tx, mut child) = mpsc::channel(4);
    hub.register_child_with_info("new", tx, Some(info(&[TURN_LARGE_FEATURE])));
    let _stream = hub
        .dispatch_turn("new", request(2 * MAX_RECORD))
        .await
        .expect("large turn");
    assert_eq!(child.recv().await.unwrap().kind, "turn");
}
