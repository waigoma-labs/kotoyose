use kotoyose_protocol::{
    FOLDERS_FEATURE, FolderCreateRequest, FolderErrorReason, FolderListRequest, Frame,
};
use kotoyose_server::{
    ChildFolderError, ChildHub,
    child_hub::{ChildFeature, ChildHelloInfo},
};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::mpsc;

fn info(features: &[&str]) -> ChildHelloInfo {
    ChildHelloInfo {
        features: features.iter().map(|f| (*f).into()).collect(),
        ..ChildHelloInfo::default()
    }
}

#[tokio::test]
async fn list_folders_roundtrip_with_mock_child() {
    let hub = Arc::new(ChildHub::default());
    let (tx, mut child) = mpsc::channel(16);
    hub.register_child_with_info("desktop", tx, Some(info(&[FOLDERS_FEATURE])));
    let request = FolderListRequest {
        path: Some("/work".into()),
        roots: vec!["/work".into()],
    };
    let call = {
        let hub = hub.clone();
        let request = request.clone();
        tokio::spawn(async move { hub.list_folders("desktop", request).await })
    };
    let sent = child.recv().await.unwrap();
    assert_eq!(sent.kind, "folder_list");
    assert_eq!(sent.payload, serde_json::to_value(&request).unwrap());
    hub.handle_incoming_frame(
        "desktop",
        Frame {
            stream: sent.stream,
            kind: "folder_list_result".into(),
            payload: json!({"path":"/work","parent":null,"directories":[{"name":"a","path":"/work/a"}],"truncated":false}),
        },
    )
    .await
    .unwrap();
    let result = call.await.unwrap().unwrap();
    assert_eq!(result.directories[0].path, "/work/a");
    // `git_branch` を送らない古い Child の応答。
    assert_eq!(result.directories[0].git_branch, None);

    let call = {
        let hub = hub.clone();
        let request = request.clone();
        tokio::spawn(async move { hub.list_folders("desktop", request).await })
    };
    let sent = child.recv().await.unwrap();
    hub.handle_incoming_frame(
        "desktop",
        Frame {
            stream: sent.stream,
            kind: "folder_list_result".into(),
            payload: json!({"path":"/work","directories":[{"name":"a","path":"/work/a","git_branch":"feature/a"}],"truncated":false}),
        },
    )
    .await
    .unwrap();
    let result = call.await.unwrap().unwrap();
    assert_eq!(
        result.directories[0].git_branch.as_deref(),
        Some("feature/a")
    );

    // Child 側の拒否は Rejected(message) になる。
    let call = {
        let hub = hub.clone();
        tokio::spawn(async move {
            hub.create_folder(
                "desktop",
                FolderCreateRequest {
                    path: "/etc/x".into(),
                    roots: vec!["/work".into()],
                },
            )
            .await
        })
    };
    let sent = child.recv().await.unwrap();
    assert_eq!(sent.kind, "folder_create");
    hub.handle_incoming_frame(
        "desktop",
        Frame {
            stream: sent.stream,
            kind: "folder_create_error".into(),
            payload: json!({"message":"path is outside the allowed roots"}),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        call.await.unwrap().unwrap_err(),
        ChildFolderError::Rejected {
            reason: None,
            message: "path is outside the allowed roots".into(),
        }
    );
}

#[tokio::test]
async fn child_rejection_carries_structured_reason() {
    let hub = Arc::new(ChildHub::default());
    let (tx, mut child) = mpsc::channel(16);
    hub.register_child_with_info("desktop", tx, Some(info(&[FOLDERS_FEATURE])));
    let request = FolderListRequest {
        path: Some("/etc".into()),
        roots: vec!["/work".into()],
    };
    for (payload, expected) in [
        (
            json!({"message":"path is outside the allowed roots","reason":"outside_roots"}),
            ChildFolderError::Rejected {
                reason: Some(FolderErrorReason::OutsideRoots),
                message: "path is outside the allowed roots".into(),
            },
        ),
        (
            json!({"message":"directory does not exist"}),
            ChildFolderError::Rejected {
                reason: None,
                message: "directory does not exist".into(),
            },
        ),
    ] {
        let call = {
            let hub = hub.clone();
            let request = request.clone();
            tokio::spawn(async move { hub.list_folders("desktop", request).await })
        };
        let sent = child.recv().await.unwrap();
        hub.handle_incoming_frame(
            "desktop",
            Frame {
                stream: sent.stream,
                kind: "folder_list_error".into(),
                payload,
            },
        )
        .await
        .unwrap();
        assert_eq!(call.await.unwrap().unwrap_err(), expected);
    }
}

#[tokio::test]
async fn list_folders_unsupported_without_feature() {
    let hub = Arc::new(ChildHub::default());
    let request = FolderListRequest {
        path: None,
        roots: vec!["/work".into()],
    };
    assert_eq!(
        hub.list_folders("desktop", request.clone())
            .await
            .unwrap_err(),
        ChildFolderError::Offline
    );
    let (tx, mut child) = mpsc::channel(16);
    hub.register_child_with_info("desktop", tx, Some(info(&["codex-turns"])));
    assert_eq!(
        hub.list_folders("desktop", request).await.unwrap_err(),
        ChildFolderError::Unsupported
    );
    assert!(child.try_recv().is_err());
}

#[tokio::test(start_paused = true)]
async fn folder_requests_time_out_and_cancel() {
    let hub = Arc::new(ChildHub::default());
    let (tx, mut child) = mpsc::channel(16);
    hub.register_child_with_info("desktop", tx, Some(info(&[FOLDERS_FEATURE])));
    let err = hub
        .list_folders(
            "desktop",
            FolderListRequest {
                path: None,
                roots: vec![],
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err, ChildFolderError::Timeout);
    assert_eq!(child.recv().await.unwrap().kind, "folder_list");
    assert_eq!(child.recv().await.unwrap().kind, "folder_list_cancel");
}

#[tokio::test]
async fn child_feature_tells_offline_from_unsupported_in_one_lookup() {
    let hub = Arc::new(ChildHub::default());
    assert_eq!(
        hub.child_feature("desktop", FOLDERS_FEATURE),
        ChildFeature::Offline
    );
    // 接続済みで hello 未通知の Child は Offline ではなく Unsupported。
    let (tx, _child) = mpsc::channel(16);
    hub.register_child("desktop", tx);
    assert_eq!(
        hub.child_feature("desktop", FOLDERS_FEATURE),
        ChildFeature::Unsupported
    );
    let (tx, _child) = mpsc::channel(16);
    hub.register_child_with_info("desktop", tx, Some(info(&["codex-turns"])));
    assert_eq!(
        hub.child_feature("desktop", FOLDERS_FEATURE),
        ChildFeature::Unsupported
    );
    let (tx, _child) = mpsc::channel(16);
    hub.register_child_with_info("desktop", tx, Some(info(&[FOLDERS_FEATURE])));
    assert_eq!(
        hub.child_feature("desktop", FOLDERS_FEATURE),
        ChildFeature::Supported
    );
}

#[tokio::test]
async fn folder_request_is_offline_when_the_child_disconnects_mid_request() {
    let hub = Arc::new(ChildHub::default());
    let (tx, mut child) = mpsc::channel(16);
    hub.register_child_with_info("desktop", tx, Some(info(&[FOLDERS_FEATURE])));
    let call = {
        let hub = hub.clone();
        tokio::spawn(async move {
            hub.list_folders(
                "desktop",
                FolderListRequest {
                    path: None,
                    roots: vec![],
                },
            )
            .await
        })
    };
    assert_eq!(child.recv().await.unwrap().kind, "folder_list");
    // 待機中に Child が外れる (待ち受けは破棄される) と、拒否ではなく Offline になる。
    hub.remove("desktop");
    assert_eq!(call.await.unwrap().unwrap_err(), ChildFolderError::Offline);
}

#[tokio::test(start_paused = true)]
async fn home_folder_request_times_out_and_cancels() {
    use kotoyose_protocol::{HOME_FOLDERS_FEATURE, HomeFolderListRequest, home_folder_kinds};
    let hub = Arc::new(ChildHub::default());
    let request = HomeFolderListRequest { path: None };
    assert_eq!(
        hub.list_home_folders("desktop", request.clone()).await,
        Err(ChildFolderError::Offline)
    );
    let (tx, mut child) = mpsc::channel(4);
    hub.register_child_with_info("desktop", tx, Some(info(&[HOME_FOLDERS_FEATURE])));
    assert_eq!(
        hub.list_home_folders("desktop", request).await,
        Err(ChildFolderError::Timeout)
    );
    let list = child.recv().await.unwrap();
    let cancel = child.recv().await.unwrap();
    assert_eq!(list.kind, home_folder_kinds::LIST);
    assert_eq!(cancel.kind, home_folder_kinds::LIST_CANCEL);
    assert_eq!(list.stream, cancel.stream);
}

#[tokio::test]
async fn read_file_roundtrip_and_unsupported_child() {
    use kotoyose_protocol::{FILES_FEATURE, FileReadRequest};

    let hub = Arc::new(ChildHub::default());
    let (tx, mut child) = mpsc::channel(16);
    hub.register_child_with_info("desktop", tx, Some(info(&[FILES_FEATURE])));
    let request = FileReadRequest {
        path: "/srv/work/a.txt".into(),
        roots: vec!["/srv/work".into()],
        max_bytes: 1_048_576,
    };
    let call = {
        let hub = hub.clone();
        let request = request.clone();
        tokio::spawn(async move { hub.read_file("desktop", request).await })
    };
    let sent = child.recv().await.unwrap();
    assert_eq!(sent.kind, "file_read");
    assert_eq!(sent.payload, serde_json::to_value(&request).unwrap());
    hub.handle_incoming_frame(
        "desktop",
        Frame {
            stream: sent.stream,
            kind: "file_read_result".into(),
            payload: json!({"path":"/srv/work/a.txt","size":2,"truncated":false,"binary":false,"content":"hi"}),
        },
    )
    .await
    .unwrap();
    let result = call.await.unwrap().unwrap();
    assert_eq!((result.content.as_str(), result.size), ("hi", 2));

    // 構造化した理由つきの拒否。
    let call = {
        let hub = hub.clone();
        let request = request.clone();
        tokio::spawn(async move { hub.read_file("desktop", request).await })
    };
    let sent = child.recv().await.unwrap();
    hub.handle_incoming_frame(
        "desktop",
        Frame {
            stream: sent.stream,
            kind: "file_read_error".into(),
            payload: json!({"message":"outside","reason":"outside_roots"}),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        call.await.unwrap().unwrap_err(),
        ChildFolderError::Rejected {
            reason: Some(FolderErrorReason::OutsideRoots),
            message: "outside".into(),
        }
    );

    // `files/1` を広告しない Child (folders/1 だけ) には何も送らない。
    let hub = Arc::new(ChildHub::default());
    let (tx, mut old) = mpsc::channel(16);
    hub.register_child_with_info("legacy", tx, Some(info(&[FOLDERS_FEATURE])));
    assert_eq!(
        hub.read_file("legacy", request.clone()).await.unwrap_err(),
        ChildFolderError::Unsupported
    );
    assert!(old.try_recv().is_err());
    assert_eq!(
        hub.read_file("ghost", request).await.unwrap_err(),
        ChildFolderError::Offline
    );
}

/// Host は `model_list` の応答 (成功・失敗) を終端として受け取る。呼び出し側は次の版で足す。
#[tokio::test]
async fn model_list_replies_are_terminal_control_frames() {
    use kotoyose_protocol::{MODEL_LIST_FEATURE, ModelListRequest, model_list_kinds};
    use std::time::Duration;

    let hub = Arc::new(ChildHub::default());
    let (tx, mut child) = mpsc::channel(16);
    hub.register_child_with_info("desktop", tx, Some(info(&[MODEL_LIST_FEATURE])));
    let request = ModelListRequest {
        driver: "acp".into(),
        provider: "cursor-cli".into(),
    };
    for (kind, payload) in [
        (
            model_list_kinds::LIST_RESULT,
            json!({"models":[{"id":"composer-2.5","label":"Composer 2.5"},{"id":"plain"}]}),
        ),
        (model_list_kinds::LIST_ERROR, json!({"kind":"unsupported"})),
    ] {
        let call = {
            let hub = hub.clone();
            let payload = serde_json::to_value(&request).unwrap();
            tokio::spawn(async move {
                hub.request_control_typed(
                    "desktop",
                    model_list_kinds::LIST,
                    payload,
                    Duration::from_secs(5),
                    Some(model_list_kinds::LIST_CANCEL),
                )
                .await
            })
        };
        let sent = child.recv().await.unwrap();
        assert_eq!(sent.kind, "model_list");
        assert_eq!(
            sent.payload,
            json!({"driver":"acp","provider":"cursor-cli"})
        );
        hub.handle_incoming_frame(
            "desktop",
            Frame {
                stream: sent.stream,
                kind: kind.into(),
                payload: payload.clone(),
            },
        )
        .await
        .unwrap();
        assert_eq!(call.await.unwrap().unwrap(), (kind.to_owned(), payload));
    }
}
