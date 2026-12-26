//! 質問への回答 (AskUserQuestion / requestUserInput) と `auto` 承認プリセットの driver 側の挙動。
#![cfg(unix)]
use super::common::*;
use futures_util::StreamExt;
use kotoyose_domain::{
    ApprovalAnswer, ApprovalDecision, AuthConfig, QuestionAnswers,
    approval::{ApprovalPolicy, PresetId, TurnApproval},
};
use kotoyose_runtime::{
    AcpDriver, AgentDriver, ApprovalRegistry, ClaudeDriver, CodexDriver, TurnApprovals, TurnEvent,
    TurnRequest,
};
use std::{sync::Arc, time::Duration};

fn policy_request(preset: PresetId) -> TurnRequest {
    let mut req = request();
    req.approval = TurnApproval::Policy(ApprovalPolicy::preset(preset));
    req
}

fn with_channel(req: &mut TurnRequest) -> Arc<ApprovalRegistry> {
    let registry = Arc::new(ApprovalRegistry::new(Duration::from_secs(2)));
    req.approvals = Some(Arc::new(TurnApprovals::new(registry.clone(), "owner")));
    registry
}

fn claude(binary: String) -> ClaudeDriver {
    ClaudeDriver {
        artifacts: false,
        binary,
        env: Default::default(),
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
    }
}

fn codex(binary: String) -> CodexDriver {
    CodexDriver {
        binary,
        auth: AuthConfig::ApiKey {
            env: None,
            base_url: None,
            keys: None,
            secret: None,
        },
    }
}

fn answers(pairs: &[(&str, &[&str])]) -> QuestionAnswers {
    pairs
        .iter()
        .map(|(id, values)| {
            (
                (*id).to_owned(),
                values.iter().map(|v| (*v).to_owned()).collect(),
            )
        })
        .collect()
}

/// 質問を伴う要求に `reply` で答え、流れたイベントを返す。
async fn drive(
    mut stream: kotoyose_runtime::TurnStream,
    registry: &ApprovalRegistry,
    reply: impl Fn(&[kotoyose_domain::ApprovalQuestion]) -> ApprovalAnswer,
) -> Vec<TurnEvent> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut events = vec![];
        while let Some(event) = stream.next().await {
            if let TurnEvent::PermissionRequest {
                request_id,
                questions: Some(questions),
                ..
            } = &event
            {
                assert!(registry.decide("owner", request_id, reply(questions)));
            }
            events.push(event);
        }
        events
    })
    .await
    .expect("bounded test")
}

const CLAUDE_HEAD: &str = "v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id']}})\nread()\n";
const ASK: &str = "emit({'type':'control_request','request_id':'r','request':{'subtype':'can_use_tool','tool_name':'AskUserQuestion','tool_use_id':'q1','input':{'questions':[{'question':'Which?','header':'Pick','options':[{'label':'A','description':'first'},{'label':'B','description':'second'}],'multiSelect':False},{'question':'Many?','header':'Multi','options':[{'label':'X','description':''},{'label':'Y','description':''}],'multiSelect':True}]}}})\nv=read();r=v['response']['response']\n";
const FINISH: &str = "emit({'type':'result','is_error':False,'session_id':'s'})\n";

#[tokio::test]
async fn claude_question_is_asked_and_answers_reach_updated_input() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            "{CLAUDE_HEAD}{ASK}assert r['behavior']=='allow', v\nassert r['updatedInput']['answers']=={{'Which?':'A','Many?':'X, Y'}}, r\nassert len(r['updatedInput']['questions'])==2\n{FINISH}"
        ),
    );
    // read-only でも質問は preset の対象外で、ユーザーへ出る。
    let mut req = policy_request(PresetId::ReadOnly);
    let registry = with_channel(&mut req);
    let events = drive(
        claude(binary).run_turn(req).await.unwrap(),
        &registry,
        |qs| {
            assert_eq!(qs.len(), 2);
            assert_eq!(qs[0].id, "q0");
            assert_eq!(qs[0].options[0].description, "first");
            assert!(qs[1].multi_select && qs[0].allow_other);
            ApprovalAnswer {
                decision: ApprovalDecision::AllowOnce,
                answers: Some(answers(&[("q0", &["A"]), ("q1", &["X", "Y"])])),
            }
        },
    )
    .await;
    success(&events, Some("s"));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, TurnEvent::PermissionRequest { .. }))
            .count(),
        1
    );
}

#[tokio::test]
async fn claude_question_declined_denies() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            "{CLAUDE_HEAD}{ASK}assert r=={{'behavior':'deny','message':'The user declined to answer'}}, r\n{FINISH}"
        ),
    );
    let mut req = policy_request(PresetId::Full);
    let registry = with_channel(&mut req);
    let events = drive(
        claude(binary).run_turn(req).await.unwrap(),
        &registry,
        |_| ApprovalDecision::RejectOnce.into(),
    )
    .await;
    success(&events, Some("s"));
}

#[tokio::test]
async fn claude_question_without_a_channel_is_denied_even_under_full() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            "{CLAUDE_HEAD}{ASK}assert r=={{'behavior':'deny','message':'No user is available to answer questions'}}, r\n{FINISH}"
        ),
    );
    let req = policy_request(PresetId::Full);
    let events = collect(claude(binary).run_turn(req).await.unwrap(), None).await;
    success(&events, Some("s"));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, TurnEvent::PermissionRequest { .. }))
    );
}

#[tokio::test]
async fn claude_auto_preset_switches_permission_mode_and_still_asks() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            "i=sys.argv.index('--permission-mode');assert sys.argv[i+1]=='auto', sys.argv\n{CLAUDE_HEAD}emit({{'type':'control_request','request_id':'r','request':{{'subtype':'can_use_tool','tool_name':'Bash','tool_use_id':'t','input':{{}}}}}})\nv=read();assert v['response']['response']['behavior']=='allow', v\n{FINISH}"
        ),
    );
    let mut req = policy_request(PresetId::Auto);
    let registry = with_channel(&mut req);
    let events = collect(claude(binary).run_turn(req).await.unwrap(), Some(&registry)).await;
    success(&events, Some("s"));
    // provider が上げた確認は黙って許可せず、ユーザーへ尋ねる。
    assert!(events.iter().any(
        |e| matches!(e, TurnEvent::PermissionRequest { tool_kind, questions: None, .. } if tool_kind == "execute")
    ));
}

#[tokio::test]
async fn claude_other_presets_do_not_pass_a_permission_mode() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!("assert '--permission-mode' not in sys.argv, sys.argv\n{CLAUDE_HEAD}{FINISH}"),
    );
    let req = policy_request(PresetId::Full);
    let events = collect(claude(binary).run_turn(req).await.unwrap(), None).await;
    success(&events, Some("s"));
}

const CODEX_ASK: &str = "emit({'jsonrpc':'2.0','id':'ui','method':'item/tool/requestUserInput','params':{'threadId':'t','turnId':'u','itemId':'i','isBlocking':True,'questions':[{'id':'color','header':'Color','question':'Which color?','isOther':True,'isSecret':False,'options':[{'label':'red','description':'warm'},{'label':'blue','description':'cool'}]},{'id':'pw','header':'Secret','question':'Password?','isOther':False,'isSecret':True,'options':None}]}})\nv=read();assert v['id']=='ui', v\n";

fn codex_script(dir: &std::path::Path, thread_checks: &str, after_ask: &str) -> String {
    script(
        dir,
        &format!(
            "v=read();reply(v,{{}})\nread()\nv=read();p=v['params'];{thread_checks}\nreply(v,{{'thread':{{'id':'t'}}}})\nv=read();reply(v,{{'turn':{{'id':'u'}}}})\n{CODEX_ASK}{after_ask}\nemit({{'jsonrpc':'2.0','method':'turn/completed','params':{{'turn':{{'id':'u','status':'completed'}}}}}})\n"
        ),
    )
}

#[tokio::test]
async fn codex_user_input_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let binary = codex_script(
        dir.path(),
        "assert p['approvalsReviewer']=='user', p",
        "assert v['result']=={'answers':{'color':{'answers':['blue']},'pw':{'answers':['hunter2']}}}, v",
    );
    let mut req = policy_request(PresetId::EditAutoAsk);
    req.resolved_secret = Some("key".into());
    let registry = with_channel(&mut req);
    let events = drive(
        codex(binary).run_turn(req).await.unwrap(),
        &registry,
        |qs| {
            assert_eq!(qs[0].id, "color");
            assert!(qs[0].allow_other && !qs[0].is_secret);
            assert!(qs[1].is_secret && qs[1].options.is_empty());
            ApprovalAnswer {
                decision: ApprovalDecision::AllowOnce,
                answers: Some(answers(&[("color", &["blue"]), ("pw", &["hunter2"])])),
            }
        },
    )
    .await;
    success(&events, Some("t"));
}

#[tokio::test]
async fn codex_user_input_declined_or_without_channel_answers_nothing() {
    for with_registry in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let binary = codex_script(dir.path(), "pass", "assert v['result']=={'answers':{}}, v");
        let mut req = policy_request(PresetId::Full);
        req.resolved_secret = Some("key".into());
        let events = if with_registry {
            let registry = with_channel(&mut req);
            drive(
                codex(binary).run_turn(req).await.unwrap(),
                &registry,
                |_| ApprovalDecision::RejectOnce.into(),
            )
            .await
        } else {
            collect(codex(binary).run_turn(req).await.unwrap(), None).await
        };
        success(&events, Some("t"));
    }
}

#[tokio::test]
async fn codex_auto_preset_routes_approvals_to_the_auto_reviewer() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        "v=read();reply(v,{})\nread()\nv=read();p=v['params'];assert p['approvalPolicy']=='on-request' and p['approvalsReviewer']=='auto_review' and p['sandbox']=='workspace-write', p\nreply(v,{'thread':{'id':'t'}})\nv=read();reply(v,{'turn':{'id':'u'}})\nemit({'jsonrpc':'2.0','id':'a','method':'item/commandExecution/requestApproval','params':{'itemId':'tool','reason':'run'}})\nv=read();assert v['result']['decision']=='accept', v\nemit({'jsonrpc':'2.0','method':'turn/completed','params':{'turn':{'id':'u','status':'completed'}}})\n",
    );
    let mut req = policy_request(PresetId::Auto);
    req.resolved_secret = Some("key".into());
    let registry = with_channel(&mut req);
    let events = collect(codex(binary).run_turn(req).await.unwrap(), Some(&registry)).await;
    success(&events, Some("t"));
    // 自動レビューが解決しなかった要求は、ユーザーへ尋ねる。
    assert!(events.iter().any(
        |e| matches!(e, TurnEvent::PermissionRequest { tool_kind, .. } if tool_kind == "execute")
    ));
}

fn acp_script(dir: &std::path::Path, modes: &str, after_model: &str) -> String {
    script(
        dir,
        &format!(
            "v=read();reply(v,{{'protocolVersion':1}})\nv=read();assert v['method']=='session/new'\nreply(v,{{'sessionId':'s1',{modes}'models':{{'availableModels':[{{'modelId':'actual','name':'Test-Model'}}]}}}})\nv=read();assert v['method']=='session/set_model';reply(v,{{}})\n{after_model}\nv=read();assert v['method']=='session/prompt'\nreply(v,{{'stopReason':'end_turn'}})\n"
        ),
    )
}

#[tokio::test]
async fn acp_advertised_auto_mode_is_selected() {
    let dir = tempfile::tempdir().unwrap();
    let binary = acp_script(
        dir.path(),
        "'modes':{'currentModeId':'default','availableModes':[{'id':'default'},{'id':'auto'}]},",
        "v=read();assert v['method']=='session/set_mode' and v['params']=={'sessionId':'s1','modeId':'auto'}, v;reply(v,{})",
    );
    let req = policy_request(PresetId::Auto);
    let events = collect(
        AcpDriver::new(vec![binary]).run_turn(req).await.unwrap(),
        None,
    )
    .await;
    success(&events, Some("s1"));
}

#[tokio::test]
async fn acp_auto_mode_in_config_options_uses_set_config_option() {
    let dir = tempfile::tempdir().unwrap();
    let binary = acp_script(
        dir.path(),
        "'configOptions':[{'id':'mode','type':'select','currentValue':'default','options':[{'value':'default','name':'Default'},{'value':'auto','name':'Auto'}]}],",
        "v=read();assert v['method']=='session/set_config_option' and v['params']['configId']=='mode' and v['params']['value']=='auto', v;reply(v,{})",
    );
    let req = policy_request(PresetId::Auto);
    let events = collect(
        AcpDriver::new(vec![binary]).run_turn(req).await.unwrap(),
        None,
    )
    .await;
    success(&events, Some("s1"));
}

#[tokio::test]
async fn acp_without_an_auto_mode_makes_no_mode_call_and_asks_for_everything() {
    let dir = tempfile::tempdir().unwrap();
    // set_model の次はもう prompt。モードの呼び出しがあれば assert に失敗する。
    let binary = acp_script(
        dir.path(),
        "'modes':{'currentModeId':'default','availableModes':[{'id':'default'},{'id':'plan'}]},",
        "",
    );
    let req = policy_request(PresetId::Auto);
    let events = collect(
        AcpDriver::new(vec![binary]).run_turn(req).await.unwrap(),
        None,
    )
    .await;
    success(&events, Some("s1"));
}

#[tokio::test]
async fn acp_discovery_reports_an_advertised_auto_mode() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        "v=read();reply(v,{'protocolVersion':1})\nv=read();reply(v,{'sessionId':'s1','modes':{'availableModes':[{'id':'auto'}]}})\nread()\n",
    );
    let catalog = AcpDriver::new(vec![binary]).discover(false).await.unwrap();
    assert!(catalog.auto_mode);
}

const ASK_DUP: &str = "emit({'type':'control_request','request_id':'r','request':{'subtype':'can_use_tool','tool_name':'AskUserQuestion','tool_use_id':'q1','input':{'questions':[{'question':'Same?','options':[{'label':'A'},{'label':'B'}]},{'question':'Other?','options':[{'label':'C'}]},{'question':'Same?','options':[{'label':'A'},{'label':'B'}]}]}}})\nv=read();r=v['response']['response']\n";

#[tokio::test]
async fn claude_duplicate_question_texts_get_distinct_ids() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            "{CLAUDE_HEAD}{ASK_DUP}assert r['behavior']=='allow' and r['updatedInput']['answers']['Other?']=='C', r\n{FINISH}"
        ),
    );
    let mut req = policy_request(PresetId::Full);
    let registry = with_channel(&mut req);
    let events = drive(
        claude(binary).run_turn(req).await.unwrap(),
        &registry,
        |qs| {
            let ids: Vec<_> = qs.iter().map(|q| q.id.as_str()).collect();
            assert_eq!(ids, ["q0", "q1", "q2"]);
            ApprovalAnswer {
                decision: ApprovalDecision::AllowOnce,
                answers: Some(answers(&[("q0", &["A"]), ("q1", &["C"]), ("q2", &["B"])])),
            }
        },
    )
    .await;
    success(&events, Some("s"));
}

#[tokio::test]
async fn claude_question_timeout_has_its_own_message() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            "{CLAUDE_HEAD}{ASK}assert r=={{'behavior':'deny','message':'The question timed out without an answer'}}, r\n{FINISH}"
        ),
    );
    let mut req = policy_request(PresetId::Full);
    req.approvals = Some(Arc::new(TurnApprovals::with_timeout(
        Arc::new(ApprovalRegistry::new(Duration::from_millis(50))),
        "owner",
        Duration::from_millis(50),
    )));
    let events = collect(claude(binary).run_turn(req).await.unwrap(), None).await;
    success(&events, Some("s"));
}

#[tokio::test]
async fn claude_question_is_denied_at_once_when_the_turn_takes_no_questions() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        &format!(
            "{CLAUDE_HEAD}{ASK}assert r=={{'behavior':'deny','message':'No user is available to answer questions'}}, r\n{FINISH}"
        ),
    );
    let mut req = policy_request(PresetId::Full);
    req.approvals = Some(Arc::new(
        TurnApprovals::new(
            Arc::new(ApprovalRegistry::new(Duration::from_secs(2))),
            "owner",
        )
        .without_questions(),
    ));
    let events = collect(claude(binary).run_turn(req).await.unwrap(), None).await;
    success(&events, Some("s"));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, TurnEvent::PermissionRequest { .. }))
    );
}

/// 制限・同意ありの turn は、alias が auto でも provider の自動モードに入らない。
fn narrowed(consented: bool) -> TurnApproval {
    let alias = kotoyose_domain::Alias {
        approval_preset: Some(PresetId::Auto),
        ..Default::default()
    };
    if consented {
        kotoyose_domain::approval::consented_approval(&alias)
    } else {
        kotoyose_domain::approval::restricted_approval(&alias)
    }
}

#[tokio::test]
async fn narrowed_turns_never_enter_a_provider_auto_mode() {
    for consented in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let binary = script(
            dir.path(),
            &format!("assert '--permission-mode' not in sys.argv, sys.argv\n{CLAUDE_HEAD}{FINISH}"),
        );
        let mut req = request();
        req.approval = narrowed(consented);
        let events = collect(claude(binary).run_turn(req).await.unwrap(), None).await;
        success(&events, Some("s"));

        let dir = tempfile::tempdir().unwrap();
        let binary = script(
            dir.path(),
            "v=read();reply(v,{})\nread()\nv=read();p=v['params'];assert p['approvalsReviewer']=='user' and p['sandbox']!='danger-full-access', p\nreply(v,{'thread':{'id':'t'}})\nv=read();reply(v,{'turn':{'id':'u'}})\nemit({'jsonrpc':'2.0','method':'turn/completed','params':{'turn':{'id':'u','status':'completed'}}})\n",
        );
        let mut req = request();
        req.resolved_secret = Some("key".into());
        req.approval = narrowed(consented);
        let events = collect(codex(binary).run_turn(req).await.unwrap(), None).await;
        success(&events, Some("t"));
    }
}
