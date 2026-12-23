use crate::turns::cancelled_event;
use futures_util::StreamExt;
use kotoyose_domain::TurnEvent;
use kotoyose_runtime::{SteerInbox, TurnStream, redact::Redactor};
use tokio::sync::watch;

#[cfg(test)]
pub(super) fn guarded_stream(stream: TurnStream, secrets: Vec<String>) -> TurnStream {
    guarded_cancellable_stream(stream, secrets, None, None)
}

/// キャンセル通知を待つ。通知源が無い、または閉じている場合は待ち続ける。
pub(super) async fn cancelled(cancel: &mut Option<watch::Receiver<bool>>) {
    if let Some(cancel) = cancel
        && cancel.changed().await.is_ok()
    {
        return;
    }
    std::future::pending::<()>().await;
}

/// 出力を伏せ字化する。キャンセル時は保留中のテキストを流し切ってから cancelled で終える。
/// `steer` は driver に渡した途中指示の受け口。キャンセルで driver を捨てるときは、渡ったのに driver が
/// まだ流していない途中指示を、代わりに流す。
pub(super) fn guarded_cancellable_stream(
    stream: TurnStream,
    secrets: Vec<String>,
    mut cancel: Option<watch::Receiver<bool>>,
    steer: Option<SteerInbox>,
) -> TurnStream {
    Box::pin(async_stream::stream! {
        let mut stream = stream;
        let redactor = Redactor::new(secrets);
        let mut text = redactor.block_output_guard();
        let mut thinking = redactor.output_guard();
        loop {
            let event = tokio::select! {
                biased;
                _ = cancelled(&mut cancel) => {
                    // 捨てる前に受け取る。
                    let unsent = steer.as_ref().map(SteerInbox::take_unsent).unwrap_or_default();
                    drop(stream);
                    for flushed in flush(&mut text, &mut thinking, &redactor) { yield flushed; }
                    for text in unsent {
                        yield redacted(TurnEvent::UserSteer { text }, &redactor);
                    }
                    yield cancelled_event();
                    return;
                }
                event = stream.next() => match event {
                    Some(event) => event,
                    None => break,
                },
            };
            match &event {
                // 本文と思考が入れ替わるときは、もう一方の保留分を先に出して順番を保つ。ただし秘密値の途中かも
                // しれない保留分は、続きと合わせて伏せるために残す。
                TurnEvent::TextDelta { text: delta, block } => {
                    if !delta.is_empty() && thinking.ends_cleanly() {
                        let ready = thinking.finish();
                        if !ready.is_empty() { yield TurnEvent::ThinkingDelta { text: ready }; }
                    }
                    for (block, text) in text.push(delta, block.as_deref()) {
                        yield safe_text_delta(text, block, &redactor);
                    }
                    continue;
                }
                TurnEvent::ThinkingDelta { text: delta } => {
                    if !delta.is_empty() && text.ends_cleanly() {
                        for (block, text) in text.finish() {
                            yield safe_text_delta(text, block, &redactor);
                        }
                    }
                    let ready = thinking.push(delta);
                    if !ready.is_empty() { yield TurnEvent::ThinkingDelta { text: ready }; }
                    continue;
                }
                // ツールなど別種のイベントの前に、保留中のテキストを順序どおり確定させる。
                TurnEvent::ToolCall { .. } | TurnEvent::ToolResult { .. } | TurnEvent::PermissionRequest { .. }
                | TurnEvent::Warning { .. } | TurnEvent::UserSteer { .. } | TurnEvent::Done { .. } | TurnEvent::Error { .. } => {
                    for flushed in flush(&mut text, &mut thinking, &redactor) { yield flushed; }
                }
                _ => {}
            }
            yield redacted(event, &redactor);
        }
        for flushed in flush(&mut text, &mut thinking, &redactor) { yield flushed; }
    })
}

fn redact_truncated_tool_fields(event: &mut TurnEvent, redactor: &Redactor) {
    use kotoyose_runtime::drivers::{TOOL_INPUT_TRUNCATION_MARKER, TOOL_STRING_MAX_BYTES};
    use serde_json::Value;

    fn input(value: &mut Value, redactor: &Redactor) {
        match value {
            Value::String(text) => {
                if let Some(prefix) = text.strip_suffix(TOOL_INPUT_TRUNCATION_MARKER) {
                    *text = redactor.redact_truncated_suffix(prefix) + TOOL_INPUT_TRUNCATION_MARKER;
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|value| input(value, redactor)),
            Value::Object(items) => items.values_mut().for_each(|value| input(value, redactor)),
            _ => {}
        }
    }

    fn output(text: &mut String, redactor: &Redactor) {
        // UTF-8 の境界に合わせるため、上限から最大 3 バイト短い場合がある。
        if (TOOL_STRING_MAX_BYTES - 3..=TOOL_STRING_MAX_BYTES).contains(&text.len()) {
            *text = redactor.redact_truncated_suffix(text);
        }
    }

    match event {
        TurnEvent::ToolCall {
            input: Some(value), ..
        } => input(value, redactor),
        TurnEvent::ToolResult {
            summary,
            output: Some(details),
            ..
        } if details.truncated => {
            output(summary, redactor);
            if let Some(text) = &mut details.text {
                output(text, redactor);
            }
            for diff in &mut details.diffs {
                output(&mut diff.path, redactor);
                for text in [&mut diff.old_text, &mut diff.new_text, &mut diff.unified]
                    .into_iter()
                    .flatten()
                {
                    output(text, redactor);
                }
            }
        }
        _ => {}
    }
}

fn flush(
    text: &mut kotoyose_runtime::redact::BlockOutputGuard,
    thinking: &mut kotoyose_runtime::redact::OutputGuard,
    redactor: &Redactor,
) -> Vec<TurnEvent> {
    let mut events = Vec::new();
    let ready = thinking.finish();
    if !ready.is_empty() {
        events.push(TurnEvent::ThinkingDelta { text: ready });
    }
    events.extend(
        text.finish()
            .into_iter()
            .map(|(block, text)| safe_text_delta(text, block, redactor)),
    );
    events
}

fn redacted(mut event: TurnEvent, redactor: &Redactor) -> TurnEvent {
    redact_truncated_tool_fields(&mut event, redactor);
    let mut value = serde_json::to_value(&event).expect("turn event");
    redactor.redact_value(&mut value);
    let mut event = serde_json::from_value(value).expect("redacted turn event");
    kotoyose_runtime::drivers::cap_tool_event(&mut event);
    event
}

fn safe_text_delta(text: String, block: Option<String>, redactor: &Redactor) -> TurnEvent {
    let mut block = block;
    if let Some(id) = &mut block {
        redactor.redact_string(id);
    }
    TurnEvent::TextDelta { text, block }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn guard_redacts_secret_split_at_input_cap() {
        let secret = "private-value";
        let input = kotoyose_runtime::drivers::cap_tool_input(serde_json::json!({
            "value": format!("{}{secret}", "x".repeat(64 * 1024 - 8)),
        }));
        let call = TurnEvent::ToolCall {
            id: "call".into(),
            kind: "read".into(),
            title: "Read".into(),
            name: "Read".into(),
            status: "running".into(),
            input: Some(input),
        };
        let events: Vec<_> = guarded_stream(
            Box::pin(futures_util::stream::iter([call])),
            vec![secret.into()],
        )
        .collect()
        .await;
        let serialized = serde_json::to_string(&events).unwrap();
        assert!(
            !serialized.contains("private-"),
            "{:?}",
            &serialized[serialized.len() - 70..]
        );
    }

    #[tokio::test]
    async fn a_refused_tool_list_is_redacted_before_it_is_capped() {
        let secret = "private-value";
        let max = kotoyose_runtime::drivers::WARNING_MESSAGE_MAX_CHARS;
        let prefix = "The agent cancelled the turn after a tool was refused: ";
        let message = |pad: usize| {
            format!(
                "{prefix}{}{secret} (execute), {}",
                "a".repeat(pad),
                "あ".repeat(max)
            )
        };
        let events = [
            // 秘密値がちょうど上限の切り口をまたぐ位置。
            TurnEvent::Error {
                code: "tool_refused".into(),
                message: message(max - prefix.chars().count() - 5),
                retryable: false,
            },
            // 上限より手前に収まる位置。
            TurnEvent::Error {
                code: "tool_refused".into(),
                message: format!("{prefix}run {secret} (execute)"),
                retryable: false,
            },
        ];
        let out: Vec<_> = guarded_stream(
            Box::pin(futures_util::stream::iter(events)),
            vec![secret.into()],
        )
        .collect()
        .await;
        let [
            TurnEvent::Error { message: cut, .. },
            TurnEvent::Error { message: short, .. },
        ] = &out[..]
        else {
            panic!("unexpected events: {out:?}");
        };
        assert!(cut.chars().count() <= max, "{}", cut.chars().count());
        for text in [cut, short] {
            assert!(!text.contains("private-"), "{text}");
            assert!(!text.contains(secret), "{text}");
        }
        assert!(short.contains("run [REDACTED] (execute)"), "{short}");
    }

    #[tokio::test]
    async fn a_warning_message_is_redacted_and_capped() {
        let secret = "private-value";
        let long = format!(
            "MCP failed with {secret} {}",
            "あ".repeat(kotoyose_runtime::drivers::WARNING_MESSAGE_MAX_CHARS)
        );
        let out: Vec<_> = guarded_stream(
            Box::pin(futures_util::stream::iter([
                TurnEvent::Warning {
                    message: format!("token {secret} leaked"),
                },
                TurnEvent::Warning { message: long },
            ])),
            vec![secret.into()],
        )
        .collect()
        .await;
        let [
            TurnEvent::Warning { message: first },
            TurnEvent::Warning { message: second },
        ] = &out[..]
        else {
            panic!("unexpected events: {out:?}");
        };
        assert!(
            !first.contains(secret) && first.starts_with("token "),
            "{first}"
        );
        assert!(!second.contains(secret), "{second}");
        assert_eq!(
            second.chars().count(),
            kotoyose_runtime::drivers::WARNING_MESSAGE_MAX_CHARS
        );
    }

    #[tokio::test]
    async fn text_before_a_tool_is_flushed_in_order() {
        let text = "Here is the then report the result to you.";
        let events = [
            TurnEvent::TextDelta {
                text: text.into(),
                block: Some("m:0".into()),
            },
            TurnEvent::ToolCall {
                id: "t".into(),
                kind: "read".into(),
                title: "Read".into(),
                name: "Read".into(),
                status: "in_progress".into(),
                input: None,
            },
        ];
        let out: Vec<_> = guarded_stream(Box::pin(futures_util::stream::iter(events)), vec![])
            .collect()
            .await;
        let [
            TurnEvent::TextDelta { text: a, block },
            TurnEvent::TextDelta { text: b, .. },
            TurnEvent::ToolCall { .. },
        ] = &out[..]
        else {
            panic!("unexpected order: {out:?}");
        };
        assert_eq!(format!("{a}{b}"), text);
        assert_eq!(block.as_deref(), Some("m:0"));
    }

    #[tokio::test]
    async fn text_before_a_user_steer_is_flushed_in_order_and_the_steer_is_redacted() {
        let events = [
            TurnEvent::TextDelta {
                text: "Here is the then report the result to you.".into(),
                block: Some("m:0".into()),
            },
            TurnEvent::UserSteer {
                text: "use token sk-secret-123 please".into(),
            },
            TurnEvent::TextDelta {
                text: "second".into(),
                block: Some("m:1".into()),
            },
        ];
        let out: Vec<_> = guarded_stream(
            Box::pin(futures_util::stream::iter(events)),
            vec!["sk-secret-123".into()],
        )
        .collect()
        .await;
        let steer_at = out
            .iter()
            .position(|event| matches!(event, TurnEvent::UserSteer { .. }))
            .expect("the steer passes through");
        let before: String = out[..steer_at]
            .iter()
            .filter_map(|event| match event {
                TurnEvent::TextDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(before, "Here is the then report the result to you.");
        let TurnEvent::UserSteer { text } = &out[steer_at] else {
            unreachable!()
        };
        assert!(!text.contains("sk-secret-123"), "{text}");
    }

    fn said(text: &str) -> TurnEvent {
        TurnEvent::TextDelta {
            text: text.into(),
            block: None,
        }
    }

    fn thought(text: &str) -> TurnEvent {
        TurnEvent::ThinkingDelta { text: text.into() }
    }

    /// 種類ごとに続きをつなげた並び。
    async fn order(events: Vec<TurnEvent>, secret: &str) -> Vec<(char, String)> {
        let mut out: Vec<(char, String)> = Vec::new();
        let mut stream = guarded_stream(
            Box::pin(futures_util::stream::iter(events)),
            vec![secret.into()],
        );
        while let Some(event) = stream.next().await {
            let (kind, text) = match event {
                TurnEvent::TextDelta { text, .. } => ('a', text),
                TurnEvent::ThinkingDelta { text } => ('t', text),
                other => panic!("{other:?}"),
            };
            match out.last_mut() {
                Some((last, joined)) if *last == kind => joined.push_str(&text),
                _ => out.push((kind, text)),
            }
        }
        out
    }

    #[tokio::test]
    async fn thinking_and_text_keep_their_order() {
        let events = [
            "I will answer.",
            "The answer is long enough.",
            "Hm.",
            "The end.",
        ];
        let out = order(
            vec![
                thought(events[0]),
                said(events[1]),
                thought(events[2]),
                said(events[3]),
            ],
            "private-value",
        )
        .await;
        let expected: Vec<_> = "tata".chars().zip(events.map(str::to_owned)).collect();
        assert_eq!(out, expected);
    }

    /// 思考を挟んで分かれた秘密値は、つなげた本文に残さない。
    #[tokio::test]
    async fn thinking_does_not_flush_a_split_secret() {
        let out = order(
            vec![said("It is private-"), thought("Hm."), said("value")],
            "private-value",
        )
        .await;
        let text: String = out
            .iter()
            .filter(|(kind, _)| *kind == 'a')
            .map(|(_, text)| text.as_str())
            .collect();
        assert_eq!(text, "It is [REDACTED]");
    }

    #[tokio::test]
    async fn usage_does_not_flush_a_split_secret() {
        let events = [
            TurnEvent::TextDelta {
                text: "private-".into(),
                block: None,
            },
            TurnEvent::Usage {
                prompt_tokens: 1,
                completion_tokens: 1,
                cache_read_tokens: 0,
                cache_read_unknown: true,
                input_includes_cache: false,
                cache_write_tokens: 0,
                cost_usd: None,
                context_tokens: None,
                context_window: None,
                generation_ms: None,
                generation_tokens: None,
                rate_source: None,
            },
            TurnEvent::TextDelta {
                text: "value".into(),
                block: None,
            },
        ];
        let out = guarded_stream(
            Box::pin(futures_util::stream::iter(events)),
            vec!["private-value".into()],
        )
        .collect::<Vec<_>>()
        .await;
        assert!(
            matches!(&out[..], [TurnEvent::Usage { .. }, TurnEvent::TextDelta { text, .. }] if text == "[REDACTED]")
        );
    }

    #[tokio::test]
    async fn cancellation_flushes_held_text_before_the_cancelled_error() {
        let (signal, receiver) = watch::channel(false);
        let source = async_stream::stream! {
            yield TurnEvent::TextDelta { text: "Here is the then report t".into(), block: Some("m:0".into()) };
            futures_util::future::pending::<()>().await;
        };
        let mut out = guarded_cancellable_stream(Box::pin(source), vec![], Some(receiver), None);
        let mut text = String::new();
        // 保留分があるため、キャンセル前は先頭部分だけが届く。
        let first = out.next().await.unwrap();
        let TurnEvent::TextDelta { text: head, .. } = first else {
            panic!("expected text");
        };
        text.push_str(&head);
        signal.send(true).unwrap();
        while let Some(event) = out.next().await {
            match event {
                TurnEvent::TextDelta { text: tail, .. } => text.push_str(&tail),
                TurnEvent::Error { code, .. } => {
                    assert_eq!(code, "cancelled");
                    assert_eq!(text, "Here is the then report t");
                    return;
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        panic!("stream ended without cancelled error");
    }

    #[tokio::test]
    async fn guard_keeps_blocks_and_redacts_across_the_boundary() {
        let input = [("private-", "one"), ("value. Two", "two")].map(|(text, block)| {
            TurnEvent::TextDelta {
                text: text.into(),
                block: Some(block.into()),
            }
        });
        let events: Vec<_> = guarded_stream(
            Box::pin(futures_util::stream::iter(input)),
            vec!["private-value".into()],
        )
        .collect()
        .await;
        assert_eq!(
            events,
            [
                TurnEvent::TextDelta {
                    text: "[REDACTED]".into(),
                    block: Some("one".into())
                },
                TurnEvent::TextDelta {
                    text: ". Two".into(),
                    block: Some("two".into())
                },
            ]
        );
    }
}
