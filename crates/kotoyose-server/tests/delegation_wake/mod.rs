//! 実際に委譲した子の終了から、親の自動起床までを検証する。
use super::*;
use kotoyose_server::turn_start::{TurnStart, start_turn};

pub(super) async fn start_parent(h: &Harness, key: &str, settings: Value) -> Arc<LiveTurn> {
    start_parent_task(h, key, "hang", None, settings).await
}

/// 親の台本 (`task`) と時間切れ (秒) を選んで起動する。
pub(super) async fn start_parent_task(
    h: &Harness,
    key: &str,
    task: &str,
    timeout_seconds: Option<u64>,
    settings: Value,
) -> Arc<LiveTurn> {
    let mut body = json!({
        "model":"boss", "stream":true,
        "messages":[{"role":"user", "content":task}],
    });
    body.as_object_mut()
        .unwrap()
        .extend(settings.as_object().unwrap().clone());
    start_turn(
        h.state.clone(),
        TurnStart {
            policy: None,
            owner: "admin".into(),
            conversation_key: key.into(),
            body: serde_json::from_value(body).unwrap(),
            approvals: true,
            origin: TurnOrigin::Direct,
            default_timeout_seconds: timeout_seconds,
        },
    )
    .await
    .unwrap()
}

pub(super) async fn end_parent(h: &Harness, parent: &LiveTurn) {
    assert!(h.state.turns.cancel(&parent.turn_id));
    parent.wait_end().await;
}

pub(super) async fn wake_request(h: &Harness) -> TurnRequest {
    until(|| {
        h.script
            .requests()
            .iter()
            .any(|req| task_of(req).starts_with("<agent-notification>"))
    })
    .await;
    h.script
        .requests()
        .into_iter()
        .find(|req| task_of(req).starts_with("<agent-notification>"))
        .unwrap()
}

pub(super) async fn finish_after_parent(h: &Harness, parent: &Arc<LiveTurn>, key: &str) {
    let grant = h
        .state
        .delegation
        .issue(GrantSpec {
            owner: "admin".into(),
            policy: None,
            parent_alias: "boss".into(),
            parent_conversation_key: key.into(),
            approvals: true,
            parent_compose: None,
            origin: TurnOrigin::Direct,
        })
        .unwrap();
    h.state.delegation.attach(&grant, parent.clone());
    h.start(&Caller::Grant(grant), named("reader", "finish-later"))
        .await
        .unwrap();
    end_parent(h, parent).await;
}

#[tokio::test(start_paused = true)]
async fn an_idle_parent_is_woken_when_an_agent_finishes() {
    let h = harness();
    let key = "idle-parent";
    let parent = start_parent(&h, key, json!({})).await;
    finish_after_parent(&h, &parent, key).await;
    let request = wake_request(&h).await;
    assert!(task_of(&request).contains("ok:finish-later"));
    let row = h
        .state
        .sessions
        .latest_parent_turn("admin", key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.metadata["turn_origin"], "wake");
    assert_eq!(row.metadata["wake_chain"], 1);
}

#[tokio::test(start_paused = true)]
async fn the_wake_uses_the_last_turn_settings() {
    let h = harness();
    let key = "last-settings";
    let first = start_parent(&h, key, json!({})).await;
    end_parent(&h, &first).await;
    let cwd = h.dir("b");
    let selection = json!({"model":"openai/m-fast","toolset":"coding","place":"host"});
    let last = start_parent(
        &h,
        key,
        json!({
            "cwd":cwd, "selection":selection, "reasoning_effort":"high"
        }),
    )
    .await;
    let before = h
        .state
        .sessions
        .latest_parent_turn("admin", key)
        .await
        .unwrap()
        .unwrap();
    finish_after_parent(&h, &last, key).await;
    let request = wake_request(&h).await;
    assert_eq!(
        request.alias_name,
        before.metadata["turn_settings"]["model"].as_str().unwrap()
    );
    assert_eq!(request.model, "m-fast");
    assert_eq!(request.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(request.cwd.as_deref(), Some(cwd.as_str()));
    assert!(request.approvals.is_some());
    let row = h
        .state
        .sessions
        .latest_parent_turn("admin", key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.metadata["turn_settings"]["selection"], selection);
    assert_eq!(
        row.metadata["turn_settings"],
        before.metadata["turn_settings"]
    );
}

#[tokio::test(start_paused = true)]
async fn api_key_children_never_wake_anyone() {
    let h = harness();
    let key = "key-child";
    let parent = start_parent(&h, key, json!({})).await;
    end_parent(&h, &parent).await;
    let caller = Caller::ApiKey {
        name: "caller".into(),
        policy: h.state.config.read().await.clients["caller"].clone(),
    };
    h.start(&caller, named("worker", "finish-later"))
        .await
        .unwrap();
    h.until_running(0).await;
    assert!(
        h.script
            .requests()
            .iter()
            .all(|req| !task_of(req).starts_with("<agent-notification>"))
    );
}

#[tokio::test(start_paused = true)]
async fn compose_parent_honours_its_toolset_background() {
    let h = harness_with(|yaml| {
        yaml.replace("  coding:\n", "  coding:\n    background: {auto_wake: 0}\n")
    });
    let key = "manual-compose";
    let parent = start_parent(
        &h,
        key,
        json!({
            "selection":{"model":"openai/m-fast","toolset":"coding","place":"host"}
        }),
    )
    .await;
    finish_after_parent(&h, &parent, key).await;
    h.until_running(0).await;
    assert_eq!(h.script.requests().len(), 2);
    assert_eq!(
        h.state.delegation.take_notices("admin", key).commit().len(),
        1
    );
}

async fn delete_session(h: &Harness, path: &str) -> axum::http::StatusCode {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    kotoyose_server::build_router(h.state.clone())
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("http://localhost/admin/sessions/{path}"))
                .header("authorization", "Basic YWRtaW46dGVzdA==")
                .header("origin", "http://localhost")
                .header("x-kotoyose-admin", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

async fn running_child(h: &Harness, key: &str) -> String {
    let parent = start_parent(h, key, json!({})).await;
    let grant = h
        .state
        .delegation
        .issue(GrantSpec {
            owner: "admin".into(),
            policy: None,
            parent_alias: "boss".into(),
            parent_conversation_key: key.into(),
            approvals: true,
            parent_compose: None,
            origin: TurnOrigin::Direct,
        })
        .unwrap();
    h.state.delegation.attach(&grant, parent.clone());
    let child = h
        .start(&Caller::Grant(grant), named("reader", "hang"))
        .await
        .unwrap();
    end_parent(h, &parent).await;
    until(|| h.state.turns.reserve("admin", key).is_ok()).await;
    child["task_id"].as_str().unwrap().into()
}

#[tokio::test(start_paused = true)]
async fn deleting_a_conversation_never_wakes_it_again() {
    let h = harness();
    let key = "deleted";
    let task = running_child(&h, key).await;
    assert_eq!(delete_session(&h, key).await, 204);
    h.until_running(0).await;
    let child = h
        .state
        .sessions
        .find_delegation(&task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        child.metadata["cancel_reason"],
        kotoyose_server::delegation::CancelReason::ConversationDeleted.text()
    );
    assert!(child.metadata.get("delivered_at").is_some());
    kotoyose_server::delegation::recover(h.state.clone()).await;
    assert!(
        h.state
            .delegation
            .take_notices("admin", key)
            .commit()
            .is_empty()
    );
    assert!(
        h.state
            .sessions
            .latest_parent_turn("admin", key)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(h.script.requests().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn partial_delete_keeps_the_agents_running() {
    let h = harness();
    let key = "partially-deleted";
    running_child(&h, key).await;
    assert_eq!(
        delete_session(
            &h,
            "partially-deleted?provider=other&runtime_session_id=other"
        )
        .await,
        204
    );
    assert_eq!(h.state.delegation.running(), 1);
    assert_eq!(delete_session(&h, key).await, 204);
    h.until_running(0).await;
}

#[tokio::test(start_paused = true)]
async fn a_deleted_key_can_delegate_again_after_its_last_child_ends() {
    let h = harness();
    let key = "reused";
    running_child(&h, key).await;
    assert_eq!(delete_session(&h, key).await, 204);
    h.until_running(0).await;

    let parent = start_parent(&h, key, json!({})).await;
    finish_after_parent(&h, &parent, key).await;
    assert!(task_of(&wake_request(&h).await).contains("ok:finish-later"));
}

/// 親 turn に結び付いた grant で呼ぶ主体を作る。
fn caller_of(h: &Harness, parent: &Arc<LiveTurn>, key: &str) -> Caller {
    let grant = h
        .state
        .delegation
        .issue(GrantSpec {
            owner: "admin".into(),
            policy: None,
            parent_alias: "boss".into(),
            parent_conversation_key: key.into(),
            approvals: true,
            parent_compose: None,
            origin: TurnOrigin::Direct,
        })
        .unwrap();
    h.state.delegation.attach(&grant, parent.clone());
    Caller::Grant(grant)
}

async fn start_child(h: &Harness, caller: &Caller, task: &str) -> String {
    let child = h.start(caller, named("reader", task)).await.unwrap();
    child["task_id"].as_str().unwrap().into()
}

async fn delivered(h: &Harness, task_id: &str) -> bool {
    h.state
        .sessions
        .find_delegation(task_id)
        .await
        .unwrap()
        .unwrap()
        .metadata
        .get("delivered_at")
        .is_some()
}

fn wake_requests(h: &Harness) -> usize {
    h.script
        .requests()
        .iter()
        .filter(|req| task_of(req).starts_with("<agent-notification>"))
        .count()
}

/// 親の次の送信 (通常の送信) を始め、その入力を返す。
async fn send_next(h: &Harness, key: &str) -> String {
    let before = h.script.requests().len();
    let next = start_parent_task(h, key, "next", None, json!({})).await;
    until(|| h.script.requests().len() > before).await;
    let text = task_of(h.script.requests().last().unwrap());
    next.wait_end().await;
    text
}

/// R3 (中心): 親が先に終わり、孤児になった `agent_status(wait)` が子の終了で起きても、
/// 通知を飲み込まず親を起こす。
#[tokio::test(start_paused = true)]
async fn an_orphaned_status_wait_does_not_swallow_the_wake() {
    let h = harness();
    let key = "orphaned-status";
    let parent = start_parent(&h, key, json!({})).await;
    let caller = caller_of(&h, &parent, key);
    let task_id = start_child(&h, &caller, "finish-later").await;
    let waiter = {
        let (state, id) = (h.state.clone(), task_id.clone());
        tokio::spawn(async move {
            let _ = state
                .delegation
                .status(&caller, &id, Some(Duration::from_secs(300)))
                .await;
        })
    };
    // 待ちに入ってから、親を終わらせる。応答の受け手はいなくなる。
    tokio::time::sleep(Duration::from_millis(100)).await;
    end_parent(&h, &parent).await;
    // 実機では、起床の経路が待ち手より遅れて進むことがある。設定の書き込み中を模して起床を遅らせ、
    // 待ち手が先に通知へ触れる順序を決まった形で作る。
    let slowing = h.state.config.write().await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    waiter.await.unwrap();
    // 受け手のいない応答は、通知を配送済みにしない。
    assert!(!delivered(&h, &task_id).await);
    drop(slowing);

    let request = wake_request(&h).await;
    assert!(task_of(&request).contains("ok:finish-later"));
    until(|| h.state.delegation.running() == 0).await;
    assert!(
        h.state
            .delegation
            .take_notices("admin", key)
            .commit()
            .is_empty()
    );
}

/// R3b: 結果を見た親が、完了以外 (停止・時間切れ) で終わったら、通知は戻って次の送信に添えられる。
#[tokio::test(start_paused = true)]
async fn a_result_seen_by_a_parent_that_did_not_complete_comes_back() {
    for timed_out in [false, true] {
        let h = harness();
        let key = "unfinished-parent";
        let parent = if timed_out {
            start_parent_task(&h, key, "deadline", Some(60), json!({})).await
        } else {
            start_parent(&h, key, json!({})).await
        };
        let caller = caller_of(&h, &parent, key);
        let task_id = start_child(&h, &caller, "finish-later").await;
        let seen = h
            .state
            .delegation
            .status(&caller, &task_id, Some(Duration::from_secs(30)))
            .await
            .unwrap();
        assert_eq!(seen["status"], "completed", "timed_out={timed_out}");
        // 親がまだ生きている間は、配送済みにしない。
        assert!(!delivered(&h, &task_id).await);
        assert_eq!(wake_requests(&h), 0);

        if timed_out {
            parent.wait_end().await;
        } else {
            end_parent(&h, &parent).await;
        }
        until(|| h.state.delegation.is_held("admin", key)).await;
        assert!(!delivered(&h, &task_id).await);
        assert_eq!(wake_requests(&h), 0, "a failed parent is not resumed");

        let text = send_next(&h, key).await;
        assert!(text.contains(&task_id), "timed_out={timed_out}: {text}");
        assert!(text.contains("ok:finish-later"));
    }
}

/// R3c: 結果を受けた親が完了で終わったら、通知は配送済みで、二重に渡さず起床もしない。
#[tokio::test(start_paused = true)]
async fn a_result_seen_by_a_completed_parent_is_delivered_once() {
    let h = harness();
    let key = "completed-parent";
    let parent = start_parent_task(&h, key, "parent-later", None, json!({})).await;
    let caller = caller_of(&h, &parent, key);
    let task_id = start_child(&h, &caller, "finish-later").await;
    let seen = h
        .state
        .delegation
        .status(&caller, &task_id, Some(Duration::from_secs(30)))
        .await
        .unwrap();
    assert_eq!(seen["status"], "completed");
    assert!(!delivered(&h, &task_id).await);
    // 子の完了で起きる自動起床は、親が生きている間は見送る。
    assert_eq!(wake_requests(&h), 0);

    parent.wait_end().await;
    for _ in 0..100 {
        if delivered(&h, &task_id).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(delivered(&h, &task_id).await);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(wake_requests(&h), 0);
    assert!(
        h.state
            .delegation
            .take_notices("admin", key)
            .commit()
            .is_empty()
    );
    assert!(!send_next(&h, key).await.contains("<agent-notification>"));
}

/// R3d: 待ちの上限は 45 秒。長く指定しても、子が走っていれば `running` で返る。
#[tokio::test(start_paused = true)]
async fn a_status_wait_is_capped_at_45_seconds() {
    let h = harness();
    let key = "capped-wait";
    let parent = start_parent(&h, key, json!({})).await;
    let caller = caller_of(&h, &parent, key);
    let task_id = start_child(&h, &caller, "hang").await;
    let started = tokio::time::Instant::now();
    let status = h
        .state
        .delegation
        .status(&caller, &task_id, Some(Duration::from_secs(300)))
        .await
        .unwrap();
    assert_eq!(status["status"], "running");
    assert_eq!(started.elapsed().as_secs(), 45);
    end_parent(&h, &parent).await;
}

/// R1: 親が生きている間に子が完了し、そのあと親が終わると、起床して未配送が残らない。
#[tokio::test(start_paused = true)]
async fn a_child_finishing_under_a_live_parent_wakes_it_after_the_parent_ends() {
    let h = harness();
    let key = "finished-under-live-parent";
    let parent = start_parent(&h, key, json!({})).await;
    let caller = caller_of(&h, &parent, key);
    let task_id = start_child(&h, &caller, "finish-later").await;
    h.until_running(0).await;
    assert_eq!(wake_requests(&h), 0);
    end_parent(&h, &parent).await;
    let request = wake_request(&h).await;
    assert!(task_of(&request).contains(&task_id));
    assert!(
        h.state
            .delegation
            .take_notices("admin", key)
            .commit()
            .is_empty()
    );
    until(|| h.state.turns.reserve("admin", key).is_ok()).await;
    assert!(delivered(&h, &task_id).await);
}

/// R4: 親が結果を見て印が付いている間は、起床も別の取り出しも通知を持ち去らない。
/// 親が完了で終わらなければ、通知はちょうど 1 件で戻る。
#[tokio::test(start_paused = true)]
async fn a_claimed_notice_is_neither_woken_nor_taken_and_returns_once() {
    let h = harness();
    let key = "claim-race";
    let parent = start_parent(&h, key, json!({})).await;
    let caller = caller_of(&h, &parent, key);
    let task_id = start_child(&h, &caller, "finish-later").await;
    let seen = h
        .state
        .delegation
        .status(&caller, &task_id, Some(Duration::from_secs(30)))
        .await
        .unwrap();
    assert_eq!(seen["status"], "completed");

    assert!(
        h.state
            .delegation
            .try_wake(&h.state, "admin", key)
            .is_none()
    );
    assert!(
        h.state
            .delegation
            .take_notices("admin", key)
            .commit()
            .is_empty()
    );
    assert_eq!(wake_requests(&h), 0);

    end_parent(&h, &parent).await;
    until(|| h.state.delegation.is_held("admin", key)).await;
    let back = h.state.delegation.take_notices("admin", key).commit();
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].task_id, task_id);
    assert!(
        h.state
            .delegation
            .take_notices("admin", key)
            .commit()
            .is_empty()
    );
}

/// `cancel_agent` の結果も同じ印になる。親が完了で終われば確定し、完了以外なら通知が戻る。
#[tokio::test(start_paused = true)]
async fn a_cancel_result_is_confirmed_by_a_completed_parent_and_returned_by_a_failed_one() {
    for completes in [true, false] {
        let h = harness();
        let key = "cancel-claim";
        let parent = if completes {
            start_parent_task(&h, key, "parent-later", None, json!({})).await
        } else {
            start_parent(&h, key, json!({})).await
        };
        let caller = caller_of(&h, &parent, key);
        let task_id = start_child(&h, &caller, "hang").await;
        let cancelled = h.state.delegation.cancel(&caller, &task_id).await.unwrap();
        assert_eq!(cancelled["status"], "cancelled");
        assert!(!delivered(&h, &task_id).await, "completes={completes}");
        assert_eq!(wake_requests(&h), 0);

        if completes {
            parent.wait_end().await;
            for _ in 0..100 {
                if delivered(&h, &task_id).await {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(delivered(&h, &task_id).await);
            tokio::time::sleep(Duration::from_secs(5)).await;
            assert_eq!(wake_requests(&h), 0);
            assert!(
                h.state
                    .delegation
                    .take_notices("admin", key)
                    .commit()
                    .is_empty()
            );
        } else {
            end_parent(&h, &parent).await;
            until(|| h.state.delegation.is_held("admin", key)).await;
            assert!(!delivered(&h, &task_id).await);
            assert_eq!(wake_requests(&h), 0, "a failed parent is not resumed");
            let text = send_next(&h, key).await;
            assert!(text.contains(&task_id), "{text}");
            assert!(text.contains("<status>cancelled</status>"), "{text}");
        }
    }
}
