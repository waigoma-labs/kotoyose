use super::super::tools::{ToolCall, definitions};
use crate::{
    commands::{CommandAccess, Place},
    delegation::{Caller, Delegation, Grant, GrantSpec, ToolError},
    routes::chat_turn::TurnOrigin,
    state::AppState,
};
use kotoyose_domain::approval::{ApprovalPolicy, PresetId, TurnApproval};
use kotoyose_storage::{InteractionRecord, MemoChange, MemoKind, MemoWriter};
use serde_json::{Value, json};
use std::sync::Arc;

const KEY: &str = "chat:memo";

async fn state() -> Arc<AppState> {
    let state = AppState::new(
        kotoyose_domain::ConfigV2::default(),
        None,
        kotoyose_storage::StoragePool::memory(),
        crate::AdminAuthConfig::new("admin", None),
        None,
    );
    state
        .sessions
        .record_received(InteractionRecord {
            conversation_key: Some(KEY.into()),
            api_key_name: Some("admin".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    state
}

fn grant(owner: &str, policy: Option<kotoyose_domain::ClientPolicy>) -> Arc<Grant> {
    Delegation::default()
        .issue(GrantSpec {
            owner: owner.into(),
            policy,
            parent_alias: "boss".into(),
            parent_conversation_key: KEY.into(),
            approvals: false,
            parent_compose: None,
            origin: TurnOrigin::Direct,
        })
        .unwrap()
}

fn admin() -> Caller {
    Caller::Grant(grant("admin", None))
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

async fn update(
    state: &Arc<AppState>,
    caller: &Caller,
    arguments: Value,
) -> Result<Value, ToolError> {
    call(state, caller, "update_memo", arguments).await
}

async fn read(state: &Arc<AppState>) -> Value {
    call(state, &admin(), "read_memo", json!({})).await.unwrap()
}

/// 利用者が 1 件書いて、その ID を返す。
async fn user_item(state: &AppState, text: &str) -> String {
    let items = state
        .sessions
        .change_memo(
            KEY,
            MemoWriter::User,
            MemoChange {
                add: vec![kotoyose_storage::MemoAdd {
                    kind: MemoKind::Decision,
                    text: text.into(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    items.last().unwrap().id.clone()
}

#[tokio::test]
async fn the_memo_tools_are_only_for_the_owners_conversation() {
    let state = state().await;
    let listed =
        |definitions: Vec<Value>, name: &str| definitions.iter().any(|tool| tool["name"] == name);
    for name in ["read_memo", "update_memo"] {
        assert!(listed(definitions(&state, &admin()).await, name), "{name}");
    }
    let api_key = Caller::ApiKey {
        name: "admin".into(),
        policy: kotoyose_domain::ClientPolicy::default(),
    };
    for caller in [
        api_key,
        Caller::Grant(grant("someone", None)),
        Caller::Grant(grant("admin", Some(Default::default()))),
    ] {
        for name in ["read_memo", "update_memo"] {
            assert!(!listed(definitions(&state, &caller).await, name), "{name}");
            let refused = call(
                &state,
                &caller,
                name,
                json!({"add": [{"kind": "todo", "text": "x"}]}),
            )
            .await
            .unwrap_err();
            assert!(refused.to_string().contains("owner's own"), "{refused}");
        }
    }
    assert_eq!(read(&state).await, json!({"items": [], "open": 0}));
}

#[tokio::test]
async fn update_returns_every_item_after_the_change() {
    let state = state().await;
    let added = update(
        &state,
        &admin(),
        json!({"add": [{"kind": "todo", "text": "  write\n docs "}, {"kind": "note", "text": "b"}]}),
    )
    .await
    .unwrap();
    assert_eq!(added["open"], 2);
    let first = &added["items"][0];
    let mut fields: Vec<&str> = first
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    fields.sort_unstable();
    assert_eq!(
        fields,
        [
            "author",
            "created_at",
            "done_at",
            "id",
            "kind",
            "status",
            "text",
            "turn_id",
            "updated_at"
        ]
    );
    assert_eq!(first["kind"], "todo");
    assert_eq!(first["status"], "open");
    assert_eq!(first["author"], "agent");
    assert_eq!(first["text"], "write docs");
    // 親の turn に結び付く前の grant には turn が無い。
    assert_eq!(first["turn_id"], Value::Null);

    let changed = update(
        &state,
        &admin(),
        json!({
            "update": [{"id": first["id"], "status": "done", "kind": "decision"}],
            "remove": [added["items"][1]["id"]],
        }),
    )
    .await
    .unwrap();
    assert_eq!(changed["open"], 0);
    assert_eq!(changed["items"].as_array().unwrap().len(), 1);
    assert_eq!(changed["items"][0]["status"], "done");
    assert_eq!(changed["items"][0]["kind"], "decision");
    assert!(changed["items"][0]["done_at"].is_string());
    assert_eq!(read(&state).await, changed);
}

#[tokio::test]
async fn the_users_items_keep_their_text_and_a_refused_call_changes_nothing() {
    let state = state().await;
    let id = user_item(&state, "mine").await;
    let before = read(&state).await;
    for arguments in [
        json!({"update": [{"id": id, "text": "theirs"}]}),
        json!({"update": [{"id": id, "kind": "todo"}]}),
        json!({"remove": [id]}),
    ] {
        let mut arguments = arguments;
        arguments["add"] = json!([{"kind": "todo", "text": "sneaked in"}]);
        let refused = update(&state, &admin(), arguments).await.unwrap_err();
        assert!(
            refused.to_string().contains("written by the user"),
            "{refused}"
        );
        assert_eq!(read(&state).await, before);
    }
    let done = update(
        &state,
        &admin(),
        json!({"update": [{"id": id, "status": "done"}]}),
    )
    .await
    .unwrap();
    assert_eq!(done["items"][0]["status"], "done");
    assert_eq!(done["items"][0]["author"], "user");
}

#[tokio::test]
async fn limits_and_bad_arguments_are_clear_errors() {
    let state = state().await;
    let todos = |count: usize| json!({"add": vec![json!({"kind": "todo", "text": "x"}); count]});
    update(&state, &admin(), todos(50)).await.unwrap();
    update(&state, &admin(), todos(50)).await.unwrap();
    for (arguments, expected) in [
        (todos(1), "at most 100 open"),
        (todos(51), "At most 50 changes"),
        (
            json!({"add": [{"kind": "todo", "text": " "}]}),
            "1 to 500 characters",
        ),
        (json!({"remove": ["memo_missing"]}), "No memo item"),
        (
            json!({"add": [{"kind": "idea", "text": "x"}]}),
            "Invalid arguments",
        ),
        (json!({"update": [{"status": "done"}]}), "Invalid arguments"),
    ] {
        let refused = update(&state, &admin(), arguments).await.unwrap_err();
        assert!(refused.to_string().contains(expected), "{refused}");
    }
    assert_eq!(read(&state).await["open"], 100);
}

#[tokio::test]
async fn secrets_are_masked_before_they_are_saved() {
    let state = state().await;
    let grant = grant("admin", None);
    assert!(grant.allow_commands(CommandAccess {
        cwd: None,
        place: Place::Local,
        approval: TurnApproval::Policy(ApprovalPolicy::preset(PresetId::Full)),
        gated: true,
        secrets: vec!["turn-secret-value".into()],
        approvals: None,
        folder: None,
    }));
    let caller = Caller::Grant(grant);
    let token = concat!("sk-ant-", "api03-abcdefghijklmnopqrstuvwxyz");
    let added = update(
        &state,
        &caller,
        json!({"add": [{"kind": "note", "text": format!("key turn-secret-value and {token}")}]}),
    )
    .await
    .unwrap();
    let changed = update(
        &state,
        &caller,
        json!({"update": [{"id": added["items"][0]["id"], "text": "again turn-secret-value"}]}),
    )
    .await
    .unwrap();
    for value in [added, changed, read(&state).await] {
        let value = value.to_string();
        assert!(!value.contains("turn-secret-value"), "{value}");
        assert!(!value.contains(token), "{value}");
    }
}
