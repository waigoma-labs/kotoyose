//! 途中指示 (steer) の試験。fake の claude / codex / ACP で、渡る・渡らない・キューへ戻るを確かめる。
#![cfg(unix)]
use super::common::*;
use futures_util::StreamExt;
use kotoyose_domain::{AuthConfig, Surface};
use kotoyose_runtime::{
    AcpDriver, AgentDriver, ApprovalDecision, ClaudeDriver, CodexDriver, NotSteerable,
    SteerFailure, SteerHandle, SteerProgress, SteerTicket, Steerable, TurnEvent, TurnRequest,
    TurnStream,
    steer::{self, SteerPolicy},
};
use std::time::Duration;

fn claude(binary: String) -> ClaudeDriver {
    ClaudeDriver {
        artifacts: false,
        binary,
        auth: AuthConfig::ApiKey {
            secret: None,
            env: None,
            base_url: None,
            keys: None,
        },
        env: Default::default(),
    }
}

fn codex(binary: String) -> CodexDriver {
    CodexDriver {
        binary,
        auth: AuthConfig::ApiKey {
            secret: None,
            env: None,
            base_url: None,
            keys: None,
        },
    }
}

/// API キーを解決済みにした request (claude / codex の fake に共通)。
/// 待ち時間を短くした方針 (ミリ秒)。
fn policy(start_grace_ms: u64, queued_wait_ms: u64) -> SteerPolicy {
    SteerPolicy {
        start_grace: Duration::from_millis(start_grace_ms),
        queued_wait: Duration::from_millis(queued_wait_ms),
        ..SteerPolicy::default()
    }
}

fn claude_request() -> TurnRequest {
    let mut req = request();
    req.resolved_secret = Some("key".into());
    req
}

/// `steer` の受け口を付けた request と、その送り口。
fn with_steer(mut req: TurnRequest, policy: Option<SteerPolicy>) -> (TurnRequest, SteerHandle) {
    let (handle, inbox) = match policy {
        Some(policy) => steer::channel_with(policy),
        None => steer::channel(),
    };
    req.steer = Some(inbox);
    (req, handle)
}

async fn wait_for(handle: &SteerHandle, want: Steerable) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while handle.steerable() != want {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never became {want:?}: {:?}", handle.steerable()));
}

/// ストリームを最後まで集める task。
fn drain(mut stream: TurnStream) -> tokio::task::JoinHandle<Vec<TurnEvent>> {
    tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut events = Vec::new();
            while let Some(event) = stream.next().await {
                events.push(event);
            }
            events
        })
        .await
        .expect("bounded test")
    })
}

fn steers(events: &[TurnEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::UserSteer { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn done_count(events: &[TurnEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, TurnEvent::Done { .. }))
        .count()
}

const CLAUDE_START: &str = r#"
v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id']}})
v=read();assert v['type']=='user'
emit({'type':'system','subtype':'init','session_id':'s'})
"#;

fn result(input: u32, output: u32, cost: f64) -> String {
    format!(
        "emit({{'type':'result','is_error':False,'session_id':'s','usage':{{'input_tokens':{input},'output_tokens':{output},'cache_read_input_tokens':{}}},'total_cost_usd':{cost}}})",
        input * 10
    )
}

#[tokio::test]
async fn claude_steer_after_a_tool_is_delivered_in_the_same_turn() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            r#"{CLAUDE_START}
emit({{'type':'assistant','uuid':'a1','message':{{'id':'m1','content':[{{'type':'tool_use','id':'t1','name':'Bash','input':{{'command':'sleep 1'}}}}]}}}})
v=read()
assert v['type']=='user' and v['priority']=='next' and v['message']['content']=='also say hi' and v['uuid']
assert 'origin' not in v and v['parent_tool_use_id'] is None
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'queued'}})
emit({{'type':'user','message':{{'content':[{{'type':'tool_result','tool_use_id':'t1','content':'done'}}]}}}})
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'started'}})
emit({{'type':'assistant','uuid':'a2','message':{{'id':'m2','content':[{{'type':'text','text':'hi'}}]}}}})
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'completed'}})
{}
"#,
            result(2, 3, 0.01)
        ),
    );
    let (req, handle) = with_steer(claude_request(), None);
    let events = drain(claude(binary).run_turn(req).await.unwrap());
    wait_for(&handle, Steerable::Yes).await;
    let mut ticket = handle.send("also say hi".into()).unwrap();
    assert_eq!(ticket.settled().await, Ok(()));
    let events = events.await.unwrap();
    success(&events, Some("s"));
    assert_eq!(done_count(&events), 1, "{events:?}");
    assert_eq!(steers(&events), ["also say hi"], "{events:?}");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TextDelta { text, .. } if text == "hi")),
        "{events:?}"
    );
    assert_eq!(handle.steerable(), Steerable::No(NotSteerable::Ended));
    assert_eq!(
        handle.send("late".into()).err(),
        Some(SteerFailure::NotSteerable(NotSteerable::Ended))
    );
}

#[tokio::test]
async fn claude_second_result_does_not_end_the_turn_and_both_answers_remain() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            r#"{CLAUDE_START}
emit({{'type':'assistant','uuid':'a1','message':{{'id':'m1','content':[{{'type':'text','text':'first answer'}}]}}}})
v=read()
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'queued'}})
{}
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'started'}})
emit({{'type':'assistant','uuid':'a2','message':{{'id':'m2','content':[{{'type':'text','text':'second answer'}}]}}}})
{}
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'completed'}})
"#,
            result(2, 3, 0.1),
            result(4, 5, 0.25)
        ),
    );
    let (req, handle) = with_steer(claude_request(), None);
    let turn_reference = req.turn_reference.clone();
    let events = drain(claude(binary).run_turn(req).await.unwrap());
    wait_for(&handle, Steerable::Yes).await;
    let mut ticket = handle.send("and a second thing".into()).unwrap();
    assert_eq!(ticket.settled().await, Ok(()));
    let events = events.await.unwrap();
    success(&events, Some("s"));
    assert_eq!(done_count(&events), 1, "{events:?}");
    assert!(
        matches!(events.last(), Some(TurnEvent::Done { .. })),
        "Done is the last event: {events:?}"
    );
    // 2 つの turn の本文が、空行 1 つを挟んで両方残る。
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "first answer\n\nsecond answer");
    // `UserSteer` は渡った時点 (`started`) で 1 件だけ、1 つ目の本文のあと・区切りと 2 つ目の本文の前に出る。
    assert_eq!(steers(&events), ["and a second thing"], "{events:?}");
    let at = |want: &dyn Fn(&TurnEvent) -> bool| events.iter().position(want).unwrap();
    let steer_at = at(&|e| matches!(e, TurnEvent::UserSteer { .. }));
    assert!(
        at(&|e| matches!(e, TurnEvent::TextDelta { text, .. } if text == "first answer"))
            < steer_at
    );
    assert!(steer_at < at(&|e| matches!(e, TurnEvent::TextDelta { text, .. } if text == "\n\n")));
    // 使用量は turn ごとの値を足し、費用は最新 (累積) の値。最後の Usage が合計になる。
    let Some(TurnEvent::Usage {
        prompt_tokens,
        completion_tokens,
        cache_read_tokens,
        cost_usd,
        ..
    }) = events
        .iter()
        .rev()
        .find(|event| matches!(event, TurnEvent::Usage { .. }))
    else {
        panic!("missing usage: {events:?}");
    };
    assert_eq!(
        (*prompt_tokens, *completion_tokens, *cache_read_tokens),
        (6, 8, 60)
    );
    assert_eq!(*cost_usd, Some(0.25));
    let _ = turn_reference;
}

#[tokio::test]
async fn claude_steer_that_never_starts_is_undelivered_and_the_turn_still_ends_once() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            r#"{CLAUDE_START}
emit({{'type':'assistant','uuid':'a1','message':{{'id':'m1','content':[{{'type':'text','text':'answer'}}]}}}})
v=read()
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'queued'}})
{}
import time
time.sleep(30)
"#,
            result(2, 3, 0.1)
        ),
    );
    let (req, handle) = with_steer(claude_request(), Some(policy(300, 5000)));
    let events = drain(claude(binary).run_turn(req).await.unwrap());
    wait_for(&handle, Steerable::Yes).await;
    let mut ticket = handle.send("never runs".into()).unwrap();
    assert_eq!(ticket.settled().await, Err(SteerFailure::NeverStarted));
    let events = events.await.unwrap();
    success(&events, Some("s"));
    assert_eq!(done_count(&events), 1, "{events:?}");
}

/// 承認待ちの最中に steer を書く。`hold` の間は承認を返さない。
async fn approval_case(steer_policy: Option<SteerPolicy>, hold: Duration) {
    let dir = tempfile::tempdir().unwrap();
    let got = dir.path().join("got-steer");
    let binary = script(
        dir.path(),
        &format!(
            r#"{CLAUDE_START}
emit({{'type':'control_request','request_id':'p1','request':{{'subtype':'can_use_tool','tool_name':'Read','tool_use_id':'t1','input':{{'file_path':'x'}}}}}})
seen=[]
while True:
    v=read()
    if v['type']=='control_response': break
    seen.append(v)
    open({got:?},'w').write('x')
assert len(seen)==1 and seen[0]['type']=='user' and seen[0]['priority']=='next', seen
assert v['response']['response']['behavior']=='allow'
import time
time.sleep(0.1)
emit({{'type':'command_lifecycle','command_uuid':seen[0]['uuid'],'state':'queued'}})
emit({{'type':'user','message':{{'content':[{{'type':'tool_result','tool_use_id':'t1','content':'x'}}]}}}})
emit({{'type':'command_lifecycle','command_uuid':seen[0]['uuid'],'state':'started'}})
emit({{'type':'assistant','uuid':'a2','message':{{'id':'m2','content':[{{'type':'text','text':'ok'}}]}}}})
{}
"#,
            result(1, 1, 0.01)
        ),
    );
    let (mut req, handle) = with_steer(claude_request(), steer_policy);
    let registry = approvals(&mut req);
    let mut stream = claude(binary).run_turn(req).await.unwrap();
    let mut events = Vec::new();
    let mut ticket = None;
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = stream.next().await {
            if let TurnEvent::PermissionRequest { request_id, .. } = &event {
                // 承認を待っている間に steer を送り、fake が受け取ったのを見てから承認を返す。
                ticket = Some(handle.send("while you wait".into()).unwrap());
                while !got.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                tokio::time::sleep(hold).await;
                assert!(registry.decide("owner", request_id, ApprovalDecision::AllowOnce));
            }
            events.push(event);
        }
    })
    .await
    .expect("bounded test");
    success(&events, Some("s"));
    assert_eq!(ticket.unwrap().settled().await, Ok(()));
}

#[tokio::test]
async fn claude_steer_is_written_while_waiting_for_an_approval() {
    approval_case(None, Duration::ZERO).await;
}

/// 承認の返事を待つ間は `queued` を読めないので、その間は `queued` の待ちを止める。
#[tokio::test]
async fn claude_queued_wait_pauses_while_an_approval_is_pending() {
    approval_case(Some(policy(15_000, 300)), Duration::from_millis(900)).await;
}

#[tokio::test]
async fn claude_cancel_closes_the_process_so_a_queued_steer_never_runs() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("steer-ran");
    let seen = dir.path().join("interrupt-seen");
    let binary = script(
        dir.path(),
        &format!(
            r#"{CLAUDE_START}
emit({{'type':'assistant','uuid':'a1','message':{{'id':'m1','content':[{{'type':'tool_use','id':'t1','name':'Bash','input':{{'command':'sleep 20'}}}}]}}}})
v=read()
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'queued'}})
# interrupt を受けても、積まれた steer は後で走り出す (実機は約 0.5 秒後)。受けたかどうかも記録する
line=sys.stdin.readline()
open({seen:?},'w').write(line)
import time
time.sleep(0.6)
open({marker:?},'w').write('ran')
"#
        ),
    );
    let (req, handle) = with_steer(claude_request(), None);
    let stream = claude(binary).run_turn(req).await.unwrap();
    // 先に購読を始め、steer が渡る手前まで進めてから止める。
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let consumer = tokio::spawn(async move {
        let mut stream = stream;
        tokio::select! {
            _ = async { while stream.next().await.is_some() {} } => {}
            _ = stopped => {}
        }
        // ストリームを捨てる = 取消。
    });
    wait_for(&handle, Steerable::Yes).await;
    let mut ticket = handle.send("do not run me".into()).unwrap();
    assert_eq!(ticket.accepted().await, SteerProgress::Accepted);
    stop.send(()).unwrap();
    consumer.await.unwrap();
    assert_eq!(ticket.settled().await, Err(SteerFailure::TurnEnded));
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(!marker.exists(), "the queued steer ran after the cancel");
    // 書いたのに `started` が来ていない steer があるときは、`interrupt` も送らずに閉じる。
    assert!(!seen.exists(), "an interrupt was sent");
}

#[tokio::test]
async fn claude_deadline_returns_the_steer_before_the_error_event() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            r#"{CLAUDE_START}
emit({{'type':'assistant','uuid':'a1','message':{{'id':'m1','content':[{{'type':'tool_use','id':'t1','name':'Bash','input':{{'command':'sleep 20'}}}}]}}}})
v=read()
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'queued'}})
import time
time.sleep(30)
"#
        ),
    );
    let mut req = claude_request();
    // 起動が遅れても steer を送れる長さ。送れたら、期限が来るまで待つ。
    req.timeout_seconds = 3;
    let (req, handle) = with_steer(req, None);
    let mut stream = claude(binary).run_turn(req).await.unwrap();
    let ticket = std::sync::Arc::new(std::sync::Mutex::new(None));
    let sender = {
        let ticket = ticket.clone();
        tokio::spawn(async move {
            wait_for(&handle, Steerable::Yes).await;
            *ticket.lock().unwrap() = Some(
                handle
                    .send("too late".into())
                    .expect("the steer is sent well before the deadline"),
            );
        })
    };
    let mut last = None;
    while let Some(event) = tokio::time::timeout(Duration::from_secs(10), stream.next())
        .await
        .expect("bounded test")
    {
        last = Some(event);
    }
    sender.await.unwrap();
    assert!(matches!(last, Some(TurnEvent::Error { .. })), "{last:?}");
    let ticket = ticket.lock().unwrap().take().unwrap();
    // 終端のイベントが届いた時点で、steer はもう「渡せなかった」になっている (送り手はキューへ戻せる)。
    assert_eq!(
        ticket.progress(),
        SteerProgress::Undelivered(SteerFailure::TurnEnded)
    );
}

#[tokio::test]
async fn claude_cancelled_steer_with_no_running_turn_ends_with_done_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            r#"{CLAUDE_START}
emit({{'type':'assistant','uuid':'a1','message':{{'id':'m1','content':[{{'type':'text','text':'answer'}}]}}}})
v=read()
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'queued'}})
{}
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'cancelled'}})
import time
time.sleep(30)
"#,
            result(2, 3, 0.1)
        ),
    );
    // 待ちの上限 (既定 15 秒) より前、`drain` の 10 秒の枠の中で終わること。
    let (req, handle) = with_steer(claude_request(), None);
    let events = drain(claude(binary).run_turn(req).await.unwrap());
    wait_for(&handle, Steerable::Yes).await;
    let mut ticket = handle.send("cancelled".into()).unwrap();
    assert_eq!(ticket.settled().await, Err(SteerFailure::Rejected));
    let events = events.await.unwrap();
    success(&events, Some("s"));
    assert_eq!(done_count(&events), 1, "{events:?}");
}

#[tokio::test]
async fn claude_a_long_second_turn_is_not_cut_by_the_start_wait() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            r#"{CLAUDE_START}
emit({{'type':'assistant','uuid':'a1','message':{{'id':'m1','content':[{{'type':'text','text':'first'}}]}}}})
a=read()
b=read()
emit({{'type':'command_lifecycle','command_uuid':a['uuid'],'state':'queued'}})
emit({{'type':'command_lifecycle','command_uuid':b['uuid'],'state':'queued'}})
{}
emit({{'type':'command_lifecycle','command_uuid':a['uuid'],'state':'started'}})
import time
# 2 つ目の turn が、待ちの上限 (0.3 秒) を超えて続く。b はまだ `started` に達しない
time.sleep(1.0)
emit({{'type':'command_lifecycle','command_uuid':b['uuid'],'state':'started'}})
emit({{'type':'assistant','uuid':'a2','message':{{'id':'m2','content':[{{'type':'text','text':'second'}}]}}}})
{}
"#,
            result(1, 1, 0.1),
            result(1, 1, 0.2)
        ),
    );
    let (req, handle) = with_steer(claude_request(), Some(policy(300, 5000)));
    let events = drain(claude(binary).run_turn(req).await.unwrap());
    wait_for(&handle, Steerable::Yes).await;
    let mut a = handle.send("a".into()).unwrap();
    let mut b = handle.send("b".into()).unwrap();
    assert_eq!(a.settled().await, Ok(()));
    assert_eq!(b.settled().await, Ok(()));
    let events = events.await.unwrap();
    success(&events, Some("s"));
    assert_eq!(done_count(&events), 1, "{events:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TurnEvent::TextDelta { text, .. } if text == "second")),
        "{events:?}"
    );
}

#[tokio::test]
async fn claude_cli_without_lifecycle_events_turns_steering_off() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            r#"{CLAUDE_START}
emit({{'type':'assistant','uuid':'a1','message':{{'id':'m1','content':[{{'type':'tool_use','id':'t1','name':'Bash','input':{{'command':'sleep 1'}}}}]}}}})
v=read()
import time
time.sleep(1.5)
emit({{'type':'user','message':{{'content':[{{'type':'tool_result','tool_use_id':'t1','content':'done'}}]}}}})
emit({{'type':'assistant','uuid':'a2','message':{{'id':'m2','content':[{{'type':'text','text':'ok'}}]}}}})
{}
"#,
            result(1, 1, 0.01)
        ),
    );
    let (req, handle) = with_steer(claude_request(), Some(policy(15_000, 300)));
    let events = drain(claude(binary).run_turn(req).await.unwrap());
    wait_for(&handle, Steerable::Yes).await;
    let mut ticket = handle.send("no lifecycle".into()).unwrap();
    // 書いたのに `queued` も来ない。CLI が走らせたかもしれないので、渡ったかは分からない。
    assert_eq!(ticket.settled().await, Err(SteerFailure::Unconfirmed));
    // この turn は、以後 steer を受けない。
    wait_for(&handle, Steerable::No(NotSteerable::Unsupported)).await;
    assert_eq!(
        handle.send("again".into()).err(),
        Some(SteerFailure::NotSteerable(NotSteerable::Unsupported))
    );
    let events = events.await.unwrap();
    success(&events, Some("s"));
    assert_eq!(done_count(&events), 1, "{events:?}");
}

#[tokio::test]
async fn claude_a_steer_that_fails_before_writing_does_not_fail_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            r#"{CLAUDE_START}
emit({{'type':'assistant','uuid':'a1','message':{{'id':'m1','content':[{{'type':'text','text':'answer'}}]}}}})
import time
time.sleep(0.8)
{}
"#,
            result(1, 1, 0.01)
        ),
    );
    // 送り口の上限を広げて、driver 側の上限 (`TEXT_MAX_BYTES`) で断らせる。
    let (req, handle) = with_steer(
        claude_request(),
        Some(SteerPolicy {
            text_max: usize::MAX,
            ..SteerPolicy::default()
        }),
    );
    let events = drain(claude(binary).run_turn(req).await.unwrap());
    wait_for(&handle, Steerable::Yes).await;
    let mut ticket = handle.send("x".repeat(steer::TEXT_MAX_BYTES + 1)).unwrap();
    assert_eq!(ticket.settled().await, Err(SteerFailure::TooLarge));
    let events = events.await.unwrap();
    success(&events, Some("s"));
    assert_eq!(done_count(&events), 1, "{events:?}");
}

/// fake が取り下げの要求を読み、CLI 2.1.355 と同じ形で確かめる部分。`c` が要求、`uuid` が対象。
const READ_CANCEL: &str = r#"
c=read()
assert c['type']=='control_request' and c['request']['subtype']=='cancel_async_message', c
uuid=c['request']['message_uuid']
"#;

/// 取り下げの応答。
fn cancel_reply(cancelled: &str) -> String {
    format!(
        "emit({{'type':'control_response','response':{{'subtype':'success','request_id':c['request_id'],'response':{{'cancelled':{cancelled},'message_uuid':uuid}}}}}})"
    )
}

async fn exists(path: &std::path::Path) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{path:?} never appeared"));
}

#[tokio::test]
async fn claude_a_queued_steer_is_withdrawn_and_never_delivered() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            r#"{CLAUDE_START}
emit({{'type':'assistant','uuid':'a1','message':{{'id':'m1','content':[{{'type':'tool_use','id':'t1','name':'Bash','input':{{'command':'sleep 1'}}}}]}}}})
v=read()
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'queued'}})
{READ_CANCEL}
assert uuid==v['uuid']
emit({{'type':'command_lifecycle','command_uuid':uuid,'state':'cancelled'}})
{}
emit({{'type':'user','message':{{'content':[{{'type':'tool_result','tool_use_id':'t1','content':'done'}}]}}}})
emit({{'type':'assistant','uuid':'a2','message':{{'id':'m2','content':[{{'type':'text','text':'ok'}}]}}}})
{}
"#,
            cancel_reply("True"),
            result(2, 3, 0.01)
        ),
    );
    let (req, handle) = with_steer(claude_request(), None);
    let events = drain(claude(binary).run_turn(req).await.unwrap());
    wait_for(&handle, Steerable::Yes).await;
    let mut ticket = handle.send("never mind".into()).unwrap();
    assert_eq!(ticket.accepted().await, SteerProgress::Accepted);
    assert!(ticket.withdrawable());
    assert!(ticket.withdraw());
    assert_eq!(ticket.settled().await, Err(SteerFailure::Withdrawn));
    let events = events.await.unwrap();
    success(&events, Some("s"));
    assert_eq!(done_count(&events), 1, "{events:?}");
    assert!(steers(&events).is_empty(), "{events:?}");
}

/// 「渡った」と競り合ったら CLI の答えに従う。応答と lifecycle がどちらの順で来ても、決着は渡った 1 回だけ。
#[tokio::test]
async fn claude_a_withdrawal_that_loses_the_race_is_delivered() {
    let started = "emit({'type':'command_lifecycle','command_uuid':v['uuid'],'state':'started'})";
    let refused = cancel_reply("False");
    for (first, second) in [(started, refused.as_str()), (refused.as_str(), started)] {
        let dir = tempfile::tempdir().unwrap();
        let binary = script(
            dir.path(),
            &format!(
                r#"{CLAUDE_START}
emit({{'type':'assistant','uuid':'a1','message':{{'id':'m1','content':[{{'type':'tool_use','id':'t1','name':'Bash','input':{{'command':'sleep 1'}}}}]}}}})
v=read()
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'queued'}})
{READ_CANCEL}
{first}
{second}
emit({{'type':'user','message':{{'content':[{{'type':'tool_result','tool_use_id':'t1','content':'done'}}]}}}})
{}
"#,
                result(2, 3, 0.01)
            ),
        );
        let (req, handle) = with_steer(claude_request(), None);
        let events = drain(claude(binary).run_turn(req).await.unwrap());
        wait_for(&handle, Steerable::Yes).await;
        let mut ticket = handle.send("too late".into()).unwrap();
        assert_eq!(ticket.accepted().await, SteerProgress::Accepted);
        assert!(ticket.withdraw());
        assert_eq!(ticket.settled().await, Ok(()));
        // 決着した後の取り下げは何も変えない。
        assert!(ticket.withdraw());
        assert_eq!(ticket.progress(), SteerProgress::Delivered);
        let events = events.await.unwrap();
        success(&events, Some("s"));
        assert_eq!(done_count(&events), 1, "{events:?}");
        assert_eq!(steers(&events), ["too late"], "{events:?}");
    }
}

#[tokio::test]
async fn claude_a_steer_withdrawn_before_it_is_written_is_never_written() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            r#"{CLAUDE_START}
v=read()
assert v['message']['content']=='keep', v
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'queued'}})
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'started'}})
{}
"#,
            result(1, 1, 0.01)
        ),
    );
    let (req, handle) = with_steer(claude_request(), None);
    let mut stream = claude(binary).run_turn(req).await.unwrap();
    wait_for(&handle, Steerable::Yes).await;
    // このテストの runtime は 1 スレッドなので、`await` を挟まない間、driver は受け口を読まない。
    let mut dropped = handle.send("drop".into()).unwrap();
    assert!(dropped.withdraw());
    assert_eq!(
        dropped.progress(),
        SteerProgress::Undelivered(SteerFailure::Withdrawn)
    );
    let mut kept = handle.send("keep".into()).unwrap();
    let mut events = Vec::new();
    while let Some(event) = tokio::time::timeout(Duration::from_secs(10), stream.next())
        .await
        .expect("bounded test")
    {
        events.push(event);
    }
    assert_eq!(kept.settled().await, Ok(()));
    assert_eq!(dropped.settled().await, Err(SteerFailure::Withdrawn));
    success(&events, Some("s"));
    assert_eq!(steers(&events), ["keep"], "{events:?}");
}

/// 承認の返事を待っている間に steer を送って取り下げる fake。`before_cancel` は steer を読んだ直後、
/// `answer` は取り下げの要求を読んだ直後 (まだ承認の返事を読む前)、`after` は承認の返事を読んだ後に走る。
fn approval_withdraw_script(
    dir: &std::path::Path,
    before_cancel: &str,
    answer: &str,
    after: &str,
) -> String {
    let got_steer = dir.join("got-steer");
    let got_cancel = dir.join("got-cancel");
    script(
        dir,
        &format!(
            r#"{CLAUDE_START}
def say(text):
    emit({{'type':'assistant','uuid':text,'message':{{'id':text,'content':[{{'type':'text','text':text}}]}}}})
def lifecycle(uuid,state):
    emit({{'type':'command_lifecycle','command_uuid':uuid,'state':state}})
emit({{'type':'control_request','request_id':'p1','request':{{'subtype':'can_use_tool','tool_name':'Read','tool_use_id':'t1','input':{{'file_path':'x'}}}}}})
v=read()
assert v['type']=='user', v
lifecycle(v['uuid'],'queued')
{before_cancel}
open({got_steer:?},'w').write('x')
{READ_CANCEL}
assert uuid==v['uuid']
open({got_cancel:?},'w').write('x')
{answer}
a=read()
assert a['type']=='control_response' and a['response']['response']['behavior']=='allow', a
{after}
"#
        ),
    )
}

/// 上の fake を動かし、承認を聞かれたら steer を送って取り下げ、`held` (承認を返さないまま確かめること) の後で
/// 承認する。
async fn run_approval_withdraw(
    dir: &std::path::Path,
    binary: String,
    held: impl AsyncFn(&mut SteerTicket),
) -> (Vec<TurnEvent>, SteerTicket) {
    let (mut req, handle) = with_steer(claude_request(), None);
    // 返事を返す前に確かめることがあるので、負荷で遅れても期限切れにならない長さにする。
    let registry = approvals_within(&mut req, Duration::from_secs(20));
    let mut stream = claude(binary).run_turn(req).await.unwrap();
    let mut events = Vec::new();
    let mut ticket = None;
    tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(event) = stream.next().await {
            if let TurnEvent::PermissionRequest { request_id, .. } = &event {
                let mut sent = handle.send("while you wait".into()).unwrap();
                exists(&dir.join("got-steer")).await;
                assert!(sent.withdraw());
                exists(&dir.join("got-cancel")).await;
                held(&mut sent).await;
                assert!(registry.decide("owner", request_id, ApprovalDecision::AllowOnce));
                ticket = Some(sent);
            }
            events.push(event);
        }
    })
    .await
    .expect("bounded test");
    (events, ticket.expect("an approval was asked"))
}

fn body_text(events: &[TurnEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// 承認の返事を待つ間に取り下げの答えが届けば、返事をする前に取り下がる。
#[tokio::test]
async fn claude_a_steer_is_withdrawn_while_an_approval_is_pending() {
    let dir = tempfile::tempdir().unwrap();
    let answer = format!("lifecycle(uuid,'cancelled')\n{}", cancel_reply("True"));
    let binary = approval_withdraw_script(dir.path(), "", &answer, &result(1, 1, 0.01));
    let (events, mut ticket) = run_approval_withdraw(dir.path(), binary, async |ticket| {
        let settled = tokio::time::timeout(Duration::from_secs(5), ticket.settled())
            .await
            .expect("answered before the approval");
        assert_eq!(settled, Err(SteerFailure::Withdrawn));
    })
    .await;
    success(&events, Some("s"));
    assert!(steers(&events).is_empty(), "{events:?}");
    assert_eq!(ticket.settled().await, Err(SteerFailure::Withdrawn));
}

/// 先読みした行は、捨てず順番も変えずに、承認の後で読む。
#[tokio::test]
async fn claude_lines_read_during_an_approval_keep_their_order() {
    let dir = tempfile::tempdir().unwrap();
    let answer = format!(
        "say('two ')\nlifecycle(uuid,'cancelled')\n{}",
        cancel_reply("True")
    );
    let after = format!("say('three')\n{}", result(1, 1, 0.01));
    let binary = approval_withdraw_script(dir.path(), "say('one ')", &answer, &after);
    let (events, _) = run_approval_withdraw(dir.path(), binary, async |ticket| {
        assert_eq!(ticket.settled().await, Err(SteerFailure::Withdrawn));
    })
    .await;
    success(&events, Some("s"));
    assert_eq!(body_text(&events), "one two three", "{events:?}");
}

/// 待ちの間に `started` を読んだら「渡った」と答えるが、`UserSteer` は stdout の順の位置で流す。
#[tokio::test]
async fn claude_a_started_read_during_an_approval_keeps_the_place_of_the_user_steer() {
    let dir = tempfile::tempdir().unwrap();
    let answer = format!(
        "say('before')\nlifecycle(uuid,'started')\n{}\nsay('after')",
        cancel_reply("False")
    );
    let binary = approval_withdraw_script(dir.path(), "", &answer, &result(1, 1, 0.01));
    let (events, _) = run_approval_withdraw(dir.path(), binary, async |ticket| {
        let settled = tokio::time::timeout(Duration::from_secs(5), ticket.settled())
            .await
            .expect("answered before the approval");
        assert_eq!(settled, Ok(()));
    })
    .await;
    success(&events, Some("s"));
    assert_eq!(steers(&events), ["while you wait"], "{events:?}");
    let at = |want: &str| {
        events
            .iter()
            .position(|event| match event {
                TurnEvent::TextDelta { text, .. } | TurnEvent::UserSteer { text } => text == want,
                _ => false,
            })
            .unwrap()
    };
    assert!(at("before") < at("while you wait") && at("while you wait") < at("after"));
}

/// 待ちの間に出力が閉じても承認の待ちは壊れず、承認の後の読みで今までどおり失敗する。
#[tokio::test]
async fn claude_an_eof_during_an_approval_surfaces_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let answered = dir.path().join("approval-read");
    let binary = approval_withdraw_script(
        dir.path(),
        "",
        "say('last words')\nos.close(1)",
        &format!("open({answered:?},'w').write('x')\nos._exit(1)"),
    );
    let (events, mut ticket) = run_approval_withdraw(dir.path(), binary, async |ticket| {
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(ticket.progress(), SteerProgress::Accepted);
    })
    .await;
    assert!(answered.exists(), "the CLI got the approval");
    assert_eq!(body_text(&events), "last words", "{events:?}");
    assert!(
        matches!(events.last(), Some(TurnEvent::Error { .. })),
        "{events:?}"
    );
    assert_eq!(ticket.settled().await, Err(SteerFailure::TurnEnded));
}

/// 溜める量が上限に届いたら読むのをやめ、取り下げの答えは承認の後で読む。
#[tokio::test]
async fn claude_reading_ahead_during_an_approval_is_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let wrote = dir.path().join("wrote-everything");
    // 上限 (64 MiB) を超える行を出してから答える。driver が読まなければ、fake は書き切れない。
    let answer = format!(
        "for _ in range(70):\n    emit({{'type':'system','subtype':'filler','x':'x'*(1<<20)}})\nlifecycle(uuid,'cancelled')\n{}\nopen({wrote:?},'w').write('x')",
        cancel_reply("True")
    );
    let binary = approval_withdraw_script(dir.path(), "", &answer, &result(1, 1, 0.01));
    let (events, mut ticket) = run_approval_withdraw(dir.path(), binary, async |ticket| {
        // 上限が無ければ、fake が書き切るのにこれで足りる。
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!wrote.exists(), "the driver kept reading past the limit");
        assert_eq!(ticket.progress(), SteerProgress::Accepted);
    })
    .await;
    success(&events, Some("s"));
    assert!(steers(&events).is_empty());
    assert_eq!(ticket.settled().await, Err(SteerFailure::Withdrawn));
}

/// 先読みで「渡った」と決めた後、溜めた行を処理する前に turn が失敗しても、終端の前に `UserSteer` を 1 回流す。
#[tokio::test]
async fn claude_a_steer_read_as_started_is_recorded_when_the_turn_fails_first() {
    let dir = tempfile::tempdir().unwrap();
    // 承認の返事を書けないように stdin を閉じる。
    let answer = format!(
        "lifecycle(uuid,'started')\n{}\nos.close(0)\nimport time\ntime.sleep(10)",
        cancel_reply("False")
    );
    let binary = approval_withdraw_script(dir.path(), "", &answer, "");
    let (events, mut ticket) = run_approval_withdraw(dir.path(), binary, async |ticket| {
        assert_eq!(ticket.settled().await, Ok(()));
    })
    .await;
    assert_eq!(steers(&events), ["while you wait"], "{events:?}");
    assert!(
        matches!(
            events.as_slice(),
            [.., TurnEvent::UserSteer { .. }, TurnEvent::Error { .. }]
        ),
        "{events:?}"
    );
    assert_eq!(ticket.settled().await, Ok(()));
}

/// 送り手がストリームを捨てて止めるときは、まだ流していない本文を受け口から受け取る。渡るのは 1 回だけ。
#[tokio::test]
async fn claude_a_steer_read_as_started_is_handed_over_when_the_stream_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let answer = format!(
        "lifecycle(uuid,'started')\n{}\nimport time\ntime.sleep(10)",
        cancel_reply("False")
    );
    let binary = approval_withdraw_script(dir.path(), "", &answer, "");
    let (mut req, handle) = with_steer(claude_request(), None);
    let inbox = req.steer.clone().unwrap();
    let _registry = approvals_within(&mut req, Duration::from_secs(20));
    let mut stream = claude(binary).run_turn(req).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = stream.next().await {
            if matches!(event, TurnEvent::PermissionRequest { .. }) {
                break;
            }
        }
        let mut ticket = handle.send("while you wait".into()).unwrap();
        exists(&dir.path().join("got-steer")).await;
        assert!(ticket.withdraw());
        assert_eq!(ticket.settled().await, Ok(()));
    })
    .await
    .expect("bounded test");
    assert_eq!(inbox.take_unsent(), ["while you wait"]);
    assert!(inbox.take_unsent().is_empty());
    drop(stream);
}

/// 先読みした 2 つ目の `can_use_tool` は後で処理し、2 回目の待ちの先読みでも行の順番は変わらない。
#[tokio::test]
async fn claude_a_second_approval_read_ahead_keeps_the_order_of_the_lines() {
    let dir = tempfile::tempdir().unwrap();
    let got_second = dir.path().join("got-second");
    let answer = format!(
        "say('one ')\nemit({{'type':'control_request','request_id':'p2','request':{{'subtype':'can_use_tool','tool_name':'Read','tool_use_id':'t2','input':{{'file_path':'y'}}}}}})\nsay('two ')\nlifecycle(uuid,'cancelled')\n{}",
        cancel_reply("True")
    );
    let after = format!(
        r#"w=read()
assert w['type']=='user', w
lifecycle(w['uuid'],'queued')
open({got_second:?},'w').write('x')
{READ_CANCEL}
assert uuid==w['uuid']
say('three ')
lifecycle(uuid,'cancelled')
{}
a=read()
assert a['type']=='control_response' and a['response']['request_id']=='p2', a
say('four')
{}"#,
        cancel_reply("True"),
        result(1, 1, 0.01)
    );
    let binary = approval_withdraw_script(dir.path(), "", &answer, &after);
    let (mut req, handle) = with_steer(claude_request(), None);
    let registry = approvals_within(&mut req, Duration::from_secs(20));
    let mut stream = claude(binary).run_turn(req).await.unwrap();
    let mut events = Vec::new();
    let mut asked = 0;
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = stream.next().await {
            if let TurnEvent::PermissionRequest { request_id, .. } = &event {
                asked += 1;
                let read_by_cli = if asked == 1 {
                    "got-steer"
                } else {
                    "got-second"
                };
                let mut ticket = handle.send(format!("steer {asked}")).unwrap();
                exists(&dir.path().join(read_by_cli)).await;
                assert!(ticket.withdraw());
                // 返事の前に取り下がる (2 回目も先読みしている)。
                assert_eq!(ticket.settled().await, Err(SteerFailure::Withdrawn));
                assert!(registry.decide("owner", request_id, ApprovalDecision::AllowOnce));
            }
            events.push(event);
        }
    })
    .await
    .expect("bounded test");
    assert_eq!(asked, 2, "{events:?}");
    success(&events, Some("s"));
    assert_eq!(body_text(&events), "one two three four", "{events:?}");
}

/// 取り下げに対応しない CLI は error を返す。待つ側にはすぐ知らせ、steer は待ちのまま残る。
#[tokio::test]
async fn claude_a_refused_cancel_request_leaves_the_steer_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let go = dir.path().join("go");
    let binary = script(
        dir.path(),
        &format!(
            r#"{CLAUDE_START}
emit({{'type':'assistant','uuid':'a1','message':{{'id':'m1','content':[{{'type':'tool_use','id':'t1','name':'Bash','input':{{'command':'sleep 1'}}}}]}}}})
v=read()
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'queued'}})
{READ_CANCEL}
emit({{'type':'control_response','response':{{'subtype':'error','request_id':c['request_id'],'error':'Unsupported control request'}}}})
import time
while not os.path.exists({go:?}):
    time.sleep(0.01)
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'started'}})
{}
"#,
            result(1, 1, 0.01)
        ),
    );
    let (req, handle) = with_steer(claude_request(), None);
    let events = drain(claude(binary).run_turn(req).await.unwrap());
    wait_for(&handle, Steerable::Yes).await;
    let mut ticket = handle.send("old cli".into()).unwrap();
    assert_eq!(ticket.accepted().await, SteerProgress::Accepted);
    assert!(ticket.withdraw());
    tokio::time::timeout(Duration::from_secs(5), ticket.withdraw_refused())
        .await
        .expect("told at once");
    assert_eq!(ticket.progress(), SteerProgress::Accepted);
    std::fs::write(&go, "x").unwrap();
    assert_eq!(ticket.settled().await, Ok(()));
    let events = events.await.unwrap();
    success(&events, Some("s"));
    assert_eq!(steers(&events), ["old cli"], "{events:?}");
}

/// 最初の `result` の後に残った steer がすべて取り下がれば、次の turn を待たずに終える。
#[tokio::test]
async fn claude_withdrawing_every_steer_after_the_result_ends_the_turn_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            r#"{CLAUDE_START}
emit({{'type':'assistant','uuid':'a1','message':{{'id':'m1','content':[{{'type':'text','text':'answer'}}]}}}})
a=read()
b=read()
emit({{'type':'command_lifecycle','command_uuid':a['uuid'],'state':'queued'}})
emit({{'type':'command_lifecycle','command_uuid':b['uuid'],'state':'queued'}})
{}
{READ_CANCEL}
emit({{'type':'command_lifecycle','command_uuid':uuid,'state':'cancelled'}})
{}
{READ_CANCEL}
# こちらは応答だけでも取り下がる
{}
import time
time.sleep(30)
"#,
            result(2, 3, 0.1),
            cancel_reply("True"),
            cancel_reply("True")
        ),
    );
    // 待ちの上限 (既定 15 秒) より前、`drain` の 10 秒の枠の中で終わること。
    let (req, handle) = with_steer(claude_request(), None);
    let events = drain(claude(binary).run_turn(req).await.unwrap());
    wait_for(&handle, Steerable::Yes).await;
    let mut a = handle.send("a".into()).unwrap();
    let mut b = handle.send("b".into()).unwrap();
    // 最初の `result` を過ぎると、新しい steer は受けない。
    wait_for(&handle, Steerable::No(NotSteerable::Ended)).await;
    assert!(a.withdraw());
    assert_eq!(a.settled().await, Err(SteerFailure::Withdrawn));
    assert_eq!(b.progress(), SteerProgress::Accepted);
    assert!(b.withdraw());
    assert_eq!(b.settled().await, Err(SteerFailure::Withdrawn));
    let events = events.await.unwrap();
    success(&events, Some("s"));
    assert_eq!(done_count(&events), 1, "{events:?}");
    assert!(steers(&events).is_empty(), "{events:?}");
}

/// CLI が答える前に turn を止めても、取り下げを待つ側には決着が届く。
#[tokio::test]
async fn claude_stopping_the_turn_settles_a_steer_being_withdrawn() {
    let dir = tempfile::tempdir().unwrap();
    let got_cancel = dir.path().join("got-cancel");
    let binary = script(
        dir.path(),
        &format!(
            r#"{CLAUDE_START}
emit({{'type':'assistant','uuid':'a1','message':{{'id':'m1','content':[{{'type':'tool_use','id':'t1','name':'Bash','input':{{'command':'sleep 20'}}}}]}}}})
v=read()
emit({{'type':'command_lifecycle','command_uuid':v['uuid'],'state':'queued'}})
{READ_CANCEL}
open({got_cancel:?},'w').write('x')
import time
time.sleep(30)
"#
        ),
    );
    let (req, handle) = with_steer(claude_request(), None);
    let stream = claude(binary).run_turn(req).await.unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let consumer = tokio::spawn(async move {
        let mut stream = stream;
        tokio::select! {
            _ = async { while stream.next().await.is_some() {} } => {}
            _ = stopped => {}
        }
    });
    wait_for(&handle, Steerable::Yes).await;
    let mut ticket = handle.send("stop me".into()).unwrap();
    assert_eq!(ticket.accepted().await, SteerProgress::Accepted);
    assert!(ticket.withdraw());
    exists(&got_cancel).await;
    stop.send(()).unwrap();
    consumer.await.unwrap();
    assert_eq!(ticket.settled().await, Err(SteerFailure::TurnEnded));
}

const CODEX_START: &str = r#"
v=read();reply(v,{})
v=read()
v=read();reply(v,{'thread':{'id':'thread-id'}})
v=read();assert v['method']=='turn/start';reply(v,{'turn':{'id':'turn-id'}})
"#;

#[tokio::test]
async fn codex_steer_after_the_turn_id_is_delivered() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            r#"{CODEX_START}
emit({{'jsonrpc':'2.0','method':'item/started','params':{{'item':{{'type':'commandExecution','id':'tool','command':'sleep 1'}}}}}})
v=read()
assert v['method']=='turn/steer' and v['params']['threadId']=='thread-id' and v['params']['expectedTurnId']=='turn-id', v
assert v['params']['input'][0]['text']=='after the tool'
reply(v,{{'turnId':'turn-id'}})
emit({{'jsonrpc':'2.0','method':'item/completed','params':{{'item':{{'type':'commandExecution','id':'tool','status':'completed','aggregatedOutput':'ok'}}}}}})
emit({{'jsonrpc':'2.0','method':'turn/completed','params':{{'turn':{{'id':'turn-id','status':'completed'}}}}}})
"#
        ),
    );
    let (req, handle) = with_steer(claude_request(), None);
    let events = drain(codex(binary).run_turn(req).await.unwrap());
    wait_for(&handle, Steerable::Yes).await;
    let mut ticket = handle.send("after the tool".into()).unwrap();
    // codex の `turn/steer` には取り下げが無い。
    assert!(!ticket.withdrawable());
    assert!(!ticket.withdraw());
    assert_eq!(ticket.settled().await, Ok(()));
    let events = events.await.unwrap();
    success(&events, Some("thread-id"));
    assert_eq!(done_count(&events), 1);
    assert_eq!(steers(&events), ["after the tool"], "{events:?}");
}

#[tokio::test]
async fn codex_errors_return_the_steer_to_the_queue() {
    let cases = [
        (
            "mismatch",
            "{'code':-32600,'message':'expected active turn id `x` but found `turn-id`'}",
            SteerFailure::Rejected,
            Steerable::Yes,
        ),
        (
            "finished",
            "{'code':-32600,'message':'no active turn to steer'}",
            SteerFailure::Rejected,
            Steerable::Yes,
        ),
        (
            "review",
            "{'code':-32600,'message':'cannot steer a review turn','data':{'codexErrorInfo':{'activeTurnNotSteerable':{'turnKind':'review'}}}}",
            SteerFailure::NotSteerable(NotSteerable::NotSteerableTurn),
            Steerable::No(NotSteerable::NotSteerableTurn),
        ),
        (
            "compact",
            "{'code':-32600,'message':'cannot steer a compact turn','data':{'codexErrorInfo':{'activeTurnNotSteerable':{'turnKind':'compact'}}}}",
            SteerFailure::NotSteerable(NotSteerable::NotSteerableTurn),
            Steerable::No(NotSteerable::NotSteerableTurn),
        ),
    ];
    for (name, error, want, state_after) in cases {
        let dir = tempfile::tempdir().unwrap();
        let binary = script(
            dir.path(),
            &format!(
                r#"{CODEX_START}
v=read()
assert v['method']=='turn/steer'
emit({{'jsonrpc':'2.0','id':v['id'],'error':{error}}})
import time
time.sleep(0.4)
emit({{'jsonrpc':'2.0','method':'turn/completed','params':{{'turn':{{'id':'turn-id','status':'completed'}}}}}})
"#
            ),
        );
        let (req, handle) = with_steer(claude_request(), None);
        let events = drain(codex(binary).run_turn(req).await.unwrap());
        wait_for(&handle, Steerable::Yes).await;
        let mut ticket = handle.send("x".into()).unwrap();
        assert_eq!(ticket.settled().await, Err(want), "{name}");
        assert_eq!(handle.steerable(), state_after, "{name}");
        // エラーでも turn は壊れず、最後まで 1 回の Done で終わる。
        let events = events.await.unwrap();
        success(&events, Some("thread-id"));
        assert_eq!(done_count(&events), 1, "{name}");
        assert!(steers(&events).is_empty(), "{name}: {events:?}");
    }
}

#[tokio::test]
async fn codex_does_not_steer_while_an_approval_is_pending() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            r#"{CODEX_START}
emit({{'jsonrpc':'2.0','method':'item/started','params':{{'item':{{'type':'commandExecution','id':'tool','command':'ls'}}}}}})
emit({{'jsonrpc':'2.0','id':900,'method':'item/commandExecution/requestApproval','params':{{'threadId':'thread-id','turnId':'turn-id','itemId':'tool','reason':'list'}}}})
v=read();assert v['id']==900 and v['result']['decision']=='accept', v
emit({{'jsonrpc':'2.0','method':'item/completed','params':{{'item':{{'type':'commandExecution','id':'tool','status':'completed','aggregatedOutput':'ok'}}}}}})
v=read()
assert v['method']=='turn/steer', v
reply(v,{{'turnId':'turn-id'}})
emit({{'jsonrpc':'2.0','method':'turn/completed','params':{{'turn':{{'id':'turn-id','status':'completed'}}}}}})
"#
        ),
    );
    let mut req = claude_request();
    req.approval = legacy(Surface::Write, kotoyose_domain::ApprovalMode::Auto);
    let (mut req, handle) = with_steer(req, None);
    let registry = approvals(&mut req);
    let mut stream = codex(binary).run_turn(req).await.unwrap();
    let mut events = Vec::new();
    let mut ticket = None;
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = stream.next().await {
            if let TurnEvent::PermissionRequest { request_id, .. } = &event {
                // 承認待ちの最中は受けない (呼び出し側はキューへ戻す)。
                assert_eq!(
                    handle.steerable(),
                    Steerable::No(NotSteerable::ApprovalPending)
                );
                assert_eq!(
                    handle.send("during approval".into()).err(),
                    Some(SteerFailure::NotSteerable(NotSteerable::ApprovalPending))
                );
                assert!(registry.decide("owner", request_id, ApprovalDecision::AllowOnce));
                // 承認が済めば、また受ける。
                wait_for(&handle, Steerable::Yes).await;
                ticket = Some(handle.send("after approval".into()).unwrap());
            }
            events.push(event);
        }
    })
    .await
    .expect("bounded test");
    success(&events, Some("thread-id"));
    assert_eq!(ticket.unwrap().settled().await, Ok(()));
}

#[tokio::test]
async fn codex_cancel_with_a_steer_awaiting_its_reply_returns_it_and_closes() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("steer-ran");
    let binary = script(
        dir.path(),
        &format!(
            r#"{CODEX_START}
emit({{'jsonrpc':'2.0','method':'item/started','params':{{'item':{{'type':'commandExecution','id':'tool','command':'sleep 20'}}}}}})
v=read()
assert v['method']=='turn/steer'
# 応答しない。interrupt を受けても、steer は後で走り出す
sys.stdin.readline()
import time
time.sleep(0.6)
open({marker:?},'w').write('ran')
"#
        ),
    );
    let (req, handle) = with_steer(claude_request(), None);
    let stream = codex(binary).run_turn(req).await.unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let consumer = tokio::spawn(async move {
        let mut stream = stream;
        tokio::select! {
            _ = async { while stream.next().await.is_some() {} } => {}
            _ = stopped => {}
        }
    });
    wait_for(&handle, Steerable::Yes).await;
    let mut ticket = handle.send("awaiting reply".into()).unwrap();
    // 応答待ちの steer が `steers` に載るまで少し待つ。
    tokio::time::sleep(Duration::from_millis(300)).await;
    stop.send(()).unwrap();
    consumer.await.unwrap();
    // `turn/steer` を打った後で返事が無いまま終わった。app-server が走らせたかは分からない。
    assert_eq!(ticket.settled().await, Err(SteerFailure::Unconfirmed));
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(!marker.exists(), "the steer ran after the cancel");
}

#[tokio::test]
async fn codex_without_an_inbox_behaves_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            r#"{CODEX_START}
emit({{'jsonrpc':'2.0','method':'turn/completed','params':{{'turn':{{'id':'turn-id','status':'completed'}}}}}})
"#
        ),
    );
    let events = collect(
        codex(binary).run_turn(claude_request()).await.unwrap(),
        None,
    )
    .await;
    success(&events, Some("thread-id"));
}

#[tokio::test]
async fn acp_is_never_steerable() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(dir.path(), "import time\ntime.sleep(5)");
    let (req, handle) = with_steer(request(), None);
    let stream = AcpDriver::new(vec![binary]).run_turn(req).await.unwrap();
    assert_eq!(handle.steerable(), Steerable::No(NotSteerable::Unsupported));
    assert_eq!(
        handle.send("x".into()).err(),
        Some(SteerFailure::NotSteerable(NotSteerable::Unsupported))
    );
    drop(stream);
}

/// 書いたのに `queued` が来ず、`started` の待ちも切れた。CLI が読んだかも分からないので `Unconfirmed`
/// (`queued` を受けてから `started` が来なかった `NeverStarted` とは分ける)。
#[tokio::test]
async fn claude_an_unqueued_steer_is_unconfirmed_when_the_start_wait_expires() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            r#"{CLAUDE_START}
emit({{'type':'assistant','uuid':'a1','message':{{'id':'m1','content':[{{'type':'text','text':'answer'}}]}}}})
v=read()
{}
import time
time.sleep(30)
"#,
            result(2, 3, 0.1)
        ),
    );
    let (req, handle) = with_steer(claude_request(), Some(policy(300, 5000)));
    let events = drain(claude(binary).run_turn(req).await.unwrap());
    wait_for(&handle, Steerable::Yes).await;
    let mut ticket = handle.send("maybe ran".into()).unwrap();
    assert_eq!(ticket.settled().await, Err(SteerFailure::Unconfirmed));
    let events = events.await.unwrap();
    success(&events, Some("s"));
    assert_eq!(done_count(&events), 1, "{events:?}");
    assert!(steers(&events).is_empty(), "{events:?}");
}

/// `turn/steer` を打ったのに返事が無いまま turn が終わった。app-server が受けたかは分からない。
#[tokio::test]
async fn codex_a_steer_without_a_reply_when_the_turn_completes_is_unconfirmed() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            r#"{CODEX_START}
v=read()
assert v['method']=='turn/steer', v
emit({{'jsonrpc':'2.0','method':'turn/completed','params':{{'turn':{{'id':'turn-id','status':'completed'}}}}}})
"#
        ),
    );
    let (req, handle) = with_steer(claude_request(), None);
    let events = drain(codex(binary).run_turn(req).await.unwrap());
    wait_for(&handle, Steerable::Yes).await;
    let mut ticket = handle.send("no reply".into()).unwrap();
    assert_eq!(ticket.settled().await, Err(SteerFailure::Unconfirmed));
    let events = events.await.unwrap();
    success(&events, Some("thread-id"));
    assert_eq!(done_count(&events), 1);
    assert!(steers(&events).is_empty(), "{events:?}");
}
