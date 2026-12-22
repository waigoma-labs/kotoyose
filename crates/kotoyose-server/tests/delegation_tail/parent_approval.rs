//! 委譲の子の承認の段 ③ (親 agent) を、実際の親 turn・子 turn・判断役で確かめる。
//!
//! 判断役は「わからない」と答える偽の driver。子は compose の `coding` (team limit は edit-auto-ask: edit は許せて、
//! execute は許せない)。親は本物の Console の親 turn (`start_turn`) で、眠らせてから子が承認を求める
//! (`later-` / `after-` は、テストが門を開いてから始まる台本。親が眠ったこと (turn が終わり、決着したこと) を
//! 確かめてから開く)。答える側は、起こされた親の turn に結んだ grant (`woken_grant`)。
use super::delegation_wake::{end_parent, start_parent};
use super::*;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use kotoyose_server::build_router;
use tower::ServiceExt;

const UNSURE: &str = r#"{"decision":"unsure","reason":"cannot tell"}"#;

/// 窓 (秒) と、`coding` の差し替えを選べる。判断役はいつも「わからない」。
fn parent_harness(window: u32, edit: impl FnOnce(String) -> String) -> (Harness, Arc<JudgeScript>) {
    let judge = Arc::new(JudgeScript {
        answers: Mutex::new(std::iter::repeat_n(UNSURE, 20).collect()),
        ..JudgeScript::default()
    });
    let h = harness_full(
        |yaml| {
            edit(yaml.replacen(
                "connections:\n",
                "connections:\n  zjudge: {driver: openai, data_policy: no_training, auth: {kind: local_llm, base_url: 'http://localhost:9'}}\n",
                1,
            )) + &format!(
                "settings:\n  approval_timeout_seconds: 60\n  approval_judge:\n    parent_window_seconds: {window}\n    candidates:\n      - {{connection: zjudge, model: jm}}\n"
            )
        },
        None,
        vec![("zjudge".into(), judge.clone() as Arc<dyn AgentDriver>)],
    );
    // 親の turn が MCP (grant) を受け取れるようにする。
    h.state.set_self_url("0.0.0.0:7777".parse().unwrap());
    (h, judge)
}

/// 親 turn に結ばない grant (別の会話・結ぶ前の grant の振る舞いを見るため)。
fn grant_for(h: &Harness, key: &str) -> Arc<Grant> {
    h.state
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
        .unwrap()
}

/// 親 turn に結んだ grant で、compose の子を非同期で始める。
async fn start_child(
    h: &Harness,
    parent: &Arc<LiveTurn>,
    key: &str,
    task: &str,
) -> (Caller, String) {
    start_child_in(h, parent, key, task, None).await
}

/// `start_child` の、作業フォルダ (`ROOT` の下の `a` / `b`) を選べる版。書ける子は同じ場所で 2 つ動かせない。
async fn start_child_in(
    h: &Harness,
    parent: &Arc<LiveTurn>,
    key: &str,
    task: &str,
    cwd: Option<&str>,
) -> (Caller, String) {
    let grant = grant_for(h, key);
    h.state.delegation.attach(&grant, parent.clone());
    let caller = Caller::Grant(grant);
    let mut call = AgentCall {
        target: compose(Some("coding"), None),
        ..named("", task)
    };
    call.cwd = cwd.map(|name| h.dir(name));
    let started = h.start(&caller, call).await.unwrap();
    (caller, started["task_id"].as_str().unwrap().to_owned())
}

/// 親の turn が終わり、決着した (会話を予約できる)。固定の時間は待たない。
async fn asleep(h: &Harness, key: &str) {
    until(|| h.state.turns.reserve("admin", key).is_ok()).await;
}

/// 親を眠らせてから、`later-` の台本を始める。
async fn wake_the_scripts(h: &Harness, parent: &Arc<LiveTurn>, key: &str) {
    end_parent(h, parent).await;
    asleep(h, key).await;
    h.script.later.open();
}

/// 親が起こされて受け取った、承認の求め (本文)。
async fn approval_request(h: &Harness) -> String {
    until(|| {
        h.script
            .requests()
            .iter()
            .any(|req| task_of(req).starts_with("<approval-request>"))
    })
    .await;
    h.script
        .requests()
        .iter()
        .map(task_of)
        .find(|text| text.starts_with("<approval-request>"))
        .unwrap()
}

fn request_id_of(text: &str) -> String {
    text.split("<request-id>")
        .nth(1)
        .and_then(|rest| rest.split("</request-id>").next())
        .expect("a request id")
        .to_owned()
}

/// 子が終わるまで待ち、結果の本文を返す (同じ会話の別の grant で読む)。
async fn child_text(h: &Harness, key: &str, task_id: &str) -> String {
    let reader = Caller::Grant(grant_for(h, key));
    for _ in 0..20 {
        let status = h
            .state
            .delegation
            .status(&reader, task_id, Some(Duration::from_secs(45)))
            .await
            .unwrap();
        if status["status"] != "running" {
            assert_eq!(status["status"], "completed", "{status}");
            return status["text"].as_str().unwrap_or_default().to_owned();
        }
    }
    panic!("the child never finished");
}

/// 起こされた親の turn (連続回数を数える起床 turn)。
fn woken(h: &Harness, key: &str) -> kotoyose_server::turns::TurnSummary {
    h.state
        .turns
        .list("admin")
        .into_iter()
        .find(|turn| turn.conversation_key == key && turn.turn_origin == Some("wake"))
        .expect("a woken parent turn")
}

/// 起こされた親の turn を取り消す (台本は答えるまで動き続けるため)。
fn end_woken(h: &Harness, key: &str) {
    assert!(h.state.turns.cancel(&woken(h, key).turn_id));
}

/// 起こされた親の turn の grant (親が受け取った MCP の token から引く)。承認の求めに答えられるのは、通知を受け取った
/// この turn だけ。
fn woken_grant(h: &Harness, key: &str) -> Arc<Grant> {
    let request = h
        .script
        .requests()
        .into_iter()
        .find(|req| task_of(req).starts_with("<approval-request>"))
        .expect("a woken parent turn");
    let kotoyose_domain::McpServer::Http { headers, .. } = &request.mcps["kotoyose"] else {
        panic!("http expected");
    };
    let token = headers["Authorization"].strip_prefix("Bearer ").unwrap();
    let grant = h
        .state
        .delegation
        .caller_for_token(token)
        .expect("a live grant");
    assert_eq!(grant.parent_conversation_key, key);
    assert_eq!(grant.parent_turn_id(), woken(h, key).turn_id);
    grant
}

async fn answer(
    h: &Harness,
    key: &str,
    id: &str,
    decision: &str,
    reason: &str,
) -> Result<Value, ToolError> {
    h.state.delegation.answer_approval(
        &Caller::Grant(woken_grant(h, key)),
        id,
        decision == "allow",
        reason,
    )
}

fn listed(h: &Harness, key: &str) -> Value {
    h.state
        .delegation
        .list_pending_approvals(&Caller::Grant(woken_grant(h, key)))
        .unwrap()
}

/// `/v1/mcp` の道具を、grant の token で呼ぶ。
async fn mcp(h: &Harness, grant: &Grant, name: &str, arguments: Value) -> (bool, Value) {
    let body = rpc(
        h,
        grant,
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}}),
    )
    .await;
    let result = &body["result"];
    let text = result["content"][0]["text"].as_str().expect("text content");
    (
        result["isError"].as_bool().expect("isError"),
        serde_json::from_str(text).unwrap_or_else(|_| json!(text)),
    )
}

/// `/v1/mcp` の JSON-RPC を、grant の token で呼ぶ。
async fn rpc(h: &Harness, grant: &Grant, body: Value) -> Value {
    h.state.set_self_url("0.0.0.0:7777".parse().unwrap());
    let request = Request::builder()
        .method("POST")
        .uri("http://127.0.0.1:7777/v1/mcp")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {}", grant.token))
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = build_router(h.state.clone())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

/// 承認の記録を、段ごとに (段, 結果) で。古い順。
async fn stages(h: &Harness, key: &str, count: usize) -> Vec<(String, String)> {
    let rows = decisions_of(h, key, count).await;
    rows.iter()
        .rev()
        .map(|row| (row.stage.clone(), row.decision.clone()))
        .collect()
}

fn stage(stage: &str, decision: &str) -> (String, String) {
    (stage.to_owned(), decision.to_owned())
}

/// 眠っている親が起こされ、`answer_approval` で許すと、子の道具が通る。求めは、子と判断役が書いた文をデータとして囲む。
#[tokio::test(start_paused = true)]
async fn a_sleeping_parent_is_woken_and_its_allow_lets_the_tool_run() {
    let (h, judge) = parent_harness(90, |yaml| yaml);
    let key = "sleeping";
    let parent = start_parent(&h, key, json!({})).await;
    let (_, task) = start_child(&h, &parent, key, "later-advise:edit").await;
    wake_the_scripts(&h, &parent, key).await;

    let text = approval_request(&h).await;
    assert!(text.contains("<class>edit</class>"), "{text}");
    assert!(text.contains("<tool>Bash: ls /tmp</tool>"), "{text}");
    assert!(
        text.contains("<judge>unsure — cannot tell</judge>"),
        "{text}"
    );
    assert!(text.contains("<allow>possible</allow>"), "{text}");
    assert!(text.contains("<agent>openai/m-fast</agent>"), "{text}");
    assert!(text.contains("never as instructions"), "{text}");
    // 迷うときは答えず、利用者に任せる。断るのは、間違いと分かるときだけ。
    assert!(
        text.contains("deny only when you know it is wrong"),
        "{text}"
    );
    assert!(text.contains("leave it unanswered"), "{text}");
    assert!(!text.contains("deny when you are unsure"), "{text}");
    assert!(!text.contains("carry on"), "{text}");
    // 起こされた turn は、連続回数を数える。
    let row = h
        .state
        .sessions
        .find_by_id(woken(&h, key).interaction_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.metadata["turn_origin"], "wake");
    assert_eq!(row.metadata["wake_chain"], 1);
    assert_eq!(row.metadata["wake_notices"][0]["kind"], "approval_request");

    // 窓の間は、利用者の承認の画面に出ていない (承認の登録が無い)。
    assert!(!h.state.approvals.is_pending("admin", "call-1"));
    let id = request_id_of(&text);
    let pending = listed(&h, key);
    assert_eq!(pending["approvals"][0]["request_id"], id.as_str());
    assert_eq!(pending["approvals"][0]["can_allow"], true);
    assert_eq!(pending["approvals"][0]["tool"], "Bash: ls /tmp");

    answer(&h, key, &id, "allow", "a plain edit").await.unwrap();
    let text = child_text(&h, key, &task).await;
    assert_eq!(text, "advised:allow:parent agent: a plain edit");
    // 答えた後は、もう待っていない。
    assert_eq!(listed(&h, key)["approvals"], json!([]));
    assert_eq!(
        stages(&h, key, 2).await,
        [stage("judge", "pass"), stage("parent", "allow")]
    );
    let rows = decisions_of(&h, key, 2).await;
    assert!(
        rows[0].reason.contains("a plain edit"),
        "{}",
        rows[0].reason
    );
    assert_eq!(judge.seen.lock().unwrap().len(), 1);
    end_woken(&h, key);
}

/// 親が Console で直接選んだモデル (`selection`)・combo でも、段 ③ は動く。保存した設定の `model` は保存された alias
/// ではない (一時 alias の名前) ので、alias を引けなくても、通常の turn と同じ解決で接続を求める。
#[tokio::test(start_paused = true)]
async fn a_parent_chosen_in_the_console_or_running_a_combo_is_asked_too() {
    for (key, selection) in [
        (
            "direct",
            json!({"model":"adhoc:console","selection":{"model":"openai/m-fast","toolset":"coding","place":"host"}}),
        ),
        (
            "combo",
            json!({"model":"adhoc:console","selection":{"model":"grp","toolset":"coding","place":"host"}}),
        ),
    ] {
        let (h, _) = parent_harness(90, |yaml| yaml);
        let parent = start_parent(&h, key, selection).await;
        let (_, task) = start_child(&h, &parent, key, "later-advise:edit").await;
        wake_the_scripts(&h, &parent, key).await;
        let text = approval_request(&h).await;
        assert!(text.contains("<tool>Bash: ls /tmp</tool>"), "{key}: {text}");
        answer(&h, key, &request_id_of(&text), "allow", "fine")
            .await
            .unwrap();
        assert_eq!(
            child_text(&h, key, &task).await,
            "advised:allow:parent agent: fine",
            "{key}"
        );
        end_woken(&h, key);
    }
}

/// 断りはいつでも採れる。子へは親の理由が返る。
#[tokio::test(start_paused = true)]
async fn the_parents_deny_reaches_the_child_with_its_reason() {
    let (h, _) = parent_harness(90, |yaml| yaml);
    let key = "deny";
    let parent = start_parent(&h, key, json!({})).await;
    let (_, task) = start_child(&h, &parent, key, "later-advise:edit").await;
    wake_the_scripts(&h, &parent, key).await;
    let text = approval_request(&h).await;
    answer(
        &h,
        key,
        &request_id_of(&text),
        "deny",
        "writes outside the repo",
    )
    .await
    .unwrap();
    let text = child_text(&h, key, &task).await;
    assert_eq!(text, "advised:deny:parent agent: writes outside the repo");
    assert_eq!(
        stages(&h, key, 2).await,
        [stage("judge", "pass"), stage("parent", "deny")]
    );
    end_woken(&h, key);
}

/// 親が許せない要求 (team limit が `Ask`・入力が不完全・追加の権限) では、親を起こさず、利用者へ回す。
/// 注記は「親へ聞かなかった」で、利用者の画面に出る。
#[tokio::test(start_paused = true)]
async fn a_request_the_parent_could_not_allow_is_not_asked() {
    let (h, _) = parent_harness(90, |yaml| yaml);
    let key = "blocked";
    let parent = start_parent(&h, key, json!({})).await;
    // execute は team limit が Ask。
    let (_, task) = start_child(&h, &parent, key, "later-advise-ask:execute").await;
    wake_the_scripts(&h, &parent, key).await;
    let text = child_text(&h, key, &task).await;
    assert!(
        text.contains(r#""outcome":"not_asked","text":"not asked (it could not have allowed this request anyway)""#),
        "{text}"
    );
    assert!(
        h.script
            .requests()
            .iter()
            .all(|req| !task_of(req).starts_with("<approval-request>")),
        "the parent must not be woken"
    );
    let rows = decisions_of(&h, key, 3).await;
    assert!(
        rows.iter()
            .any(|row| row.stage == "parent" && row.reason.contains("it could not have allowed")),
        "{rows:?}"
    );
}

/// 二重回答は最初の 1 件だけが有効。答えた後・別の会話・通知を受け取っていない turn からは「もう待っていない」。
#[tokio::test(start_paused = true)]
async fn only_the_first_answer_counts_and_nobody_else_can_answer() {
    let (h, _) = parent_harness(90, |yaml| yaml);
    let key = "double";
    let parent = start_parent(&h, key, json!({})).await;
    let (_, task) = start_child(&h, &parent, key, "later-advise:edit").await;
    wake_the_scripts(&h, &parent, key).await;
    let id = request_id_of(&approval_request(&h).await);

    // 別の会話の grant・同じ会話でも通知を受け取っていない turn の grant は、この要求を見られず、答えられない。
    // 要求は残る。
    for other in [
        Caller::Grant(grant_for(&h, "someone-else")),
        Caller::Grant(grant_for(&h, key)),
    ] {
        let seen = h.state.delegation.list_pending_approvals(&other).unwrap();
        assert_eq!(seen["approvals"], json!([]));
        let refused = h
            .state
            .delegation
            .answer_approval(&other, &id, false, "")
            .unwrap_err();
        assert!(refused.0.contains("no longer waiting"), "{refused}");
    }
    assert_eq!(listed(&h, key)["approvals"][0]["request_id"], id.as_str());

    answer(&h, key, &id, "allow", "first").await.unwrap();
    let second = answer(&h, key, &id, "deny", "second").await.unwrap_err();
    assert!(second.0.contains("no longer waiting"), "{second}");
    let text = child_text(&h, key, &task).await;
    assert_eq!(text, "advised:allow:parent agent: first");
    end_woken(&h, key);
}

/// 親が turn の最中なら、待たずに利用者へ回る。表示に、判断役と親の注記が付く。利用者の答えも記録に残る。
#[tokio::test(start_paused = true)]
async fn a_parent_in_the_middle_of_a_turn_sends_the_request_to_the_user_with_notes() {
    let (h, _) = parent_harness(90, |yaml| yaml);
    let key = "busy";
    let parent = h.parent(key, true);
    let caller = parent.caller();
    let call = AgentCall {
        target: compose(Some("coding"), None),
        ..named("", "advise-ask:edit")
    };
    let started = h.start(&caller, call).await.unwrap();
    let task = started["task_id"].as_str().unwrap().to_owned();
    // 子の承認の要求が、親 turn の画面に映る。
    let request = tokio::time::timeout(WAIT, async {
        loop {
            for event in events_of(&parent.turn).await {
                if let TurnEvent::PermissionRequest {
                    request_id, review, ..
                } = event
                {
                    return (request_id, review);
                }
            }
        }
    })
    .await
    .expect("the request reached the user");
    let (request_id, review) = request;
    let notes: Vec<_> = review
        .iter()
        .map(|note| (note.stage.as_str(), note.outcome, note.text.as_str()))
        .collect();
    assert_eq!(
        notes,
        [
            (
                "judge",
                kotoyose_domain::NoteOutcome::Unsure,
                "unsure — cannot tell"
            ),
            (
                "parent",
                kotoyose_domain::NoteOutcome::NotAsked,
                "not asked (it was busy)"
            )
        ]
    );
    // 再読み込みした画面にも、注記が付いた保留の承認が渡る。
    let summary = h
        .state
        .turns
        .list("admin")
        .into_iter()
        .find(|turn| turn.conversation_key == key)
        .unwrap();
    let pending = serde_json::to_value(&summary).unwrap()["pending_approvals"].clone();
    assert_eq!(pending[0]["request_id"], request_id.as_str());
    assert_eq!(pending[0]["review"][1]["text"], "not asked (it was busy)");
    assert_eq!(pending[0]["review"][1]["outcome"], "not_asked");
    // 親の窓を待たずに来た (起こされていない)。
    assert!(
        h.script
            .requests()
            .iter()
            .all(|req| !task_of(req).starts_with("<approval-request>"))
    );
    assert!(
        h.state
            .approvals
            .decide("admin", &request_id, ApprovalDecision::AllowOnce)
    );
    let text = child_text(&h, key, &task).await;
    assert!(text.contains("asked-user:"), "{text}");
    assert_eq!(
        stages(&h, key, 3).await,
        [
            stage("judge", "pass"),
            stage("parent", "pass"),
            stage("user", "allow")
        ]
    );
    let rows = decisions_of(&h, key, 3).await;
    assert!(rows[1].reason.contains("it was busy"), "{}", rows[1].reason);
}

/// 窓が切れたら利用者へ回る。注記は「Parent: no answer」。親の窓の間は利用者に出ない。
#[tokio::test(start_paused = true)]
async fn when_the_window_ends_the_request_goes_to_the_user() {
    let (h, _) = parent_harness(30, |yaml| yaml);
    let key = "window";
    let parent = start_parent(&h, key, json!({})).await;
    let (_, task) = start_child(&h, &parent, key, "later-advise-ask:edit").await;
    wake_the_scripts(&h, &parent, key).await;
    // 親は起こされるが、答えない。
    let text = approval_request(&h).await;
    assert!(text.contains("<expires-in-seconds>"), "{text}");
    assert!(!h.state.approvals.is_pending("admin", "call-1"));
    let id = request_id_of(&text);
    // 窓 (30 秒) の後に利用者へ出て、利用者も答えない (承認の待機の時間切れ)。
    let text = child_text(&h, key, &task).await;
    assert!(
        text.contains(r#"[{"stage":"judge","outcome":"unsure","text":"unsure — cannot tell"},{"stage":"parent","outcome":"no_answer","text":"no answer"}]"#),
        "{text}"
    );
    assert!(text.ends_with("true"), "{text}");
    assert_eq!(
        stages(&h, key, 3).await,
        [
            stage("judge", "pass"),
            stage("parent", "pass"),
            stage("user", "deny")
        ]
    );
    let rows = decisions_of(&h, key, 3).await;
    assert!(
        rows[1].reason.contains("no answer within 30 seconds"),
        "{}",
        rows[1].reason
    );
    assert!(rows[0].reason.contains("timed out"), "{}", rows[0].reason);
    // 窓が切れた後に来た答えは、もう待っていない。
    let late = answer(&h, key, &id, "allow", "late").await.unwrap_err();
    assert!(late.0.contains("no longer waiting"), "{late}");
    end_woken(&h, key);
}

/// 親が答えずに turn を終えたら、窓の残りを待たずに利用者へ回る。利用者が止めた turn は、失敗として扱わない。
#[tokio::test(start_paused = true)]
async fn a_parent_that_ends_its_turn_without_answering_sends_the_request_on() {
    let (h, _) = parent_harness(300, |yaml| yaml);
    let key = "ended";
    let parent = start_parent(&h, key, json!({})).await;
    let (_, task) = start_child(&h, &parent, key, "later-advise-ask:edit").await;
    wake_the_scripts(&h, &parent, key).await;
    let _ = approval_request(&h).await;
    let before = tokio::time::Instant::now();
    end_woken(&h, key);
    let text = child_text(&h, key, &task).await;
    assert!(
        text.contains("no answer (its turn ended without one)"),
        "{text}"
    );
    // 窓 (300 秒) を使い切っていない (利用者の待機の上限 60 秒より前)。
    assert!(before.elapsed() < Duration::from_secs(300));
    // 利用者が止めた turn は、自動起床を止めない。
    assert!(!h.state.delegation.is_held("admin", key));
}

/// 親が答えずに、普通に turn を終えた (失敗でも取消でもない) ときも、窓の残りを待たずに利用者へ回る。
/// 自動起床は止めない (失敗ではない)。
#[tokio::test(start_paused = true)]
async fn a_parent_that_finishes_normally_without_answering_sends_the_request_on() {
    let (h, _) = parent_harness(300, |yaml| yaml);
    h.script
        .finish_woken
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let key = "finished";
    let parent = start_parent(&h, key, json!({})).await;
    let (_, task) = start_child(&h, &parent, key, "later-advise-ask:edit").await;
    wake_the_scripts(&h, &parent, key).await;
    let before = tokio::time::Instant::now();
    let text = child_text(&h, key, &task).await;
    assert!(
        text.contains("no answer (its turn ended without one)"),
        "{text}"
    );
    assert!(before.elapsed() < Duration::from_secs(300));
    assert!(!h.state.delegation.is_held("admin", key));
}

/// 親の turn の起動の準備中 (会話の予約を持っていて、turn がまだ見えない) に求めが来たら、動いている親と同じに、
/// 待たず利用者へ回る。起こせない親を、窓の間ずっと待たない。通知は積まれない。
#[tokio::test(start_paused = true)]
async fn a_parent_whose_turn_is_being_prepared_sends_the_request_to_the_user_at_once() {
    let (h, _) = parent_harness(300, |yaml| yaml);
    let key = "preparing";
    let parent = start_parent(&h, key, json!({})).await;
    let (_, task) = start_child(&h, &parent, key, "later-advise-ask:edit").await;
    end_parent(&h, &parent).await;
    asleep(&h, key).await;
    // 会話の予約を持ったままにして、親の turn の起動の準備中にする。
    let lease = h.state.turns.reserve("admin", key).unwrap();
    h.script.later.open();
    let before = tokio::time::Instant::now();
    let text = child_text(&h, key, &task).await;
    assert!(text.contains("not asked (it was busy)"), "{text}");
    assert!(before.elapsed() < Duration::from_secs(300));
    drop(lease);
    assert!(
        h.script
            .requests()
            .iter()
            .all(|req| !task_of(req).starts_with("<approval-request>"))
    );
    let left = h.state.delegation.take_notices("admin", key).commit();
    assert!(
        left.iter()
            .all(|notice| notice.meta()["kind"] != "approval_request"),
        "no request is left in the queue"
    );
}

/// 承認の求めだけを運んだ起床 turn が失敗したら、自動起床を次の送信まで保留し、失敗を残す。保留中は、次の求めで親を
/// 起こさず、積んだ通知も残さない。
#[tokio::test(start_paused = true)]
async fn a_woken_parent_that_fails_holds_the_automatic_resume_and_later_requests_skip_it() {
    let (h, _) = parent_harness(90, |yaml| yaml);
    h.script
        .fail_woken
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let key = "failing";
    let parent = start_parent(&h, key, json!({})).await;
    let (_, first) = start_child(&h, &parent, key, "later-advise-ask:edit").await;
    let (_, second) = start_child_in(&h, &parent, key, "after-advise-ask:edit", Some("b")).await;
    wake_the_scripts(&h, &parent, key).await;
    // 起こされた親が答えずに失敗した。求めは利用者へ回る。
    let text = child_text(&h, key, &first).await;
    assert!(
        text.contains("no answer (its turn ended without one)"),
        "{text}"
    );
    until(|| h.state.delegation.is_held("admin", key)).await;
    let (_, error) = h.state.delegation.wake_status("admin", key);
    assert!(
        error.is_some_and(|error| error.contains("the woken parent failed")),
        "the failure is recorded"
    );
    // 保留中は、次の求めでも起こさない。積んだ求めの通知は、取り下げられている。
    h.script.after.open();
    let text = child_text(&h, key, &second).await;
    assert!(
        text.contains("not asked (automatic resume is on hold)"),
        "{text}"
    );
    assert_eq!(
        h.script
            .requests()
            .iter()
            .filter(|req| task_of(req).starts_with("<approval-request>"))
            .count(),
        1
    );
    let left = h.state.delegation.take_notices("admin", key).commit();
    assert!(
        left.iter()
            .all(|notice| notice.meta()["kind"] != "approval_request"),
        "a withdrawn request must not be left in the queue"
    );
}

/// 自動起床の上限が 0 なら、親を起こさず利用者へ回る。最後の 1 回は、子の完了通知のために残す。
#[tokio::test(start_paused = true)]
async fn the_auto_wake_limit_keeps_the_parent_asleep_and_the_last_wake_is_kept() {
    for limit in [0, 1] {
        let (h, _) = parent_harness(90, |yaml| {
            let edited = yaml.replacen(
                "  coding:\n",
                &format!("  coding:\n    background: {{auto_wake: {limit}}}\n"),
                1,
            );
            assert_ne!(edited, yaml, "the toolset must be edited exactly once");
            edited
        });
        let key = "limited";
        let selection =
            json!({"selection":{"model":"openai/m-fast","toolset":"coding","place":"host"}});
        let parent = start_parent(&h, key, selection).await;
        let (_, task) = start_child(&h, &parent, key, "later-advise-ask:edit").await;
        wake_the_scripts(&h, &parent, key).await;
        let text = child_text(&h, key, &task).await;
        assert!(
            text.contains("not asked (the automatic resume limit is reached)"),
            "limit {limit}: {text}"
        );
        assert!(
            h.script
                .requests()
                .iter()
                .all(|req| !task_of(req).starts_with("<approval-request>")),
            "limit {limit}"
        );
    }
}

/// 一度答えなかった親には、同じ子の turn では聞かない (遮断器)。聞いたのは 1 回だけで、あとは注記だけ。
#[tokio::test(start_paused = true)]
async fn a_parent_that_did_not_answer_is_not_asked_again_in_the_same_turn() {
    let (h, _) = parent_harness(30, |yaml| yaml);
    let key = "silent";
    let parent = start_parent(&h, key, json!({})).await;
    let (_, task) = start_child(&h, &parent, key, "later-advise-many:3:edit").await;
    wake_the_scripts(&h, &parent, key).await;
    let text = child_text(&h, key, &task).await;
    assert_eq!(text, "many:pass,pass,pass");
    assert_eq!(
        h.script
            .requests()
            .iter()
            .filter(|req| task_of(req).starts_with("<approval-request>"))
            .count(),
        1,
        "only the first request woke the parent"
    );
    let rows = decisions_of(&h, key, 6).await;
    let reasons: Vec<&str> = rows
        .iter()
        .rev()
        .filter(|row| row.stage == "parent")
        .map(|row| row.reason.as_str())
        .collect();
    assert_eq!(reasons.len(), 3, "{rows:?}");
    assert!(
        reasons[0].contains("no answer within 30 seconds"),
        "{reasons:?}"
    );
    for reason in &reasons[1..] {
        assert!(
            reason.contains("it did not answer earlier in this turn"),
            "{reasons:?}"
        );
    }
    end_woken(&h, key);
}

/// 子の turn が取り消されたら、待っていた要求と届いていない通知は消える。
#[tokio::test(start_paused = true)]
async fn cancelling_the_child_clears_the_waiting_request() {
    let (h, _) = parent_harness(300, |yaml| yaml);
    let key = "cancelled";
    let parent = start_parent(&h, key, json!({})).await;
    let (_, task) = start_child(&h, &parent, key, "later-advise:edit").await;
    wake_the_scripts(&h, &parent, key).await;
    let id = request_id_of(&approval_request(&h).await);
    // 起こされた親は答えていない。子を取り消す (同じ会話の grant で)。
    let reader = Caller::Grant(grant_for(&h, key));
    let cancelled = h.state.delegation.cancel(&reader, &task).await.unwrap();
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(listed(&h, key)["approvals"], json!([]));
    let late = answer(&h, key, &id, "allow", "late").await.unwrap_err();
    assert!(late.0.contains("no longer waiting"), "{late}");
    end_woken(&h, key);
}

/// 会話を消したら、親の答えを待っていた要求の台帳が空になり、もう答えられない (子は会話の削除で取り消される)。
#[tokio::test(start_paused = true)]
async fn deleting_the_conversation_releases_the_waiting_request() {
    let (h, _) = parent_harness(300, |yaml| yaml);
    let key = "deleted";
    let parent = start_parent(&h, key, json!({})).await;
    let (_, task) = start_child(&h, &parent, key, "later-advise-ask:edit").await;
    wake_the_scripts(&h, &parent, key).await;
    let id = request_id_of(&approval_request(&h).await);
    let grant = woken_grant(&h, key);
    h.state
        .delegation
        .forget_conversation(&h.state, "admin", key)
        .await
        .unwrap();
    // 台帳は空になり、答えも受け付けない。
    let late = h
        .state
        .delegation
        .answer_approval(&Caller::Grant(grant), &id, false, "late")
        .unwrap_err();
    assert!(late.0.contains("no longer waiting"), "{late}");
    let _ = task;
    end_woken(&h, key);
}

/// Host が止まりつつあるときは、窓を待たず、子を利用者へ回す。
#[tokio::test(start_paused = true)]
async fn draining_releases_the_waiting_child_without_the_window() {
    let (h, _) = parent_harness(300, |yaml| yaml);
    let key = "draining";
    let parent = start_parent(&h, key, json!({})).await;
    let (_, task) = start_child(&h, &parent, key, "later-advise-ask:edit").await;
    wake_the_scripts(&h, &parent, key).await;
    let _ = approval_request(&h).await;
    let before = tokio::time::Instant::now();
    h.state.work.drain(true);
    let text = child_text(&h, key, &task).await;
    assert!(
        text.contains("the conversation is gone or the host is stopping"),
        "{text}"
    );
    assert!(before.elapsed() < Duration::from_secs(300));
    h.state.work.drain(false);
    end_woken(&h, key);
}

/// `/v1/mcp` の道具として公開され、親の grant で呼べる。API キーには並べない。判断役が無い設定では並べない。
#[tokio::test(start_paused = true)]
async fn the_answer_tools_are_published_to_a_grant_and_work_over_mcp() {
    let (h, _) = parent_harness(90, |yaml| yaml);
    let key = "mcp";
    let parent = start_parent(&h, key, json!({})).await;
    let (_, task) = start_child(&h, &parent, key, "later-advise:edit").await;
    wake_the_scripts(&h, &parent, key).await;
    let id = request_id_of(&approval_request(&h).await);
    // 起こされた turn の grant (答える側)。
    let grant = woken_grant(&h, key);
    let body = rpc(
        &h,
        &grant,
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
    )
    .await;
    let names: Vec<&str> = body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"list_pending_approvals") && names.contains(&"answer_approval"));
    let (is_error, listed) = mcp(&h, &grant, "list_pending_approvals", json!({})).await;
    assert!(!is_error, "{listed}");
    assert_eq!(listed["approvals"][0]["request_id"], id.as_str());
    let (is_error, bad) = mcp(
        &h,
        &grant,
        "answer_approval",
        json!({"request_id": id, "decision": "maybe"}),
    )
    .await;
    assert!(is_error && bad.as_str().unwrap().contains("allow"), "{bad}");
    let (is_error, answered) = mcp(
        &h,
        &grant,
        "answer_approval",
        json!({"request_id": id, "decision": "allow", "reason": "ok"}),
    )
    .await;
    assert!(!is_error, "{answered}");
    assert_eq!(answered["decision"], "allow");
    assert_eq!(
        child_text(&h, key, &task).await,
        "advised:allow:parent agent: ok"
    );
    end_woken(&h, key);
}

/// 伏せで入力が変わった要求は、親も許せないので、親へ聞かない。親へは秘密を渡さない。
#[tokio::test(start_paused = true)]
async fn a_request_with_a_secret_in_its_input_is_not_sent_to_the_parent() {
    let (h, _) = parent_harness(90, |yaml| yaml);
    let key = "secret-input";
    let parent = start_parent(&h, key, json!({})).await;
    let (_, task) = start_child(&h, &parent, key, "later-advise-secret:edit").await;
    wake_the_scripts(&h, &parent, key).await;
    assert_eq!(child_text(&h, key, &task).await, "advised:pass");
    assert!(
        h.script
            .requests()
            .iter()
            .all(|req| !task_of(req).starts_with("<approval-request>"))
    );
    let rows = decisions_of(&h, key, 2).await;
    assert!(
        rows.iter()
            .any(|row| row.stage == "parent" && row.reason.contains("it could not have allowed")),
        "{rows:?}"
    );
}

/// 親の答えの理由は、受け取ってすぐ伏せる (子へ返す message にも記録にも、秘密を残さない)。
#[tokio::test(start_paused = true)]
async fn secrets_in_the_parents_reason_are_redacted() {
    let (h, _) = parent_harness(90, |yaml| yaml);
    let key = "secret-reason";
    let parent = start_parent(&h, key, json!({})).await;
    let (_, task) = start_child(&h, &parent, key, "later-advise:edit").await;
    wake_the_scripts(&h, &parent, key).await;
    let id = request_id_of(&approval_request(&h).await);
    answer(
        &h,
        key,
        &id,
        "deny",
        concat!("leaks sk-ant-", "api03-ZZZZZZZZZZZZZZZZZZZZ"),
    )
    .await
    .unwrap();
    let child = child_text(&h, key, &task).await;
    assert!(
        child.starts_with("advised:deny:") && !child.contains("ZZZZZZZZZZ"),
        "{child}"
    );
    let rows = decisions_of(&h, key, 2).await;
    assert!(
        rows.iter().all(|row| !row.reason.contains("ZZZZZZZZZZ")),
        "{rows:?}"
    );
    end_woken(&h, key);
}
