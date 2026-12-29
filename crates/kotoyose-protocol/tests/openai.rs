use kotoyose_domain::TurnEvent;
use kotoyose_protocol::{
    ChatCompletionRequest, ChatMessage, ContentPart, MessageContent, sse_data_line,
    turn_event_to_sse, validate_image_url,
};
use serde_json::{Value, json};

fn data_json(sse: &str) -> Value {
    let line = sse.lines().next().expect("sse line");
    assert!(line.starts_with("data: "), "{line}");
    assert!(sse.ends_with("\n\n"), "{sse:?}");
    serde_json::from_str(&line["data: ".len()..]).expect("sse json")
}

#[test]
fn parses_chat_completion_request_and_defaults_stream_to_false() {
    let request: ChatCompletionRequest = serde_json::from_value(json!({
        "model": "cursor-cli",
        "messages": [
            {"role": "system", "content": "be brief"},
            {"role": "user", "content": [
                {"type": "text", "text": "look"},
                {"type": "image_url", "image_url": {"url": "https://cdn.example/a.png", "detail": "low"}},
                {"type": "image_url", "image_url": {"url": "http://cdn.example/b.png"}},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}
            ]}
        ],
        "temperature": 0.2,
        "max_tokens": 32,
        "cwd": "/work/repo",
        "reasoning_effort": "high",
        "service_tier": "priority",
        "tools": [{"type": "function", "function": {"name": "read"}}],
        "tool_choice": "auto",
        "metadata": {"kotoyose": {"schema_version": "1"}}
    }))
    .unwrap();
    assert!(!request.stream);
    assert_eq!(request.model, "cursor-cli");
    assert_eq!(request.temperature, Some(0.2));
    assert_eq!(request.max_tokens, Some(32));
    let ChatMessage { content, .. } = &request.messages[1];
    let MessageContent::Parts(parts) = content else {
        panic!("expected parts");
    };
    assert!(matches!(parts[0], ContentPart::Text { .. }));
    assert!(matches!(parts[3], ContentPart::ImageUrl { .. }));
}

#[test]
fn rejects_invalid_image_mime_bad_base64_and_too_many_images() {
    let bad_mime = json!({"role": "user", "content": [
        {"type": "image_url", "image_url": {"url": "data:image/bmp;base64,AAAA"}}
    ]});
    let err = serde_json::from_value::<ChatMessage>(bad_mime).unwrap_err();
    assert!(err.to_string().contains("image_url"), "{err}");

    let bad_b64 = json!({"role": "user", "content": [
        {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAA"}}
    ]});
    assert!(serde_json::from_value::<ChatMessage>(bad_b64).is_err());

    let ftp = json!({"role": "user", "content": [
        {"type": "image_url", "image_url": {"url": "ftp://cdn.example/a.png"}}
    ]});
    assert!(serde_json::from_value::<ChatMessage>(ftp).is_err());

    let mut parts = Vec::new();
    for _ in 0..21 {
        parts.push(json!({"type": "image_url", "image_url": {"url": "https://cdn.example/a.png"}}));
    }
    let too_many = json!({"role": "user", "content": parts});
    let err = serde_json::from_value::<ChatMessage>(too_many).unwrap_err();
    assert!(err.to_string().contains("20"), "{err}");
}

#[test]
fn image_validation_keeps_padding_and_size_rules_across_blocks() {
    for mime in ["jpeg", "png", "gif", "webp"] {
        let prefix = format!("data:image/{mime};base64,");
        let block = "AAAA".repeat(1024);
        for tail in ["", "Zg==", "Zm8=", "Zm9v"] {
            validate_image_url(&format!("{prefix}{block}{tail}")).unwrap();
        }
        for tail in ["AA", "A===", "A!AA", "AAAA\n", "Zh==", "Zm9="] {
            assert!(validate_image_url(&format!("{prefix}{block}{tail}")).is_err());
        }
        let padded_middle = format!("{prefix}{}Zg==AAAA", &block[..4092]);
        assert!(validate_image_url(&padded_middle).is_err());
        assert!(validate_image_url(&prefix).is_err());
    }
    let chars = 4 * (20 * 1024 * 1024_usize).div_ceil(3);
    let mut url = format!("data:image/png;base64,{}=", "A".repeat(chars - 1));
    validate_image_url(&url).unwrap();
    url.pop();
    url.push('A');
    assert!(validate_image_url(&url).unwrap_err().contains("20 MiB"));
}

#[test]
fn rejects_oversized_image_data_url_before_decoding() {
    let encoded = "A".repeat(4 * (20 * 1024 * 1024_usize).div_ceil(3) + 1);
    let message = json!({"role": "user", "content": [
        {"type": "image_url", "image_url": {"url": format!("data:image/webp;base64,{encoded}")}}
    ]});
    let err = serde_json::from_value::<ChatMessage>(message).unwrap_err();
    assert!(err.to_string().contains("20 MiB"), "{err}");
}

#[test]
fn projects_every_turn_event_into_sse() {
    let cases = [
        TurnEvent::TextDelta {
            text: "hello".into(),
            block: None,
        },
        TurnEvent::ThinkingDelta { text: "hmm".into() },
        TurnEvent::ToolCall {
            id: "call-1".into(),
            name: "read".into(),
            kind: "function".into(),
            title: "Read file".into(),
            status: "running".into(),
            input: None,
        },
        TurnEvent::ToolResult {
            id: "call-1".into(),
            is_error: false,
            summary: "ok".into(),
            output: None,
        },
        TurnEvent::UserSteer {
            text: "use the cache".into(),
        },
        TurnEvent::PermissionRequest {
            request_id: "req-1".into(),
            tool_call_id: "call-1".into(),
            title: "Allow read".into(),
            tool_kind: "function".into(),
            questions: None,
            command: None,
            review: Vec::new(),
            once: false,
        },
        TurnEvent::SubagentProgress {
            mode: None,
            id: "sub-1".into(),
            alias: "researcher".into(),
            status: "running".into(),
            summary: None,
            conversation_key: None,
            compose: None,
        },
        TurnEvent::RunTarget {
            model_ref: "claude/claude-haiku-5-5".into(),
            connection: "cli".into(),
            combo: Some("fast".into()),
        },
        TurnEvent::Usage {
            prompt_tokens: 3,
            completion_tokens: 4,
            cache_read_tokens: 1,
            input_includes_cache: false,
            cache_read_unknown: false,
            cache_write_tokens: 2,
            cost_usd: None,
            context_tokens: None,
            context_window: None,
            generation_ms: None,
            generation_tokens: None,
            rate_source: None,
        },
        TurnEvent::Warning {
            message: "MCP 'docs' is not approved on this child".into(),
        },
        TurnEvent::Done {
            runtime_session_id: Some("sess".into()),
            finish_reason: "stop".into(),
        },
        TurnEvent::Error {
            code: "provider_down".into(),
            message: "unavailable".into(),
            retryable: true,
        },
    ];
    for event in cases {
        let sse = turn_event_to_sse("chatcmpl-1", 1_700_000_000, "cursor-cli", &event)
            .expect("every variant produces SSE");
        assert!(sse.starts_with("data: "), "{event:?} -> {sse}");
        match event {
            TurnEvent::TextDelta { .. } => {
                let body = data_json(&sse);
                assert_eq!(body["object"], "chat.completion.chunk");
                assert_eq!(body["id"], "chatcmpl-1");
                assert_eq!(body["model"], "cursor-cli");
                assert_eq!(body["choices"][0]["delta"]["content"], "hello");
            }
            TurnEvent::ToolCall { .. } => {
                let body = data_json(&sse);
                assert_eq!(body["object"], "kotoyose.event");
                assert_eq!(body["kind"], "tool_call");
                assert_eq!(body["tool_kind"], "function");
                assert_eq!(body["id"], "call-1");
            }
            TurnEvent::ToolResult { .. } => {
                let body = data_json(&sse);
                assert_eq!(body["kind"], "tool_call_update");
                assert_eq!(body["is_error"], false);
            }
            TurnEvent::PermissionRequest { .. } => {
                let body = data_json(&sse);
                assert_eq!(body["kind"], "permission_request");
                assert_eq!(body["request_id"], "req-1");
                assert_eq!(body["tool_call_id"], "call-1");
                assert_eq!(body["tool_kind"], "function");
                assert_eq!(body["options"], json!(["allow_once", "reject_once"]));
            }
            TurnEvent::SubagentProgress { .. } => {
                assert_eq!(data_json(&sse)["kind"], "subagent_progress");
            }
            TurnEvent::UserSteer { .. } => {
                let body = data_json(&sse);
                assert_eq!(body["kind"], "user_steer");
                assert_eq!(body["text"], "use the cache");
            }
            TurnEvent::RunTarget { .. } => {
                let body = data_json(&sse);
                assert_eq!(body["kind"], "run_target");
                assert_eq!(body["model_ref"], "claude/claude-haiku-5-5");
                assert_eq!(body["connection"], "cli");
                assert_eq!(body["combo"], "fast");
            }
            TurnEvent::ThinkingDelta { .. } => {
                let body = data_json(&sse);
                assert_eq!(body["kind"], "thinking_delta");
                assert_eq!(body["text"], "hmm");
            }
            TurnEvent::Warning { .. } => {
                let body = data_json(&sse);
                assert_eq!(body["object"], "kotoyose.event");
                assert_eq!(body["kind"], "warning");
                assert_eq!(body["message"], "MCP 'docs' is not approved on this child");
            }
            TurnEvent::Usage { .. } => {
                let body = data_json(&sse);
                assert_eq!(body["kind"], "usage");
                assert_eq!(body["prompt_tokens"], 3);
            }
            TurnEvent::Done { .. } => {
                assert!(sse.contains("data: [DONE]\n\n"), "{sse}");
                let finish = sse.split("data: [DONE]").next().unwrap();
                let body = data_json(finish);
                assert_eq!(body["object"], "chat.completion.chunk");
                assert_eq!(body["choices"][0]["finish_reason"], "stop");
            }
            TurnEvent::Error { .. } => {
                let body = data_json(&sse);
                assert_eq!(body["error"]["code"], "provider_down");
                assert_eq!(body["error"]["message"], "unavailable");
            }
        }
    }
}

#[test]
fn sse_data_line_wraps_json() {
    let line = sse_data_line(&json!({"ok": true}));
    assert_eq!(line, "data: {\"ok\":true}\n\n");
}

#[test]
fn stream_usage_option_defaults_and_roundtrips() {
    for (options, expected) in [
        (None, false),
        (Some(json!({})), false),
        (Some(json!({"include_usage":false})), false),
        (Some(json!({"include_usage":true})), true),
    ] {
        let mut body =
            json!({"model":"test","messages":[{"role":"user","content":"hi"}],"stream":true});
        if let Some(options) = options {
            body["stream_options"] = options;
        }
        let request: ChatCompletionRequest = serde_json::from_value(body).unwrap();
        assert_eq!(
            request
                .stream_options
                .as_ref()
                .is_some_and(|o| o.include_usage),
            expected
        );
        let roundtrip: ChatCompletionRequest =
            serde_json::from_value(serde_json::to_value(&request).unwrap()).unwrap();
        assert_eq!(roundtrip, request);
    }
}

#[test]
fn tool_frames_carry_input_and_output() {
    for (input, output) in [
        (None, None),
        (
            Some(json!({"command":"ls"})),
            Some(kotoyose_domain::ToolOutput {
                exit_code: Some(2),
                ..Default::default()
            }),
        ),
    ] {
        let call = TurnEvent::ToolCall {
            id: "a".into(),
            name: "Bash".into(),
            kind: "execute".into(),
            title: "ls".into(),
            status: "pending".into(),
            input: input.clone(),
        };
        let result = TurnEvent::ToolResult {
            id: "a".into(),
            is_error: true,
            summary: "failed".into(),
            output: output.clone(),
        };
        let call = data_json(&turn_event_to_sse("id", 1, "model", &call).unwrap());
        let result = data_json(&turn_event_to_sse("id", 1, "model", &result).unwrap());
        assert_eq!(call.get("input"), input.as_ref());
        assert_eq!(
            result.get("output").cloned(),
            output.map(|_| json!({"exit_code":2}))
        );
        assert!(call.get("output").is_none());
        assert!(result.get("input").is_none());
    }
}

#[test]
fn usage_frame_context_fields_optional() {
    for (context_tokens, context_window) in [(None, None), (Some(123), Some(200000))] {
        let event = TurnEvent::Usage {
            prompt_tokens: 1,
            completion_tokens: 2,
            cache_read_tokens: 0,
            input_includes_cache: false,
            cache_read_unknown: false,
            cache_write_tokens: 0,
            cost_usd: None,
            context_tokens,
            context_window,
            generation_ms: None,
            generation_tokens: None,
            rate_source: None,
        };
        let frame = data_json(&turn_event_to_sse("id", 1, "model", &event).unwrap());
        assert_eq!(
            frame.get("context_tokens").cloned(),
            context_tokens.map(|n| json!(n))
        );
        assert_eq!(
            frame.get("context_window").cloned(),
            context_window.map(|n| json!(n))
        );
    }
}

#[test]
fn text_block_does_not_change_openai_chunk_bytes() {
    let make = |block| TurnEvent::TextDelta {
        text: "hello".into(),
        block,
    };
    let render = |event: TurnEvent| turn_event_to_sse("id", 1, "model", &event).unwrap();
    let plain = render(make(None));
    assert_eq!(plain, render(make(Some("message:0".into()))));
    assert_eq!(
        plain,
        concat!(
            r#"data: {"id":"id","object":"chat.completion.chunk","created":1,"model":"model","choices":[{"index":0,"delta":{"content":"hello"}}]}"#,
            "\n\n",
        )
    );
}

#[test]
fn subagent_progress_frame_carries_mode_conversation_key_and_compose() {
    use kotoyose_domain::delegation::ComposeRequest;
    let event = TurnEvent::SubagentProgress {
        mode: Some("async".into()),
        id: "delegate:delegate-1".into(),
        alias: "worker".into(),
        status: "in_progress".into(),
        summary: None,
        conversation_key: Some("delegate-1".into()),
        compose: Some(ComposeRequest {
            model: "claude/claude-opus-5-5".into(),
            effort: Some("high".into()),
            toolset: Some("dev".into()),
            place: Some("host".into()),
            approval: None,
        }),
    };
    let body = data_json(&turn_event_to_sse("id", 0, "m", &event).unwrap());
    assert_eq!(body["mode"], "async");
    assert_eq!(body["conversation_key"], "delegate-1");
    assert_eq!(body["compose"]["model"], "claude/claude-opus-5-5");
    assert_eq!(body["compose"]["place"], "host");
    // 付かないときはキー自体を出さず、既存のフレームを変えない。
    let plain = TurnEvent::SubagentProgress {
        mode: None,
        id: "s".into(),
        alias: "a".into(),
        status: "completed".into(),
        summary: None,
        conversation_key: None,
        compose: None,
    };
    let body = data_json(&turn_event_to_sse("id", 0, "m", &plain).unwrap());
    assert!(body.get("conversation_key").is_none());
    assert!(body.get("compose").is_none());
    assert!(body.get("mode").is_none());
}

#[test]
fn handoff_consent_is_opt_in_and_never_set_by_delegation() {
    let selection: kotoyose_protocol::TurnSelection =
        serde_json::from_value(json!({"allow_training_handoff": true})).unwrap();
    assert!(selection.allow_training_handoff);
    assert!(!kotoyose_protocol::TurnSelection::default().allow_training_handoff);
    // 付けない値は直列化にも出ない。
    let value = serde_json::to_value(kotoyose_protocol::TurnSelection::default()).unwrap();
    assert!(value.get("allow_training_handoff").is_none());
    let composed =
        kotoyose_protocol::TurnSelection::from(kotoyose_domain::delegation::ComposeRequest {
            model: "pool".into(),
            effort: None,
            toolset: None,
            place: None,
            approval: None,
        });
    assert!(!composed.allow_training_handoff);
}

#[test]
fn question_requests_carry_questions_and_answer_options() {
    let event = TurnEvent::PermissionRequest {
        request_id: "req-q".into(),
        tool_call_id: "call-q".into(),
        title: "Question".into(),
        tool_kind: "other".into(),
        questions: Some(vec![kotoyose_domain::ApprovalQuestion {
            id: "q1".into(),
            header: "Pick".into(),
            question: "Which?".into(),
            options: vec![kotoyose_domain::QuestionOption {
                label: "A".into(),
                description: "first".into(),
            }],
            multi_select: true,
            allow_other: true,
            is_secret: false,
        }]),
        command: None,
        review: Vec::new(),
        once: false,
    };
    let sse = turn_event_to_sse("chatcmpl-1", 1_700_000_000, "m", &event).unwrap();
    let body = data_json(&sse);
    assert_eq!(body["kind"], "permission_request");
    assert_eq!(body["options"], json!(["answer", "reject_once"]));
    assert_eq!(body["questions"][0]["id"], "q1");
    assert_eq!(body["questions"][0]["options"][0]["label"], "A");
    assert_eq!(body["questions"][0]["multi_select"], true);
    // 質問のない要求の形は変わらない。
    let plain = TurnEvent::PermissionRequest {
        request_id: "r".into(),
        tool_call_id: "c".into(),
        title: "t".into(),
        tool_kind: "execute".into(),
        questions: None,
        command: None,
        review: Vec::new(),
        once: false,
    };
    let plain = data_json(&turn_event_to_sse("c", 1, "m", &plain).unwrap());
    assert!(plain.get("questions").is_none());
    assert_eq!(plain["options"], json!(["allow_once", "reject_once"]));
    assert!(plain.get("once").is_none());
}
