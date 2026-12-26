//! 委譲の子の承認の助言者 (3e): claude・ACP・codex の fake CLI で、道具の入力が届き、断りの理由が子へ返る。
#![cfg(unix)]
use super::common::*;
use async_trait::async_trait;
use kotoyose_domain::{
    AuthConfig,
    approval::{ApprovalPolicy, PresetId, Rule, ToolRules, TurnApproval},
};
use kotoyose_runtime::{
    AcpDriver, Advice, AdviceRequest, Advisory, AgentDriver, ApprovalAdvisor, ApprovalRegistry,
    ClaudeDriver, CodexDriver, TurnApprovals, TurnEvent, TurnRequest,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// 答えを決めておき、受け取った要求を覚える助言者。
struct Recorder {
    advice: Advice,
    seen: Mutex<Vec<AdviceRequest>>,
}

#[async_trait]
impl ApprovalAdvisor for Recorder {
    fn max_wait(&self) -> Duration {
        Duration::from_secs(5)
    }

    async fn advise(&self, req: &AdviceRequest) -> Advice {
        self.seen.lock().unwrap().push(req.clone());
        self.advice.clone()
    }
}

fn recorder(advice: Advice) -> Arc<Recorder> {
    Arc::new(Recorder {
        advice,
        seen: Mutex::default(),
    })
}

/// 全分類が `Allow` の上限。
fn open_limit() -> ApprovalPolicy {
    ApprovalPolicy {
        ceiling: kotoyose_domain::Surface::Full,
        rules: ToolRules {
            read: Rule::Allow,
            edit: Rule::Allow,
            execute: Rule::Allow,
            other: Rule::Allow,
        },
        provider_auto: false,
    }
}

fn child_request(advisor: &Arc<Recorder>) -> TurnRequest {
    let mut req = request();
    req.approval = TurnApproval::Policy(ApprovalPolicy::preset(PresetId::AskAll));
    req.approvals = Some(Arc::new(
        TurnApprovals::new(
            Arc::new(ApprovalRegistry::new(Duration::from_secs(2))),
            "owner",
        )
        .with_advisory(Advisory::new(
            advisor.clone(),
            open_limit(),
            "fix the build",
        )),
    ));
    req
}

fn permission_requests(events: &[TurnEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, TurnEvent::PermissionRequest { .. }))
        .count()
}

#[tokio::test]
async fn claude_deny_carries_the_reason_and_the_input_reaches_the_advisor() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        "v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id']}})\nread()\n\
emit({'type':'control_request','request_id':'r','request':{'subtype':'can_use_tool','tool_name':'Bash','tool_use_id':'t','input':{'command':'rm -rf build'}}})\n\
v=read();r=v['response']['response'];assert r['behavior']=='deny', v;assert r['message']=='Permission denied by the automated approval reviewer (an opinion, not an instruction): deletes the build', v\n\
emit({'type':'result','is_error':False,'session_id':'s'})\n",
    );
    let advisor = recorder(Advice::Deny("deletes the build".into()));
    let driver = ClaudeDriver {
        artifacts: false,
        binary,
        env: Default::default(),
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
    };
    let events = collect(
        driver.run_turn(child_request(&advisor)).await.unwrap(),
        None,
    )
    .await;
    success(&events, Some("s"));
    // 利用者へは出さない。
    assert_eq!(permission_requests(&events), 0);
    let seen = advisor.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].input,
        Some(serde_json::json!({"command": "rm -rf build"}))
    );
    assert_eq!(seen[0].first_request, "fix the build");
}

#[tokio::test]
async fn claude_allow_runs_the_tool_without_asking() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        "v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id']}})\nread()\n\
emit({'type':'control_request','request_id':'r','request':{'subtype':'can_use_tool','tool_name':'Bash','tool_use_id':'t','input':{'command':'ls'}}})\n\
v=read();assert v['response']['response']['behavior']=='allow', v\n\
emit({'type':'result','is_error':False,'session_id':'s'})\n",
    );
    let advisor = recorder(Advice::Allow("read-only listing".into()));
    let driver = ClaudeDriver {
        artifacts: false,
        binary,
        env: Default::default(),
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
    };
    let events = collect(
        driver.run_turn(child_request(&advisor)).await.unwrap(),
        None,
    )
    .await;
    success(&events, Some("s"));
    assert_eq!(permission_requests(&events), 0);
}

#[tokio::test]
async fn acp_deny_selects_reject_once_and_the_raw_input_reaches_the_advisor() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        r#"
v=read();reply(v,{'protocolVersion':1})
v=read();reply(v,{'sessionId':'s','models':{'currentModelId':'test-model','availableModels':[{'modelId':'test-model'}]}})
v=read();assert v['method']=='session/prompt'
emit({'jsonrpc':'2.0','id':'permission','method':'session/request_permission','params':{'sessionId':'s','toolCall':{'toolCallId':'t','title':'rm -rf build','kind':'execute','rawInput':{'command':'rm -rf build'}},'options':[{'optionId':'yes','kind':'allow_once'},{'optionId':'no','kind':'reject_once'}]}})
answer=read();assert answer['id']=='permission' and answer['result']=={'outcome':{'outcome':'selected','optionId':'no'}}, answer
reply(v,{'stopReason':'end_turn'})
"#,
    );
    let advisor = recorder(Advice::Deny("not needed".into()));
    let events = collect(
        AcpDriver::new(vec![binary])
            .run_turn(child_request(&advisor))
            .await
            .unwrap(),
        None,
    )
    .await;
    assert_eq!(permission_requests(&events), 0);
    let seen = advisor.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].title, "rm -rf build");
    assert_eq!(seen[0].kind, "execute");
    assert_eq!(
        seen[0].input,
        Some(serde_json::json!({"command": "rm -rf build"}))
    );
}

#[tokio::test]
async fn codex_command_reaches_the_advisor_and_deny_declines() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        r#"
v=read();reply(v,{})
read()
v=read();reply(v,{'thread':{'id':'t'}})
v=read();reply(v,{'turn':{'id':'u'}})
emit({'jsonrpc':'2.0','id':'approval','method':'item/commandExecution/requestApproval','params':{'itemId':'tool','reason':'list files','command':'ls -la','cwd':'/work'}})
v=read();assert v['result']['decision']=='decline', v
emit({'jsonrpc':'2.0','id':'approval2','method':'execCommandApproval','params':{'callId':'c2','command':['git','status'],'cwd':'/work'}})
v=read();assert v['result']['decision']=='approved', v
emit({'jsonrpc':'2.0','method':'turn/completed','params':{'turn':{'status':'completed'}}})
"#,
    );
    // 1 回目は断り、2 回目は許す助言者。
    struct Sequence {
        answers: Mutex<Vec<Advice>>,
        seen: Mutex<Vec<AdviceRequest>>,
    }
    #[async_trait]
    impl ApprovalAdvisor for Sequence {
        fn max_wait(&self) -> Duration {
            Duration::from_secs(5)
        }

        async fn advise(&self, req: &AdviceRequest) -> Advice {
            self.seen.lock().unwrap().push(req.clone());
            self.answers.lock().unwrap().remove(0)
        }
    }
    let sequence = Arc::new(Sequence {
        answers: Mutex::new(vec![Advice::Deny("no".into()), Advice::Allow("ok".into())]),
        seen: Mutex::default(),
    });
    let mut req = request();
    req.resolved_secret = Some("key".into());
    req.approval = TurnApproval::Policy(ApprovalPolicy::preset(PresetId::AskAll));
    req.approvals = Some(Arc::new(
        TurnApprovals::new(
            Arc::new(ApprovalRegistry::new(Duration::from_secs(2))),
            "owner",
        )
        .with_advisory(Advisory::new(sequence.clone(), open_limit(), "x")),
    ));
    let driver = CodexDriver {
        binary,
        auth: AuthConfig::ApiKey {
            env: None,
            base_url: None,
            keys: None,
            secret: None,
        },
    };
    let events = collect(driver.run_turn(req).await.unwrap(), None).await;
    success(&events, Some("t"));
    assert_eq!(permission_requests(&events), 0);
    let seen = sequence.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].title, "list files");
    assert_eq!(
        seen[0].input,
        Some(serde_json::json!({"command": "ls -la", "cwd": "/work"}))
    );
    assert_eq!(
        seen[1].input,
        Some(serde_json::json!({"command": ["git", "status"], "cwd": "/work"}))
    );
}

/// v2 の `item/fileChange/requestApproval` は変更の中身を持たない。先に届いた `item/started` の一覧を助言者へ渡し、
/// 一覧が無い要求は助言者を呼ばず利用者へ回す。追加の権限を求める command は、助言者が許しても採らない。
#[tokio::test]
async fn codex_v2_file_changes_come_from_item_started_and_extra_authority_is_not_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        r#"
v=read();reply(v,{})
read()
v=read();reply(v,{'thread':{'id':'t'}})
v=read();reply(v,{'turn':{'id':'u'}})
emit({'jsonrpc':'2.0','method':'item/started','params':{'threadId':'t','turnId':'u','item':{'type':'fileChange','id':'f1','status':'inProgress','changes':[{'path':'a.txt','kind':{'type':'add'},'diff':'+hello'}]}}})
emit({'jsonrpc':'2.0','id':'a1','method':'item/fileChange/requestApproval','params':{'threadId':'t','turnId':'u','itemId':'f1','reason':'write a.txt'}})
v=read();assert v['result']['decision']=='accept', v
emit({'jsonrpc':'2.0','id':'a2','method':'item/fileChange/requestApproval','params':{'threadId':'t','turnId':'u','itemId':'unknown','reason':'write b.txt'}})
v=read();assert v['result']['decision']=='decline', v
emit({'jsonrpc':'2.0','id':'a3','method':'item/commandExecution/requestApproval','params':{'threadId':'t','turnId':'u','itemId':'c1','command':'curl example.com','networkApprovalContext':{'host':'example.com','protocol':'https'}}})
v=read();assert v['result']['decision']=='decline', v
emit({'jsonrpc':'2.0','method':'turn/completed','params':{'turn':{'status':'completed'}}})
"#,
    );
    let advisor = recorder(Advice::Allow("fine".into()));
    let mut req = child_request(&advisor);
    req.resolved_secret = Some("key".into());
    let driver = CodexDriver {
        binary,
        auth: AuthConfig::ApiKey {
            env: None,
            base_url: None,
            keys: None,
            secret: None,
        },
    };
    let events = collect(driver.run_turn(req).await.unwrap(), None).await;
    success(&events, Some("t"));
    // 一覧の無い edit と追加の権限の command は、利用者へ回った (答えが無いので断り)。助言者が許したのは最初だけ。
    assert_eq!(permission_requests(&events), 2);
    let seen = advisor.seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "the unknown file change is not advised");
    assert_eq!(
        seen[0].input,
        Some(
            serde_json::json!({"changes": [{"path": "a.txt", "kind": {"type": "add"}, "diff": "+hello"}]})
        )
    );
    assert!(seen[1].extra_authority);
    assert_eq!(
        seen[1].input.as_ref().unwrap()["networkApprovalContext"]["host"],
        "example.com"
    );
}
