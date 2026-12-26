#![cfg(unix)]
use super::common::*;
use futures_util::StreamExt;
use kotoyose_domain::{AuthConfig, McpServer, Surface};
use kotoyose_runtime::{AgentDriver, ClaudeDriver, TurnEvent};
use serde_json::json;

#[tokio::test]
async fn subscription_and_custom_endpoint_stream_control_and_mcp() {
    for api in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let checks = if api {
            "assert os.environ['ANTHROPIC_AUTH_TOKEN']=='resolved-key' and os.environ['ANTHROPIC_BASE_URL']=='https://example.test'\nassert os.environ.get('ANTHROPIC_API_KEY')==''"
        } else {
            "assert os.environ['CLAUDE_CONFIG_DIR']=='/tmp/test-claude-home'\nassert all(k not in os.environ for k in ['ANTHROPIC_API_KEY','ANTHROPIC_AUTH_TOKEN','ANTHROPIC_BASE_URL','CLAUDE_CODE_OAUTH_TOKEN'])"
        };
        let body = format!(
            "{checks}\n{}",
            r#"
for flag,value in [('--output-format','stream-json'),('--input-format','stream-json'),('--model','test-model'),('--resume','saved'),('--system-prompt','instructions')]: assert sys.argv[sys.argv.index(flag)+1]==value
assert '--verbose' in sys.argv
mcp_path=sys.argv[sys.argv.index('--mcp-config')+1]
assert json.load(open(mcp_path))['mcpServers']['fixture']['command']=='echo'
v=read();assert v['request']['subtype']=='initialize'
emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id'],'response':{}}})
v=read();assert v['type']=='user' and 'hello' in v['message']['content']
emit({'type':'system','subtype':'init','session_id':'claude-session'})
emit({'type':'stream_event','event':{'type':'content_block_delta','delta':{'type':'text_delta','text':'claude text'}}})
emit({'type':'stream_event','event':{'type':'content_block_delta','delta':{'type':'thinking_delta','thinking':'reason'}}})
emit({'type':'assistant','message':{'content':[{'type':'text','text':'claude text'},{'type':'tool_use','id':'tool','name':'Read','input':{}}]}})
emit({'type':'control_request','request_id':'p','request':{'subtype':'can_use_tool','tool_name':'Read','tool_use_id':'tool','input':{'file_path':'x'}}})
v=read();assert v['response']['request_id']=='p' and v['response']['response']['behavior']=='allow' and v['response']['response']['updatedInput']=={'file_path':'x'}
emit({'type':'user','message':{'content':[{'type':'tool_result','tool_use_id':'tool','content':'contents'}]}})
emit({'type':'result','is_error':False,'session_id':'claude-session','usage':{'input_tokens':2,'output_tokens':3,'cache_read_input_tokens':1},'total_cost_usd':0.01})
"#
        );
        let binary = script(dir.path(), &body);
        let auth = if api {
            AuthConfig::ApiKey {
                secret: None,
                env: None,
                base_url: Some("https://example.test".into()),
                keys: None,
            }
        } else {
            AuthConfig::Subscription {
                config_dir: Some("/tmp/test-claude-home".into()),
                home: None,
            }
        };
        let mut req = request();
        req.resume_session_id = Some("saved".into());
        req.system_prompt = Some("instructions".into());
        req.resolved_secret = Some("resolved-key".into());
        req.mcps.insert(
            "fixture".into(),
            McpServer::Stdio {
                command: "echo".into(),
                args: vec![],
                env: Default::default(),
            },
        );
        let registry = approvals(&mut req);
        let events = collect(
            ClaudeDriver {
                artifacts: false,
                binary,
                auth,
                env: Default::default(),
            }
            .run_turn(req)
            .await
            .unwrap(),
            Some(&registry),
        )
        .await;
        success(&events, Some("claude-session"));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, TurnEvent::TextDelta { .. }))
                .count(),
            1
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, TurnEvent::ToolCall { .. }))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, TurnEvent::ToolResult { .. }))
        );
    }
}
#[tokio::test]
async fn standard_api_key_env() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        r#"
assert os.environ['ANTHROPIC_API_KEY']=='key'
assert 'ANTHROPIC_AUTH_TOKEN' not in os.environ and 'ANTHROPIC_BASE_URL' not in os.environ
v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id']}})
read()
emit({'type':'assistant','message':{'content':[{'type':'text','text':'final'}]}})
emit({'type':'result','is_error':False,'session_id':'s'})
"#,
    );
    let mut req = request();
    req.resolved_secret = Some("key".into());
    let driver = ClaudeDriver {
        artifacts: false,
        binary,
        env: Default::default(),
        auth: AuthConfig::ApiKey {
            secret: None,
            env: None,
            base_url: None,
            keys: None,
        },
    };
    success(
        &collect(driver.run_turn(req).await.unwrap(), None).await,
        Some("s"),
    );
}

#[tokio::test]
async fn connection_env_reaches_the_process_and_disallowed_keys_do_not() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        r#"
assert os.environ['CLAUDE_CODE_SUBAGENT_MODEL']=='kimi-k3[1m]'
assert os.environ['ANTHROPIC_API_KEY']==''
assert os.environ['ANTHROPIC_AUTH_TOKEN']=='key'
assert 'NODE_OPTIONS' not in os.environ
v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id']}})
read()
emit({'type':'assistant','message':{'content':[{'type':'text','text':'final'}]}})
emit({'type':'result','is_error':False,'session_id':'s'})
"#,
    );
    let mut req = request();
    req.resolved_secret = Some("key".into());
    let driver = ClaudeDriver {
        artifacts: false,
        binary,
        env: [
            (
                "CLAUDE_CODE_SUBAGENT_MODEL".to_string(),
                "kimi-k3[1m]".to_string(),
            ),
            ("NODE_OPTIONS".to_string(), "--inspect".to_string()),
        ]
        .into(),
        auth: AuthConfig::ApiKey {
            secret: None,
            env: None,
            base_url: Some("https://api.moonshot.ai/anthropic".into()),
            keys: None,
        },
    };
    success(
        &collect(driver.run_turn(req).await.unwrap(), None).await,
        Some("s"),
    );
}

#[tokio::test]
async fn approval_timeout_denies_tool_and_completes_turn() {
    use std::{sync::Arc, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        r#"
v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id']}})
read()
emit({'type':'control_request','request_id':'tool','request':{'subtype':'can_use_tool','tool_name':'Bash','tool_use_id':'t','input':{}}})
v=read();assert v['response']['response']['behavior']=='deny'
emit({'type':'assistant','message':{'content':[{'type':'text','text':'continuing after denial'}]}})
emit({'type':'result','is_error':False,'session_id':'s'})
"#,
    );
    let registry = Arc::new(kotoyose_runtime::ApprovalRegistry::new(
        Duration::from_millis(10),
    ));
    let mut req = request();
    req.approval = legacy(Surface::Read, kotoyose_domain::ApprovalMode::Client);
    req.approvals = Some(Arc::new(kotoyose_runtime::TurnApprovals::new(
        registry, "owner",
    )));
    let driver = ClaudeDriver {
        artifacts: false,
        binary,
        env: Default::default(),
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
    };
    let events = collect(driver.run_turn(req).await.unwrap(), None).await;
    success(&events, Some("s"));
    assert!(events.contains(&TurnEvent::TextDelta {
        text: "continuing after denial".into(),
        block: None
    }));
}

#[tokio::test]
async fn overloaded_result_is_rate_limited() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        r#"
v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id']}})
read();emit({'type':'result','is_error':True,'subtype':'error_rate_limit','error':'overloaded'})
"#,
    );
    let driver = ClaudeDriver {
        artifacts: false,
        binary,
        env: Default::default(),
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
    };
    let events = collect(driver.run_turn(request()).await.unwrap(), None).await;
    assert!(
        matches!(events.last(), Some(TurnEvent::Error { code, retryable: true, .. }) if code == "rate_limited")
    );
}

#[tokio::test]
async fn migrated_subscription_token_is_passed_to_cli() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        r#"
assert os.environ['CLAUDE_CODE_OAUTH_TOKEN']=='migrated-token'
assert 'CLAUDE_CONFIG_DIR' not in os.environ
v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id']}})
read()
emit({'type':'result','is_error':False,'session_id':'s'})
"#,
    );
    let mut req = request();
    req.resolved_secret = Some("migrated-token".into());
    let events = collect(
        ClaudeDriver {
            artifacts: false,
            binary,
            env: Default::default(),
            auth: AuthConfig::Subscription {
                config_dir: None,
                home: None,
            },
        }
        .run_turn(req)
        .await
        .unwrap(),
        None,
    )
    .await;
    success(&events, Some("s"));
}

async fn structured_events() -> Vec<TurnEvent> {
    structured_events_with_result(
        "{'type':'result','is_error':False,'session_id':'s','usage':{'input_tokens':2,'output_tokens':3,'cache_read_input_tokens':1},'total_cost_usd':0.01}",
    )
    .await
}

async fn structured_events_with_result(result: &str) -> Vec<TurnEvent> {
    let dir = tempfile::tempdir().unwrap();
    let body = [
        r#"
v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id']}})
read()
emit({'type':'stream_event','event':{'type':'content_block_start','content_block':{'type':'tool_use','id':'edit','name':'Edit','input':{}}}})
emit({'type':'assistant','message':{'usage':{'input_tokens':10,'cache_read_input_tokens':90,'cache_creation_input_tokens':0},'content':[{'type':'tool_use','id':'edit','name':'Edit','input':{'file_path':'x','old_string':'a','new_string':'b'}}]}})
emit({'type':'user','message':{'content':[{'type':'tool_result','tool_use_id':'edit','content':[{'type':'text','text':'up'},{'type':'text','text':'dated'}]}]}})
emit({'type':'assistant','parent_tool_use_id':'agent','message':{'usage':{'input_tokens':200,'cache_read_input_tokens':0,'cache_creation_input_tokens':0},'content':[]}})
"#,
        "emit(", result, ")\n",
    ].concat();
    let binary = script(dir.path(), &body);
    let driver = ClaudeDriver {
        artifacts: false,
        binary,
        env: Default::default(),
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
    };
    let events = collect(driver.run_turn(request()).await.unwrap(), None).await;
    success(&events, Some("s"));
    events
}

#[tokio::test]
async fn tool_use_input_is_forwarded() {
    let events = structured_events().await;
    let inputs: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ToolCall { id, input, .. } if id == "edit" => Some(input.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        inputs,
        vec![Some(
            serde_json::json!({"file_path":"x","old_string":"a","new_string":"b"})
        )]
    );
}

#[tokio::test]
async fn edit_result_carries_diff_from_input() {
    let events = structured_events().await;
    let output = events
        .iter()
        .find_map(|event| match event {
            TurnEvent::ToolResult { id, output, .. } if id == "edit" => output.as_ref(),
            _ => None,
        })
        .expect("structured edit output");
    assert_eq!(output.text.as_deref(), Some("updated"));
    assert_eq!(output.diffs.len(), 1);
    assert_eq!(output.diffs[0].path, "x");
    assert_eq!(output.diffs[0].old_text.as_deref(), Some("a"));
    assert_eq!(output.diffs[0].new_text.as_deref(), Some("b"));
}

#[tokio::test]
async fn assistant_message_usage_sets_context_tokens() {
    let events = structured_events().await;
    let usages: Vec<_> = events
        .into_iter()
        .filter(|event| matches!(event, TurnEvent::Usage { .. }))
        .collect();
    assert_eq!(
        usages,
        vec![TurnEvent::Usage {
            prompt_tokens: 2,
            completion_tokens: 3,
            cache_read_tokens: 1,
            input_includes_cache: false,
            cache_read_unknown: false,
            cache_write_tokens: 0,
            cost_usd: Some(0.01),
            context_tokens: Some(100),
            context_window: None,
            generation_ms: None,
            generation_tokens: None,
            rate_source: None,
        }]
    );
}

#[tokio::test]
async fn assistant_usage_without_result_usage_emits_no_usage_event() {
    let events =
        structured_events_with_result("{'type':'result','is_error':False,'session_id':'s'}").await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::Usage { .. }))
    );
}

#[tokio::test]
async fn content_block_index_is_scoped_to_message_id() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        r#"
v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id']}})
read()
def event(e): emit({'type':'stream_event','event':e})
def delta(i,s): event({'type':'content_block_delta','index':i,'delta':{'type':'text_delta','text':s}})
event({'type':'message_start','message':{'id':'m1'}})
delta(0,'First')
delta(0,' sentence.')
emit({'type':'assistant','message':{'id':'m1','content':[{'type':'text','text':'First sentence.'},{'type':'tool_use','id':'tool','name':'Read','input':{}}]}})
event({'type':'message_stop'})
event({'type':'message_start','message':{'id':'m2'}})
delta(0,'Second.')
event({'type':'message_stop'})
emit({'type':'result','is_error':False,'session_id':'s'})
"#,
    );
    let driver = ClaudeDriver {
        artifacts: false,
        binary,
        env: Default::default(),
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
    };
    let events = collect(driver.run_turn(request()).await.unwrap(), None).await;
    let ids: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            TurnEvent::TextDelta { block, .. } => Some(block.as_deref()),
            _ => None,
        })
        .collect();
    assert_eq!(ids, [Some("m1:0"), Some("m1:0"), Some("m2:0")]);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TurnEvent::ToolCall { .. }))
    );
}

#[tokio::test]
async fn split_assistant_frames_keep_text_block_ids_through_thinking_and_tools() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        r#"
v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id']}})
read()
def ev(e): emit({'type':'stream_event','event':e})
def start(id): ev({'type':'message_start','message':{'id':id}})
def assistant(id,block): emit({'type':'assistant','message':{'id':id,'content':[block]}})
def delta(i,kind,key,text): ev({'type':'content_block_delta','index':i,'delta':{'type':kind,key:text}})
start('first')
delta(0,'thinking_delta','thinking','checking')
assistant('first',{'type':'thinking','thinking':'checking'})
delta(1,'text_delta','text','First sentence.')
assistant('first',{'type':'text','text':'First sentence.'})
assistant('first',{'type':'tool_use','id':'read','name':'Read','input':{}})
ev({'type':'message_stop'})
start('second')
delta(0,'text_delta','text','Second sentence.')
assistant('second',{'type':'text','text':'Second sentence.'})
ev({'type':'message_stop'})
emit({'type':'result','session_id':'s','is_error':False})
"#,
    );
    let driver = ClaudeDriver {
        artifacts: false,
        binary,
        env: Default::default(),
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
    };
    let events = collect(driver.run_turn(request()).await.unwrap(), None).await;
    let text: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::TextDelta { text, block } => Some((text.as_str(), block.as_deref())),
            _ => None,
        })
        .collect();
    assert_eq!(
        text,
        [
            ("First sentence.", Some("first:1")),
            ("Second sentence.", Some("second:0"))
        ]
    );
    assert_eq!(
        text.windows(2)
            .filter(|pair| pair[0].1 != pair[1].1)
            .count(),
        1
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::ToolCall { .. }))
    );
}

#[tokio::test]
async fn rewind_flags_and_last_assistant_uuid() {
    let dir = tempfile::tempdir().unwrap();
    for fork in [
        None,
        Some(kotoyose_protocol::rewind::ForkFrom {
            session_id: "source".into(),
            at: Some("kept".into()),
        }),
        // 切断位置の無い分岐は、セッション全体を残す。
        Some(kotoyose_protocol::rewind::ForkFrom {
            session_id: "source".into(),
            at: None,
        }),
    ] {
        let checks = if fork.as_ref().is_some_and(|fork| fork.at.is_none()) {
            "idx=sys.argv.index('--resume'); assert sys.argv[idx:idx+3]==['--resume','source','--fork-session']; assert '--resume-session-at' not in sys.argv"
        } else if fork.is_some() {
            "idx=sys.argv.index('--resume'); assert sys.argv[idx:idx+5]==['--resume','source','--resume-session-at','kept','--fork-session']"
        } else {
            "assert all(flag not in sys.argv for flag in ['--resume','--resume-session-at','--fork-session'])"
        };
        let binary = script(
            dir.path(),
            &format!(
                "{checks}\n{}",
                r#"
v=read()
emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id'],'response':{}}})
assert read()['type']=='user'
emit({'type':'assistant','uuid':'first','message':{'content':[]}})
emit({'type':'assistant','uuid':'last','message':{'content':[]}})
emit({'type':'assistant','uuid':'nested','parent_tool_use_id':'tool','message':{'content':[]}})
emit({'type':'result','session_id':'forked','is_error':False})
"#
            ),
        );
        let driver = ClaudeDriver {
            artifacts: false,
            binary,
            env: Default::default(),
            auth: AuthConfig::Subscription {
                home: None,
                config_dir: None,
            },
        };
        let mut req = request();
        req.fork_from = fork;
        let reference = req.turn_reference.clone();
        success(
            &collect(driver.run_turn(req).await.unwrap(), None).await,
            Some("forked"),
        );
        assert_eq!(reference.get().map(String::as_str), Some("last"));
    }
}

#[tokio::test]
async fn claude_tools_flag() {
    let dir = tempfile::tempdir().unwrap();
    // (指定, 期待される --tools の値。None は引数なし)
    let cases: [(Option<Vec<String>>, Option<&str>); 3] = [
        (Some(vec!["Read".into(), "Bash".into()]), Some("Read,Bash")),
        (None, None),
        (Some(vec![]), None),
    ];
    for (tools, expected) in cases {
        let checks = match expected {
            Some(value) => format!("assert sys.argv[sys.argv.index('--tools')+1]=={value:?}"),
            None => "assert '--tools' not in sys.argv".to_string(),
        };
        let binary = script(
            dir.path(),
            &format!(
                "{checks}\n{}",
                r#"
v=read()
emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id'],'response':{}}})
assert read()['type']=='user'
emit({'type':'result','session_id':'s','is_error':False})
"#
            ),
        );
        let driver = ClaudeDriver {
            artifacts: false,
            binary,
            env: Default::default(),
            auth: AuthConfig::Subscription {
                home: None,
                config_dir: None,
            },
        };
        let mut req = request();
        req.claude_tools = tools;
        success(
            &collect(driver.run_turn(req).await.unwrap(), None).await,
            Some("s"),
        );
    }
}

#[tokio::test]
async fn claude_disallowed_tools_flag() {
    let dir = tempfile::tempdir().unwrap();
    let cases: [(Vec<String>, Option<&str>); 2] =
        [(vec!["Bash".into()], Some("Bash")), (vec![], None)];
    for (disallowed, expected) in cases {
        let checks = match expected {
            Some(value) => {
                format!("assert sys.argv[sys.argv.index('--disallowedTools')+1]=={value:?}")
            }
            None => "assert '--disallowedTools' not in sys.argv".to_string(),
        };
        let binary = script(
            dir.path(),
            &format!(
                "{checks}\n{}",
                r#"
v=read()
emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id'],'response':{}}})
assert read()['type']=='user'
emit({'type':'result','session_id':'s','is_error':False})
"#
            ),
        );
        let driver = ClaudeDriver {
            artifacts: false,
            binary,
            env: Default::default(),
            auth: AuthConfig::Subscription {
                home: None,
                config_dir: None,
            },
        };
        let mut req = request();
        req.claude_disallowed_tools = disallowed;
        success(
            &collect(driver.run_turn(req).await.unwrap(), None).await,
            Some("s"),
        );
    }
}

#[tokio::test]
async fn claude_ignores_machine_settings_on_new_and_resume_turns() {
    let dir = tempfile::tempdir().unwrap();
    for resume in [None, Some("sid-1".to_string())] {
        let binary = script(
            dir.path(),
            r#"
i=sys.argv.index('--setting-sources')
assert sys.argv[i+1]=='', sys.argv
assert '--strict-mcp-config' in sys.argv
import os
d=sys.argv.index('--add-dir')
assert sys.argv[d+1]==os.getcwd(), (sys.argv, os.getcwd())
assert os.environ.get('CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD')=='1'
v=read()
emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id'],'response':{}}})
assert read()['type']=='user'
emit({'type':'result','session_id':'s','is_error':False})
"#,
        );
        let driver = ClaudeDriver {
            artifacts: false,
            binary,
            env: Default::default(),
            auth: AuthConfig::Subscription {
                home: None,
                config_dir: None,
            },
        };
        let mut req = request();
        req.resume_session_id = resume;
        req.cwd = Some(dir.path().to_string_lossy().into_owned());
        success(
            &collect(driver.run_turn(req).await.unwrap(), None).await,
            Some("s"),
        );
    }
}

#[tokio::test]
async fn claude_without_a_folder_adds_no_directory() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        r#"
import os
assert '--add-dir' not in sys.argv, sys.argv
assert 'CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD' not in os.environ
v=read()
emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id'],'response':{}}})
assert read()['type']=='user'
emit({'type':'result','session_id':'s','is_error':False})
"#,
    );
    let driver = ClaudeDriver {
        artifacts: false,
        binary,
        env: Default::default(),
        auth: AuthConfig::Subscription {
            home: None,
            config_dir: None,
        },
    };
    success(
        &collect(driver.run_turn(request()).await.unwrap(), None).await,
        Some("s"),
    );
}

fn session_request() -> kotoyose_runtime::TurnRequest {
    let mut req = request();
    req.resolved_secret = Some("key".into());
    req
}

fn session_driver(binary: String) -> ClaudeDriver {
    ClaudeDriver {
        artifacts: false,
        binary,
        env: Default::default(),
        auth: AuthConfig::ApiKey {
            secret: None,
            env: None,
            base_url: Some("https://example.test".into()),
            keys: None,
        },
    }
}

/// 実物と同じく、保存済みセッションが無い `--resume` は stderr に理由を出して直ちに終了する。
const SESSION_CLI: &str = r#"
d=os.environ['CLAUDE_CONFIG_DIR']
open(os.environ['LAUNCH_LOG'],'a').write(' '.join(sys.argv[1:])+'\n') if 'LAUNCH_LOG' in os.environ else None
if '--resume' in sys.argv:
    sid=sys.argv[sys.argv.index('--resume')+1]
    if not os.path.exists(os.path.join(d,'projects','p',sid+'.jsonl')):
        sys.stderr.write('No conversation found with session ID: '+sid+'\n');sys.stderr.flush();sys.exit(1)
v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id'],'response':{}}})
read()
sid='sess-1' if '--resume' not in sys.argv else sys.argv[sys.argv.index('--resume')+1]
os.makedirs(os.path.join(d,'projects','p'),exist_ok=True)
open(os.path.join(d,'projects','p',sid+'.jsonl'),'w').write('x')
emit({'type':'assistant','message':{'content':[{'type':'text','text':'ok'}]}})
emit({'type':'result','is_error':False,'session_id':sid})
"#;

#[tokio::test]
async fn config_dir_keeps_the_session_for_the_next_turn() {
    let dir = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    let driver = session_driver(script(dir.path(), SESSION_CLI));
    let mut first = session_request();
    first.claude_config_dir = Some(config.path().to_owned());
    success(
        &collect(driver.run_turn(first).await.unwrap(), None).await,
        Some("sess-1"),
    );
    let mut second = session_request();
    second.claude_config_dir = Some(config.path().to_owned());
    second.resume_session_id = Some("sess-1".into());
    let restarted = second.session_restarted.clone();
    success(
        &collect(driver.run_turn(second).await.unwrap(), None).await,
        Some("sess-1"),
    );
    assert!(!restarted.restarted());
}

#[tokio::test]
async fn missing_resume_target_restarts_once_without_resume() {
    let dir = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    let log = dir.path().join("launches.log");
    let driver = session_driver(script(
        dir.path(),
        &format!("os.environ['LAUNCH_LOG']={:?}\n{SESSION_CLI}", log),
    ));
    let mut req = session_request();
    req.claude_config_dir = Some(config.path().to_owned());
    req.resume_session_id = Some("gone".into());
    let restarted = req.session_restarted.clone();
    success(
        &collect(driver.run_turn(req).await.unwrap(), None).await,
        Some("sess-1"),
    );
    assert!(restarted.restarted());
    let launches = std::fs::read_to_string(&log).unwrap();
    let launches: Vec<_> = launches.lines().collect();
    assert_eq!(launches.len(), 2, "{launches:?}");
    assert!(launches[0].contains("--resume gone"));
    assert!(!launches[1].contains("--resume"));
}

#[tokio::test]
async fn other_startup_failures_are_not_restarted() {
    let dir = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    let log = dir.path().join("launches.log");
    let driver = session_driver(script(
        dir.path(),
        &format!(
            "open({:?},'a').write('x')\nsys.stderr.write('boom\\n');sys.exit(1)",
            log
        ),
    ));
    let mut req = session_request();
    req.claude_config_dir = Some(config.path().to_owned());
    req.resume_session_id = Some("saved".into());
    let restarted = req.session_restarted.clone();
    let events = collect(driver.run_turn(req).await.unwrap(), None).await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TurnEvent::Error { code, .. } if code == "process_failed")),
        "{events:?}"
    );
    assert!(!restarted.restarted());
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "x");
}

#[tokio::test]
async fn resume_failure_without_a_session_directory_is_not_restarted() {
    // 隔離の会話ディレクトリを持たない実行 (従来の経路) は、失敗をそのまま返す。
    let dir = tempfile::tempdir().unwrap();
    let driver = session_driver(script(
        dir.path(),
        "sys.stderr.write('No conversation found with session ID: s\\n');sys.exit(1)",
    ));
    let mut req = session_request();
    req.resume_session_id = Some("s".into());
    let events = collect(driver.run_turn(req).await.unwrap(), None).await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TurnEvent::Error { code, .. } if code == "process_failed")),
        "{events:?}"
    );
}

#[tokio::test]
async fn image_parts_are_sent_as_image_blocks_and_large_lines_pass() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        r#"
v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id']}})
v=read();c=v['message']['content']
assert isinstance(c,list) and c[0]['type']=='text' and 'look' in c[0]['text']
assert c[1]=={'type':'image','source':{'type':'base64','media_type':'image/png','data':'A'*(2*1024*1024)}}
assert c[2]=={'type':'image','source':{'type':'url','url':'https://example.test/a.png'}}
emit({'type':'result','is_error':False,'session_id':'s'})
"#,
    );
    let mut req = request();
    with_image(&mut req, &big_png_data_url());
    if let kotoyose_protocol::MessageContent::Parts(parts) = &mut req.messages[0].content {
        parts.push(kotoyose_protocol::ContentPart::ImageUrl {
            image_url: serde_json::from_value(json!({"url":"https://example.test/a.png"})).unwrap(),
        });
    }
    let driver = ClaudeDriver {
        artifacts: false,
        binary,
        env: Default::default(),
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
    };
    success(
        &collect(driver.run_turn(req).await.unwrap(), None).await,
        Some("s"),
    );
}

#[tokio::test]
async fn text_only_turn_still_sends_a_plain_string() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        r#"
v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id']}})
v=read();assert v['message']['content']=='user: hello'
emit({'type':'result','is_error':False,'session_id':'s'})
"#,
    );
    let driver = ClaudeDriver {
        artifacts: false,
        binary,
        env: Default::default(),
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
    };
    success(
        &collect(driver.run_turn(request()).await.unwrap(), None).await,
        Some("s"),
    );
}

#[tokio::test]
async fn claude_oneshot_runs_toolless_without_a_session_or_project_docs() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        r#"
import os
i=sys.argv.index('--tools')
assert sys.argv[i+1]=='', sys.argv
assert '--disable-slash-commands' in sys.argv, sys.argv
assert '--no-session-persistence' in sys.argv, sys.argv
assert '--add-dir' not in sys.argv, sys.argv
assert 'CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD' not in os.environ
assert os.getcwd()==os.path.realpath(sys.argv[sys.argv.index('--system-prompt')+1])
v=read()
emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id'],'response':{}}})
assert read()['type']=='user'
emit({'type':'result','session_id':'s','is_error':False})
"#,
    );
    let driver = ClaudeDriver {
        artifacts: false,
        binary,
        env: Default::default(),
        auth: AuthConfig::Subscription {
            home: None,
            config_dir: None,
        },
    };
    let work = tempfile::tempdir().unwrap();
    let mut req = request();
    req.cwd = Some(work.path().to_string_lossy().into_owned());
    // スクリプトは作業フォルダの実パスを `--system-prompt` の値と突き合わせる。
    req.system_prompt = Some(
        work.path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
    );
    req.oneshot = Some(kotoyose_runtime::OneShotControl);
    success(
        &collect(driver.run_turn(req).await.unwrap(), None).await,
        Some("s"),
    );
}

/// 道具の引数が長い応答、子の agent の stream、道具の実行の待ち、次の応答、2 回目の `result`。
#[tokio::test]
async fn generation_time_covers_top_level_responses_only() {
    let dir = tempfile::tempdir().unwrap();
    let binary = script(
        dir.path(),
        r#"
import time
v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id']}})
read()
def event(e, parent=None): emit({'type':'stream_event','event':e,'parent_tool_use_id':parent})
def response(tokens, seconds, parent=None):
 event({'type':'message_start','message':{'id':'m'}},parent)
 event({'type':'content_block_start','index':0,'content_block':{'type':'tool_use','id':'w','name':'Write','input':{}}},parent)
 time.sleep(seconds)
 event({'type':'content_block_delta','index':0,'delta':{'type':'input_json_delta','partial_json':'{}'}},parent)
 event({'type':'message_delta','usage':{'output_tokens':tokens}},parent)
 event({'type':'message_stop'},parent)
response(100,0.3)
response(9000,0.1,'agent')
time.sleep(2)
response(20,0.3)
emit({'type':'result','is_error':False,'session_id':'s','usage':{'input_tokens':2,'output_tokens':9120}})
"#,
    );
    let driver = ClaudeDriver {
        artifacts: false,
        binary,
        env: Default::default(),
        auth: AuthConfig::Subscription {
            config_dir: None,
            home: None,
        },
    };
    let events = collect(driver.run_turn(request()).await.unwrap(), None).await;
    success(&events, Some("s"));
    let Some(TurnEvent::Usage {
        completion_tokens,
        generation_ms: Some(ms),
        generation_tokens,
        rate_source: Some(source),
        ..
    }) = events
        .iter()
        .find(|event| matches!(event, TurnEvent::Usage { .. }))
    else {
        panic!("{events:?}");
    };
    // 請求用のトークン数は変えない。
    assert_eq!(*completion_tokens, 9120);
    assert_eq!(*generation_tokens, Some(120));
    assert_eq!(source.as_str(), "measured");
    // 受け取る側の時計で測るので、待ち時間の合計 (600 ms) をわずかに下回ることがある。
    assert!((550..2000).contains(ms), "{ms}");
}

/// 前の turn の裏の作業が残っていると、再開した CLI は先にその通知だけの turn を走らせ、空の `result` を返す
/// (CLI 2.1.356 で確認)。そこで閉じると、送った文がモデルに渡らないまま「完了」になる。
#[tokio::test]
async fn the_result_of_a_task_notification_does_not_end_the_turn() {
    let run = |body: &'static str| async move {
        let dir = tempfile::tempdir().unwrap();
        let binary = script(
            dir.path(),
            &format!(
                r#"
v=read()
emit({{'type':'control_response','response':{{'subtype':'success','request_id':v['request_id'],'response':{{}}}}}})
mine=read()['uuid']
def lifecycle(state): emit({{'type':'command_lifecycle','command_uuid':mine,'state':state}})
def result(n,**more): emit({{'type':'result','is_error':False,'session_id':'s','usage':{{'input_tokens':n,'output_tokens':n}},**more}})
def text(t): emit({{'type':'assistant','message':{{'content':[{{'type':'text','text':t}}]}}}})
note={{'origin':{{'kind':'task-notification'}}}}
{body}"#
            ),
        );
        collect(
            ClaudeDriver {
                artifacts: false,
                binary,
                auth: AuthConfig::Subscription {
                    config_dir: None,
                    home: None,
                },
                env: Default::default(),
            }
            .run_turn(request())
            .await
            .unwrap(),
            None,
        )
        .await
    };
    let answer = |events: &[TurnEvent]| {
        assert!(matches!(events.last(), Some(TurnEvent::Done { .. })));
        events
            .iter()
            .filter_map(|event| match event {
                TurnEvent::TextDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<String>()
    };
    let events = run(
        "lifecycle('queued')\nresult(0,num_turns=0,**note)\nlifecycle('started')\ntext('pong')\nresult(3)",
    )
    .await;
    assert_eq!(answer(&events), "pong");
    // `command_lifecycle` を出さない CLI でも同じ。
    let events = run("result(0,num_turns=0,**note)\ntext('pong')\nresult(3)").await;
    assert_eq!(answer(&events), "pong");
    // 送った文が通知と同じ turn で始まっていたら、その `result` で終わる (次は来ないので待たない)。
    let events =
        run("lifecycle('started')\ntext('both')\nresult(3,**note)\nimport time;time.sleep(30)")
            .await;
    assert_eq!(answer(&events), "both");
}

#[tokio::test]
async fn the_session_id_is_reported_while_the_turn_runs() {
    let dir = tempfile::tempdir().unwrap();
    let driver = session_driver(script(
        dir.path(),
        "v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id'],'response':{}}})
read()
emit({'type':'system','subtype':'init','session_id':'sess-mid'})
emit({'type':'assistant','session_id':'sess-mid','message':{'content':[{'type':'text','text':'working'}]}})
import time;time.sleep(60)",
    ));
    let mut req = session_request();
    let (sink, mut session) = tokio::sync::watch::channel(None);
    req.session_restarted.connect(std::sync::Arc::new(sink));
    let mut stream = driver.run_turn(req).await.unwrap();
    // 完了の前に知らせる。Host が途中で止まっても再開先が残る。
    stream.next().await.unwrap();
    let reported = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        session.wait_for(Option::is_some),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    assert_eq!(reported.as_deref(), Some("sess-mid"));
}

#[tokio::test]
async fn a_required_resume_fails_instead_of_starting_over() {
    let dir = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    let log = dir.path().join("launches.log");
    let driver = session_driver(script(
        dir.path(),
        &format!("os.environ['LAUNCH_LOG']={:?}\n{SESSION_CLI}", log),
    ));
    let mut req = session_request();
    req.claude_config_dir = Some(config.path().to_owned());
    req.resume_session_id = Some("gone".into());
    req.session_restarted.require_resume();
    let failed = match driver.run_turn(req).await {
        Ok(stream) => collect(stream, None)
            .await
            .iter()
            .any(|event| matches!(event, TurnEvent::Error { .. })),
        Err(_) => true,
    };
    assert!(failed);
    let launches = std::fs::read_to_string(&log).unwrap();
    assert_eq!(launches.lines().count(), 1, "{launches}");
}

/// CLI は init を出した時点では会話を保存していないので、そのセッションは再開できない。
#[tokio::test]
async fn init_alone_does_not_report_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let driver = session_driver(script(
        dir.path(),
        "v=read();emit({'type':'control_response','response':{'subtype':'success','request_id':v['request_id'],'response':{}}})
read()
emit({'type':'system','subtype':'init','session_id':'sess-early'})",
    ));
    let mut req = session_request();
    let (sink, session) = tokio::sync::watch::channel(None);
    req.session_restarted.connect(std::sync::Arc::new(sink));
    collect(driver.run_turn(req).await.unwrap(), None).await;
    assert_eq!(*session.borrow(), None);
}
