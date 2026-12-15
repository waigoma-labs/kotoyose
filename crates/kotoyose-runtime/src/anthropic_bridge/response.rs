//! OpenAI の応答 → Anthropic の message。
use serde_json::{Value, json};

use super::THINKING_SIGNATURE;

/// OpenAI の finish_reason → Anthropic の stop_reason。tool_use があれば tool_use を優先する。
pub fn stop_reason(finish_reason: Option<&str>, has_tool_use: bool) -> &'static str {
    match finish_reason {
        Some("length") => "max_tokens",
        Some("content_filter") => "refusal",
        Some("tool_calls" | "function_call") => "tool_use",
        _ if has_tool_use => "tool_use",
        _ => "end_turn",
    }
}

/// OpenAI の usage → Anthropic の usage。cached 分は input から引く。
pub fn anthropic_usage(usage: &Value) -> Value {
    let get = |v: &Value| v.as_u64().unwrap_or(0);
    let cached = get(&usage["prompt_tokens_details"]["cached_tokens"]);
    json!({
        "input_tokens": get(&usage["prompt_tokens"]).saturating_sub(cached),
        "output_tokens": get(&usage["completion_tokens"]),
        "cache_read_input_tokens": cached,
    })
}

pub fn to_anthropic_message(response: &Value, model: &str) -> Value {
    let choice = &response["choices"][0];
    let message = &choice["message"];
    let mut content = Vec::new();
    let reasoning = ["reasoning_content", "reasoning"]
        .iter()
        .filter_map(|k| message[*k].as_str())
        .find(|t| !t.is_empty());
    if let Some(text) = reasoning {
        content
            .push(json!({"type": "thinking", "thinking": text, "signature": THINKING_SIGNATURE}));
    }
    if let Some(text) = message["content"].as_str().filter(|t| !t.is_empty()) {
        content.push(json!({"type": "text", "text": text}));
    }
    let mut has_tool_use = false;
    for call in message["tool_calls"].as_array().into_iter().flatten() {
        has_tool_use = true;
        let raw = call["function"]["arguments"].as_str().unwrap_or("");
        // 読めない・オブジェクトでない引数は包んで渡す (Claude Code の検証で落ち、モデルがやり直せる)
        let input = if raw.trim().is_empty() {
            json!({})
        } else {
            match serde_json::from_str::<Value>(raw) {
                Ok(parsed) if parsed.is_object() => parsed,
                _ => json!({"_raw_arguments": raw}),
            }
        };
        content.push(json!({
            "type": "tool_use",
            "id": call["id"].as_str().map(str::to_owned).unwrap_or_else(random_id),
            "name": call["function"]["name"].as_str().unwrap_or(""),
            "input": input,
        }));
    }
    let id = response["id"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(random_id);
    json!({
        "id": format!("msg_{id}"),
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": stop_reason(choice["finish_reason"].as_str(), has_tool_use),
        "stop_sequence": null,
        "usage": anthropic_usage(&response["usage"]),
    })
}

fn random_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> Value {
        json!({"id":"c1","choices":[{"message":{"reasoning_content":"r","content":"ok","tool_calls":[{"id":"t","type":"function","function":{"name":"Bash","arguments":"{\"command\":\"ls\"}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":100,"completion_tokens":7,"prompt_tokens_details":{"cached_tokens":40}}})
    }

    #[test]
    fn message_maps_reasoning_text_and_tools() {
        let m = to_anthropic_message(&sample(), "gpt-x");
        assert_eq!(m["id"], "msg_c1");
        assert_eq!(m["model"], "gpt-x");
        assert_eq!(m["role"], "assistant");
        assert_eq!(
            m["content"],
            json!([
                {"type":"thinking","thinking":"r","signature":"kyb1"},
                {"type":"text","text":"ok"},
                {"type":"tool_use","id":"t","name":"Bash","input":{"command":"ls"}},
            ])
        );
        assert_eq!(m["stop_reason"], "tool_use");
        assert_eq!(
            m["usage"],
            json!({"input_tokens":60,"output_tokens":7,"cache_read_input_tokens":40})
        );
        let mut alt = sample();
        let msg = alt["choices"][0]["message"].as_object_mut().unwrap();
        let r = msg.remove("reasoning_content").unwrap();
        msg.insert("reasoning".into(), r);
        assert_eq!(
            to_anthropic_message(&alt, "m")["content"][0]["thinking"],
            "r"
        );
    }

    #[test]
    fn cached_over_prompt_does_not_overflow() {
        let u = anthropic_usage(
            &json!({"prompt_tokens":5,"completion_tokens":1,"prompt_tokens_details":{"cached_tokens":9}}),
        );
        assert_eq!(u["input_tokens"], 0);
    }

    #[test]
    fn bad_arguments_are_wrapped() {
        let r = json!({"choices":[{"message":{"tool_calls":[{"id":"t","function":{"name":"X","arguments":"{oops"}}]},"finish_reason":"stop"}]});
        let m = to_anthropic_message(&r, "m");
        assert_eq!(m["content"][0]["input"], json!({"_raw_arguments":"{oops"}));
        assert_eq!(m["stop_reason"], "tool_use");
        assert!(m["id"].as_str().unwrap().starts_with("msg_"));
    }

    #[test]
    fn non_object_arguments_are_wrapped() {
        for raw in ["null", "[]", "3"] {
            let r = json!({"choices":[{"message":{"tool_calls":[{"id":"t","function":{"name":"X","arguments":raw}}]},"finish_reason":"tool_calls"}]});
            let m = to_anthropic_message(&r, "m");
            assert_eq!(m["content"][0]["input"], json!({"_raw_arguments": raw}));
        }
    }

    #[test]
    fn stop_reasons() {
        assert_eq!(stop_reason(Some("stop"), false), "end_turn");
        assert_eq!(stop_reason(Some("stop"), true), "tool_use");
        assert_eq!(stop_reason(Some("length"), false), "max_tokens");
        assert_eq!(stop_reason(Some("tool_calls"), false), "tool_use");
        assert_eq!(stop_reason(Some("function_call"), false), "tool_use");
        assert_eq!(stop_reason(Some("content_filter"), false), "refusal");
        assert_eq!(stop_reason(None, false), "end_turn");
    }
}
