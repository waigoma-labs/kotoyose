//! Anthropic Messages のリクエスト → OpenAI Chat Completions。
use serde_json::{Value, json};

use super::THINKING_SIGNATURE;

/// 400 で返す短い理由。
#[derive(Debug, PartialEq)]
pub struct BridgeRequestError(pub String);

pub fn to_openai_request(body: &Value, model: &str) -> Result<Value, BridgeRequestError> {
    let source = body["messages"]
        .as_array()
        .ok_or_else(|| BridgeRequestError("messages must be an array".into()))?;
    // reasoning を戻すのは、tool_result を含まない最後の user より後 (いまのツールの往復の中)
    let boundary = source
        .iter()
        .rposition(|m| m["role"] == "user" && !has_tool_result(&m["content"]));
    let mut messages = Vec::new();
    if let Some(system) = system_text(&body["system"]) {
        messages.push(json!({"role": "system", "content": system}));
    }
    for (i, message) in source.iter().enumerate() {
        let keep_reasoning = boundary.is_none_or(|b| i > b);
        match message["role"].as_str() {
            Some("assistant") => {
                messages.extend(assistant_message(&message["content"], keep_reasoning))
            }
            _ => user_messages(&message["content"], &mut messages),
        }
    }
    let mut out = json!({"model": model, "messages": messages});
    for key in ["max_tokens", "temperature", "top_p"] {
        if !body[key].is_null() {
            out[key] = body[key].clone();
        }
    }
    if !body["stop_sequences"].is_null() {
        out["stop"] = body["stop_sequences"].clone();
    }
    if body["stream"] == true {
        out["stream"] = json!(true);
        out["stream_options"] = json!({"include_usage": true});
    }
    let tools = convert_tools(&body["tools"]);
    if !tools.is_empty() {
        out["tools"] = Value::Array(tools);
        // tools が無いのに tool_choice を送ると 400 になる
        apply_tool_choice(&body["tool_choice"], &mut out);
    }
    Ok(out)
}

fn has_tool_result(content: &Value) -> bool {
    content
        .as_array()
        .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "tool_result"))
}

fn system_text(system: &Value) -> Option<String> {
    let text = match system {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => joined_text(blocks),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

fn joined_text(blocks: &[Value]) -> String {
    let texts: Vec<&str> = blocks
        .iter()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .collect();
    texts.join("\n")
}

/// 本文・tool_calls・reasoning のどれも無ければ None (空の assistant は 400 になる変換先がある)。
fn assistant_message(content: &Value, keep_reasoning: bool) -> Option<Value> {
    let mut texts = Vec::new();
    let mut reasoning = Vec::new();
    let mut calls = Vec::new();
    match content {
        Value::String(s) => texts.push(s.clone()),
        Value::Array(blocks) => {
            for block in blocks {
                match block["type"].as_str() {
                    Some("text") => texts.extend(block["text"].as_str().map(str::to_owned)),
                    Some("tool_use") => calls.push(json!({
                        "id": block["id"],
                        "type": "function",
                        "function": {
                            "name": block["name"],
                            "arguments": tool_arguments(&block["input"]),
                        },
                    })),
                    // 印付きの thinking だけ戻す (redacted_thinking と他社の署名は捨てる)
                    Some("thinking") if block["signature"] == THINKING_SIGNATURE => {
                        reasoning.extend(block["thinking"].as_str().map(str::to_owned));
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    let text = texts.join("\n");
    let mut out = json!({"role": "assistant"});
    out["content"] = if text.is_empty() && !calls.is_empty() {
        Value::Null
    } else {
        json!(text)
    };
    if !calls.is_empty() {
        out["tool_calls"] = Value::Array(calls);
    }
    let reasoning = reasoning.join("\n");
    let has_reasoning = keep_reasoning && !reasoning.is_empty();
    if has_reasoning {
        out["reasoning_content"] = json!(reasoning);
    }
    let empty = text.is_empty() && out.get("tool_calls").is_none() && !has_reasoning;
    (!empty).then_some(out)
}

/// input が無い・null のときは "{}" (空文字や null は変換先の検証で落ちる)。
fn tool_arguments(input: &Value) -> String {
    if input.is_null() {
        return "{}".into();
    }
    serde_json::to_string(input).unwrap_or_else(|_| "{}".into())
}

/// tool_result を先に tool メッセージとして出し、残りを user メッセージにする。
fn user_messages(content: &Value, out: &mut Vec<Value>) {
    let blocks = match content {
        Value::String(s) => {
            out.push(json!({"role": "user", "content": s}));
            return;
        }
        Value::Array(blocks) => blocks,
        _ => return,
    };
    let mut result_images = Vec::new();
    let mut parts = Vec::new();
    for block in blocks.iter().filter(|b| b["type"] == "tool_result") {
        let (mut text, images) = tool_result_content(&block["content"]);
        if block["is_error"] == true {
            text = format!("Error: {text}");
        }
        out.push(json!({"role": "tool", "tool_call_id": block["tool_use_id"], "content": text}));
        result_images.extend(images);
    }
    parts.extend(result_images);
    for block in blocks {
        match block["type"].as_str() {
            Some("tool_result") => {}
            Some("text") => parts.push(text_part(block["text"].as_str().unwrap_or(""))),
            Some("image") => parts.push(image_part(block)),
            other => parts.push(text_part(&format!(
                "[unsupported content: {}]",
                other.unwrap_or("unknown")
            ))),
        }
    }
    if parts.is_empty() {
        return;
    }
    let all_text = parts.iter().all(|p| p["type"] == "text");
    let content = if all_text {
        let texts: Vec<&str> = parts.iter().filter_map(|p| p["text"].as_str()).collect();
        json!(texts.join("\n"))
    } else {
        Value::Array(parts)
    };
    out.push(json!({"role": "user", "content": content}));
}

fn text_part(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

fn image_part(block: &Value) -> Value {
    let source = &block["source"];
    let url = if source["type"] == "base64" {
        format!(
            "data:{};base64,{}",
            source["media_type"].as_str().unwrap_or("image/png"),
            source["data"].as_str().unwrap_or("")
        )
    } else {
        source["url"].as_str().unwrap_or("").to_owned()
    };
    json!({"type": "image_url", "image_url": {"url": url}})
}

/// tool_result の content → (text, 画像の部品)。画像は tool メッセージに入れられない。
fn tool_result_content(content: &Value) -> (String, Vec<Value>) {
    match content {
        Value::String(s) => (s.clone(), Vec::new()),
        Value::Array(blocks) => {
            let images = blocks
                .iter()
                .filter(|b| b["type"] == "image")
                .map(image_part)
                .collect();
            (joined_text(blocks), images)
        }
        _ => (String::new(), Vec::new()),
    }
}

fn convert_tools(tools: &Value) -> Vec<Value> {
    let Some(tools) = tools.as_array() else {
        return Vec::new();
    };
    tools
        .iter()
        // input_schema が無い (サーバー側ツール) ものは落とす
        .filter(|t| t["input_schema"].is_object())
        .map(|t| {
            let mut parameters = t["input_schema"].clone();
            if let Some(map) = parameters.as_object_mut() {
                map.remove("$schema");
            }
            let mut function = json!({"name": t["name"], "parameters": parameters});
            if let Some(description) = t["description"].as_str() {
                function["description"] = json!(description);
            }
            json!({"type": "function", "function": function})
        })
        .collect()
}

fn apply_tool_choice(choice: &Value, out: &mut Value) {
    let mapped = match choice["type"].as_str() {
        Some("auto") => json!("auto"),
        Some("any") => json!("required"),
        Some("none") => json!("none"),
        Some("tool") => json!({"type": "function", "function": {"name": choice["name"]}}),
        _ => return,
    };
    out["tool_choice"] = mapped;
    if choice["disable_parallel_tool_use"] == true {
        out["parallel_tool_calls"] = json!(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn conv(body: Value) -> Value {
        to_openai_request(&body, "m").unwrap()
    }

    #[test]
    fn system_and_text_become_messages() {
        let out = to_openai_request(
            &json!({"system":[{"type":"text","text":"A"},{"type":"text","text":"B"}],
                "messages":[{"role":"user","content":"hi"}],"stream":true}),
            "mdl",
        )
        .unwrap();
        assert_eq!(
            out["messages"][0],
            json!({"role":"system","content":"A\nB"})
        );
        assert_eq!(out["messages"][1], json!({"role":"user","content":"hi"}));
        assert_eq!(out["model"], "mdl");
        assert_eq!(out["stream"], true);
        assert_eq!(out["stream_options"], json!({"include_usage": true}));
    }

    #[test]
    fn tool_results_come_first_and_images_follow() {
        let out = conv(json!({"messages":[
            {"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Read","input":{"p":1}}]},
            {"role":"user","content":[
                {"type":"text","text":"見て"},
                {"type":"tool_result","tool_use_id":"t1","is_error":true,"content":[
                    {"type":"text","text":"boom"},
                    {"type":"image","source":{"type":"base64","media_type":"image/png","data":"AAA"}}]}]}]}));
        let m = &out["messages"];
        assert_eq!(
            m[0]["tool_calls"][0],
            json!({"id":"t1","type":"function","function":{"name":"Read","arguments":"{\"p\":1}"}})
        );
        assert_eq!(
            m[1],
            json!({"role":"tool","tool_call_id":"t1","content":"Error: boom"})
        );
        assert_eq!(
            m[2],
            json!({"role":"user","content":[
                {"type":"image_url","image_url":{"url":"data:image/png;base64,AAA"}},
                {"type":"text","text":"見て"}]})
        );
    }

    #[test]
    fn tool_result_only_adds_no_empty_user() {
        let out = conv(json!({"messages":[
            {"role":"assistant","content":[{"type":"tool_use","id":"a","name":"X","input":{}},
                                           {"type":"tool_use","id":"b","name":"X","input":{}}]},
            {"role":"user","content":[
                {"type":"tool_result","tool_use_id":"a"},
                {"type":"tool_result","tool_use_id":"b","content":null}]}]}));
        let m = out["messages"].as_array().unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m[1], json!({"role":"tool","tool_call_id":"a","content":""}));
        assert_eq!(m[2], json!({"role":"tool","tool_call_id":"b","content":""}));
    }

    #[test]
    fn url_image_and_unsupported_blocks() {
        let out = conv(json!({"messages":[{"role":"user","content":[
            {"type":"image","source":{"type":"url","url":"http://x/y.png"}},
            {"type":"document","source":{}}]}]}));
        assert_eq!(
            out["messages"][0]["content"],
            json!([{"type":"image_url","image_url":{"url":"http://x/y.png"}},
                   {"type":"text","text":"[unsupported content: document]"}])
        );
    }

    #[test]
    fn thinking_round_trips_only_in_the_current_tool_loop() {
        let th = |t: &str| json!({"type":"thinking","thinking":t,"signature":"kyb1"});
        let tu = |id: &str| json!({"type":"tool_use","id":id,"name":"X","input":{}});
        let out = conv(json!({"messages":[
            {"role":"user","content":"q0"},
            {"role":"assistant","content":[th("older")]},
            {"role":"user","content":"q1"},
            {"role":"assistant","content":[th("old"), tu("a")]},
            {"role":"user","content":[{"type":"tool_result","tool_use_id":"a","content":"r"},
                                      {"type":"text","text":"<system-reminder>x"}]},
            {"role":"assistant","content":[th("new"), tu("b")]},
            {"role":"user","content":[{"type":"tool_result","tool_use_id":"b","content":"r"}]},
            {"role":"assistant","content":[
                {"type":"thinking","thinking":"fake","signature":"real"},
                {"type":"redacted_thinking","data":"zz"},
                {"type":"text","text":"done"}]}]}));
        let m = out["messages"].as_array().unwrap();
        let rc: Vec<Option<&str>> = m
            .iter()
            .filter(|x| x["role"] == "assistant")
            .map(|x| x["reasoning_content"].as_str())
            .collect();
        // "older" は reasoning が捨てられ空になるので assistant ごと出ない
        assert_eq!(rc, vec![Some("old"), Some("new"), None]);
    }

    #[test]
    fn tools_and_tool_choice_map() {
        let out = conv(json!({"messages":[{"role":"user","content":"x"}],
            "tools":[
              {"name":"A","description":"d","input_schema":{"$schema":"s","type":"object"}},
              {"type":"web_search_20250305","name":"web_search"}],
            "tool_choice":{"type":"auto","disable_parallel_tool_use":true}}));
        assert_eq!(
            out["tools"],
            json!([{"type":"function","function":{"name":"A","description":"d","parameters":{"type":"object"}}}])
        );
        assert_eq!(out["tool_choice"], "auto");
        assert_eq!(out["parallel_tool_calls"], false);
        let c = |tc: Value| {
            conv(
                json!({"messages":[{"role":"user","content":"x"}],"tool_choice":tc,
                "tools":[{"name":"X","input_schema":{"type":"object"}}]}),
            )["tool_choice"]
                .clone()
        };
        assert_eq!(c(json!({"type":"any"})), "required");
        assert_eq!(c(json!({"type":"none"})), "none");
        assert_eq!(
            c(json!({"type":"tool","name":"X"})),
            json!({"type":"function","function":{"name":"X"}})
        );
    }

    #[test]
    fn unknown_fields_are_dropped() {
        let out = conv(json!({"messages":[{"role":"user","content":[
                {"type":"text","text":"x","cache_control":{"type":"ephemeral"}}]}],
            "context_management":{},"output_config":{},"thinking":{"type":"enabled"},
            "metadata":{},"top_k":3,"cache_control":{},
            "stop_sequences":["X"],"max_tokens":9,"temperature":0.5,"top_p":0.9}));
        let o = out.as_object().unwrap();
        for k in [
            "context_management",
            "output_config",
            "thinking",
            "metadata",
            "top_k",
            "cache_control",
            "stop_sequences",
        ] {
            assert!(!o.contains_key(k), "{k}");
        }
        assert_eq!(out["stop"], json!(["X"]));
        assert_eq!(out["max_tokens"], 9);
        assert_eq!(out["temperature"], 0.5);
        assert_eq!(out["top_p"], 0.9);
        assert!(!out.to_string().contains("cache_control"));
    }

    #[test]
    fn server_side_tools_only_leave_no_tool_fields() {
        let out = conv(json!({"messages":[{"role":"user","content":"x"}],
            "tools":[{"type":"web_search_20250305","name":"web_search"}],
            "tool_choice":{"type":"any","disable_parallel_tool_use":true}}));
        for k in ["tools", "tool_choice", "parallel_tool_calls"] {
            assert!(out.get(k).is_none(), "{k}");
        }
        let none =
            conv(json!({"messages":[{"role":"user","content":"x"}],"tool_choice":{"type":"auto"}}));
        assert!(none.get("tool_choice").is_none());
    }

    #[test]
    fn missing_tool_use_input_becomes_empty_object() {
        let out = conv(json!({"messages":[
            {"role":"assistant","content":[{"type":"tool_use","id":"a","name":"X"},
                {"type":"tool_use","id":"b","name":"X","input":null}]}]}));
        let calls = &out["messages"][0]["tool_calls"];
        assert_eq!(calls[0]["function"]["arguments"], "{}");
        assert_eq!(calls[1]["function"]["arguments"], "{}");
    }

    #[test]
    fn empty_assistant_message_is_skipped() {
        let out = conv(json!({"messages":[
            {"role":"user","content":"q"},
            {"role":"assistant","content":[{"type":"thinking","thinking":"x","signature":"real"}]},
            {"role":"user","content":"q2"}]}));
        let roles: Vec<&str> = out["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, vec!["user", "user"]);
    }

    #[test]
    fn rejects_malformed() {
        assert!(to_openai_request(&json!({}), "m").is_err());
        assert!(to_openai_request(&json!({"messages":"x"}), "m").is_err());
    }
}
