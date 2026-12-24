use super::super::tools::{ToolCall, definitions};
use crate::{
    commands::{CommandAccess, FolderAccess, Place},
    delegation::{Caller, Delegation, Grant, GrantSpec, ToolError},
    routes::chat_turn::TurnOrigin,
    state::AppState,
};
use kotoyose_domain::approval::{ApprovalPolicy, PresetId, TurnApproval};
use kotoyose_storage::SessionSettingsPatch;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const KEY: &str = "chat:tools";

fn state() -> Arc<AppState> {
    AppState::new(
        kotoyose_domain::ConfigV2::default(),
        None,
        kotoyose_storage::StoragePool::memory(),
        crate::AdminAuthConfig::new("admin", None),
        None,
    )
}

fn grant(owner: &str) -> Arc<Grant> {
    Delegation::default()
        .issue(GrantSpec {
            owner: owner.into(),
            policy: None,
            parent_alias: "boss".into(),
            parent_conversation_key: KEY.into(),
            approvals: false,
            parent_compose: None,
            origin: TurnOrigin::Direct,
        })
        .unwrap()
}

fn api_key() -> Caller {
    Caller::ApiKey {
        name: "admin".into(),
        policy: kotoyose_domain::ClientPolicy::default(),
    }
}

async fn listed(state: &AppState, caller: &Caller, name: &str) -> bool {
    definitions(state, caller)
        .await
        .iter()
        .any(|tool| tool["name"] == name)
}

async fn call(
    state: &Arc<AppState>,
    caller: &Caller,
    name: &str,
    arguments: Value,
) -> Result<Value, ToolError> {
    ToolCall::parse(&json!({"name": name, "arguments": arguments}))
        .unwrap()
        .run(state, caller)
        .await
}

#[tokio::test]
async fn rename_is_only_for_the_owners_conversation() {
    let state = state();
    let admin = Caller::Grant(grant("admin"));
    assert!(listed(&state, &admin, "rename_conversation").await);
    for caller in [Caller::Grant(grant("someone")), api_key()] {
        assert!(!listed(&state, &caller, "rename_conversation").await);
        let refused = call(
            &state,
            &caller,
            "rename_conversation",
            json!({"title": "x"}),
        )
        .await
        .unwrap_err();
        assert!(refused.to_string().contains("owner's own"), "{refused}");
    }
    assert_eq!(state.sessions.get_session_title(KEY).await.unwrap(), None);
}

#[tokio::test]
async fn rename_normalizes_and_limits_the_title() {
    let state = state();
    let admin = Caller::Grant(grant("admin"));
    let rename = |title: String| {
        let (state, admin) = (state.clone(), admin.clone());
        async move {
            call(
                &state,
                &admin,
                "rename_conversation",
                json!({"title": title}),
            )
            .await
        }
    };
    let first = rename("  fix\n\tthe   build ".into()).await.unwrap();
    assert_eq!(first, json!({"title": "fix the build"}));
    for blank in ["", "   \n\t "] {
        assert!(rename(blank.into()).await.is_err(), "{blank:?}");
    }
    assert!(rename("あ".repeat(81)).await.is_err());
    assert_eq!(
        state
            .sessions
            .get_session_title(KEY)
            .await
            .unwrap()
            .as_deref(),
        Some("fix the build")
    );
    let second = rename("あ".repeat(80)).await.unwrap();
    assert_eq!(second["title"], "あ".repeat(80));
    assert_eq!(second["previous_title"], "fix the build");
}

fn access(
    cwd: &Path,
    place: Place,
    preset: PresetId,
    folder: Option<FolderAccess>,
) -> CommandAccess {
    CommandAccess {
        cwd: Some(cwd.to_str().unwrap().into()),
        place,
        approval: TurnApproval::Policy(ApprovalPolicy::preset(preset)),
        gated: true,
        secrets: Vec::new(),
        approvals: None,
        folder,
    }
}

/// roots が `root` で、`root/work` で動いている turn の grant。
fn folder_turn(root: &Path, owner: &str, place: Place, preset: PresetId) -> Caller {
    let work = root.join("work").to_str().unwrap().to_owned();
    let grant = grant(owner);
    assert!(grant.allow_commands(access(
        &root.join("work"),
        place,
        preset,
        Some(FolderAccess {
            alias: Arc::new(kotoyose_domain::Alias {
                allow_cwd_override: true,
                cwd_allowed_roots: vec![root.to_str().unwrap().into()],
                ..Default::default()
            }),
            requested: Some(work.clone()),
            expected: Arc::new(Mutex::new(Some(work))),
        }),
    )));
    Caller::Grant(grant)
}

/// `base/root` が roots。`base/outside` はその外。
async fn tree(state: &AppState) -> (tempfile::TempDir, PathBuf) {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().canonicalize().unwrap().join("root");
    for name in ["root/work/sub", "root/tree", "outside"] {
        std::fs::create_dir_all(root.parent().unwrap().join(name)).unwrap();
    }
    std::fs::write(root.join("file"), "x").unwrap();
    std::os::unix::fs::symlink(root.parent().unwrap().join("outside"), root.join("escape"))
        .unwrap();
    state
        .sessions
        .patch_session_settings(
            KEY,
            &SessionSettingsPatch {
                cwd: Some(Some(root.join("work").to_str().unwrap().into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    (base, root)
}

async fn saved(state: &AppState) -> Option<String> {
    state.sessions.get_session_settings(KEY).await.unwrap().cwd
}

#[tokio::test]
async fn folder_is_only_for_full_access_turns_on_the_host() {
    let state = state();
    let (_base, root) = tree(&state).await;
    let before = saved(&state).await;
    let allowed = folder_turn(&root, "admin", Place::Local, PresetId::Full);
    assert!(listed(&state, &allowed, "set_working_folder").await);
    let without_folder = grant("admin");
    assert!(without_folder.allow_commands(access(&root, Place::Local, PresetId::Full, None)));
    for caller in [
        folder_turn(&root, "admin", Place::Local, PresetId::EditAuto),
        folder_turn(&root, "admin", Place::Local, PresetId::ReadOnly),
        folder_turn(&root, "admin", Place::Isolated, PresetId::Full),
        folder_turn(&root, "admin", Place::Child("pc".into()), PresetId::Full),
        folder_turn(&root, "someone", Place::Local, PresetId::Full),
        Caller::Grant(without_folder),
        Caller::Grant(grant("admin")),
        api_key(),
    ] {
        assert!(!listed(&state, &caller, "set_working_folder").await);
        let path = root.join("tree");
        let result = call(&state, &caller, "set_working_folder", json!({"path": path})).await;
        assert!(result.is_err(), "{result:?}");
    }
    assert_eq!(saved(&state).await, before);
}

#[tokio::test]
async fn folder_must_pass_the_next_turns_check() {
    let state = state();
    let (_base, root) = tree(&state).await;
    let before = saved(&state).await;
    let caller = folder_turn(&root, "admin", Place::Local, PresetId::Full);
    let outside = root.parent().unwrap().join("outside");
    for path in [
        "",
        "../../outside",
        "../escape",
        "../missing",
        "../file",
        outside.to_str().unwrap(),
        "/",
    ] {
        let result = call(&state, &caller, "set_working_folder", json!({"path": path})).await;
        assert!(result.is_err(), "{path:?}: {result:?}");
        assert_eq!(saved(&state).await, before, "{path:?}");
    }
    // 相対パスは今の作業フォルダから。続けて変えられる。
    let sub = root.join("work/sub");
    let first = call(
        &state,
        &caller,
        "set_working_folder",
        json!({"path": "sub"}),
    )
    .await
    .unwrap();
    assert_eq!(first["cwd"], sub.to_str().unwrap());
    assert_eq!(first["previous_cwd"], before.clone().unwrap());
    let second = call(
        &state,
        &caller,
        "set_working_folder",
        json!({"path": "../tree"}),
    )
    .await
    .unwrap();
    assert_eq!(second["previous_cwd"], sub.to_str().unwrap());
    let moved = root.join("tree").to_str().unwrap().to_owned();
    assert_eq!(saved(&state).await.as_deref(), Some(moved.as_str()));
    // 途中の値も、最初の値も、古い値として読み替える。
    for stale in [before.clone(), Some(sub.to_str().unwrap().to_owned())] {
        let mut cwd = stale;
        state
            .folder_moves
            .refresh(&state.sessions, KEY, &mut cwd, false)
            .await
            .unwrap();
        assert_eq!(cwd.as_deref(), Some(moved.as_str()));
    }
    // cwd の無い送信はそのまま。サーバーが組み立てる turn も、もとの turn が cwd を持っていれば変えない。
    let mut none = None;
    state
        .folder_moves
        .refresh(&state.sessions, KEY, &mut none, true)
        .await
        .unwrap();
    assert_eq!(none, None);
    // 別のフォルダを指定した送信の後は、読み替えない。
    let mut other = Some("/elsewhere".to_owned());
    state
        .folder_moves
        .refresh(&state.sessions, KEY, &mut other, false)
        .await
        .unwrap();
    assert_eq!(other.as_deref(), Some("/elsewhere"));
    let mut old = before.clone();
    state
        .folder_moves
        .refresh(&state.sessions, KEY, &mut old, false)
        .await
        .unwrap();
    assert_eq!(old, before);
}

// ---- Child の記録 --------------------------------------------------------------------------

fn connect_child(
    state: &AppState,
    name: &str,
    features: &[&str],
) -> tokio::sync::mpsc::Receiver<kotoyose_protocol::Frame> {
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    state.child_hub.register_child_with_info(
        name,
        tx,
        Some(crate::child_hub::ChildHelloInfo {
            features: features.iter().map(|f| (*f).to_owned()).collect(),
            ..Default::default()
        }),
    );
    rx
}

#[tokio::test]
async fn child_logs_are_offered_only_to_the_owner_and_only_for_children_that_share_them() {
    use kotoyose_protocol::child_log::FEATURE;
    let state = state();
    let admin = Caller::Grant(grant("admin"));
    let mut closed = connect_child(&state, "closed", &["folders/1"]);
    assert!(!listed(&state, &admin, "read_child_log").await);
    let _open = connect_child(&state, "open", &[FEATURE]);
    assert!(listed(&state, &admin, "read_child_log").await);
    let children = call(&state, &admin, "read_child_log", json!({}))
        .await
        .unwrap();
    assert_eq!(children, json!({"children": ["open"]}));

    for caller in [Caller::Grant(grant("someone")), api_key()] {
        assert!(!listed(&state, &caller, "read_child_log").await);
        for arguments in [json!({}), json!({"child": "open"})] {
            let refused = call(&state, &caller, "read_child_log", arguments)
                .await
                .unwrap_err();
            assert!(refused.to_string().contains("owner's own"), "{refused}");
        }
    }
    let refused = call(&state, &admin, "read_child_log", json!({"child": "closed"}))
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("Share logs"), "{refused}");
    assert!(closed.try_recv().is_err(), "nothing is sent to that Child");
    let offline = call(&state, &admin, "read_child_log", json!({"child": "gone"}))
        .await
        .unwrap_err();
    assert!(offline.to_string().contains("not connected"), "{offline}");
}

#[tokio::test]
async fn a_child_log_is_read_with_bounded_lines_and_masked_again() {
    use kotoyose_protocol::child_log::{FEATURE, MAX_LINES, READ, READ_RESULT};
    let state = state();
    let admin = Caller::Grant(grant("admin"));
    let mut child = connect_child(&state, "open", &[FEATURE]);
    let token = concat!("sk-ant-", "api03-abcdefghijklmnopqrstuvwxyz");
    let answer = {
        let state = state.clone();
        async move {
            let frame = child.recv().await.unwrap();
            assert_eq!(frame.kind, READ);
            assert_eq!(frame.payload, json!({"log": "desktop", "lines": MAX_LINES}));
            state
                .child_hub
                .handle_incoming_frame(
                    "open",
                    kotoyose_protocol::Frame {
                        stream: frame.stream,
                        kind: READ_RESULT.into(),
                        payload: json!({"lines": ["started", format!("key {token}")], "truncated": true}),
                    },
                )
                .await
                .unwrap();
        }
    };
    let (result, ()) = tokio::join!(
        call(
            &state,
            &admin,
            "read_child_log",
            json!({"child": "open", "log": "desktop", "lines": 100_000}),
        ),
        answer
    );
    let result = result.unwrap();
    assert_eq!(result["lines"][0], "started");
    assert!(!result.to_string().contains(token), "{result}");
    assert_eq!(result["truncated"], true);
}
