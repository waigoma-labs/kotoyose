//! OpenAI の chat completion チャンク → Anthropic の SSE イベントの状態機械。I/O は持たない。
use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::THINKING_SIGNATURE;
use super::errors::error_body;
use super::response::{anthropic_usage, stop_reason};
use crate::redact::redact;

/// SSE の 1 イベント。
pub struct SseEvent {
    pub event: &'static str,
    pub data: Value,
}

impl SseEvent {
    pub fn to_bytes(&self) -> Vec<u8> {
        format!("event: {}\ndata: {}\n\n", self.event, self.data).into_bytes()
    }
}

/// エラー文の最大文字数。
const MESSAGE_LIMIT: usize = 200;

/// 開いているブロックの種類。
#[derive(PartialEq, Clone, Copy)]
enum Open {
    Thinking,
    Text,
    Tool(u64),
}

/// OpenAI 側の index ごとのツール呼び出し。
#[derive(Default)]
struct ToolCall {
    id: Option<String>,
    name: Option<String>,
    /// 溜めた引数の全体。
    args: String,
    /// ブロックへ流した長さ。
    emitted: usize,
    started: bool,
}

pub struct StreamTranslator {
    message_id: String,
    model: String,
    secrets: Vec<String>,
    open: Option<Open>,
    /// 次の content block の index。
    next_index: u64,
    tools: BTreeMap<u64, ToolCall>,
    has_tool_use: bool,
    /// tool_use の開始後に来た reasoning / text。end() でまとめて出す。
    held_thinking: String,
    held_text: String,
    finish_reason: Option<String>,
    usage: Option<Value>,
    done: bool,
}

impl StreamTranslator {
    /// `secrets` は途中のエラー文の伏せ字用。
    pub fn new(message_id: String, model: String, secrets: Vec<String>) -> Self {
        Self {
            message_id,
            model,
            secrets,
            open: None,
            next_index: 0,
            tools: BTreeMap::new(),
            has_tool_use: false,
            held_thinking: String::new(),
            held_text: String::new(),
            finish_reason: None,
            usage: None,
            done: false,
        }
    }

    pub fn ping() -> SseEvent {
        SseEvent {
            event: "ping",
            data: json!({"type": "ping"}),
        }
    }

    pub fn start(&mut self) -> Vec<SseEvent> {
        let message = json!({
            "id": self.message_id, "type": "message", "role": "assistant",
            "model": self.model, "content": [], "stop_reason": null, "stop_sequence": null,
            "usage": {"input_tokens": 0, "output_tokens": 0},
        });
        vec![SseEvent {
            event: "message_start",
            data: json!({"type": "message_start", "message": message}),
        }]
    }

    /// OpenAI のチャンク 1 つを変換する。
    pub fn push(&mut self, chunk: &Value) -> Vec<SseEvent> {
        if self.done {
            return Vec::new();
        }
        if let Some(error) = chunk.get("error").filter(|e| !e.is_null()) {
            let (kind, message) = error_parts(error);
            return self.fail(kind, &message);
        }
        let mut out = Vec::new();
        if let Some(usage) = chunk.get("usage").filter(|u| u.is_object()) {
            self.usage = Some(usage.clone());
        }
        let Some(choice) = chunk["choices"].get(0) else {
            return out;
        };
        let delta = &choice["delta"];
        for key in ["reasoning_content", "reasoning"] {
            if let Some(text) = delta[key].as_str().filter(|t| !t.is_empty()) {
                if self.has_tool_use {
                    self.held_thinking.push_str(text);
                    continue;
                }
                self.switch_to(Open::Thinking, &mut out);
                out.push(self.delta_event("thinking_delta", "thinking", text));
            }
        }
        if let Some(text) = delta["content"].as_str().filter(|t| !t.is_empty()) {
            if self.has_tool_use {
                self.held_text.push_str(text);
            } else {
                self.switch_to(Open::Text, &mut out);
                out.push(self.delta_event("text_delta", "text", text));
            }
        }
        if let Some(calls) = delta["tool_calls"].as_array() {
            for (position, call) in calls.iter().enumerate() {
                self.push_tool_fragment(call, position as u64, &mut out);
            }
        }
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.finish_reason = Some(reason.to_owned());
        }
        out
    }

    /// 本文の終わり (`[DONE]`)。
    pub fn end(&mut self) -> Vec<SseEvent> {
        if self.done {
            return Vec::new();
        }
        let Some(reason) = self.finish_reason.clone() else {
            return self.fail("api_error", "upstream ended before finishing");
        };
        self.done = true;
        let mut out = Vec::new();
        // 溜めたままのツール呼び出しを index 順に 1 ブロックずつ出す
        let pending: Vec<u64> = self
            .tools
            .iter()
            .filter(|(_, t)| !t.started && t.name.is_some())
            .map(|(i, _)| *i)
            .collect();
        for index in pending {
            self.switch_to(Open::Tool(index), &mut out);
        }
        // tool_use の後に来て溜めた reasoning / text を新しいブロックで出す
        if !self.held_thinking.is_empty() {
            self.switch_to(Open::Thinking, &mut out);
            let text = std::mem::take(&mut self.held_thinking);
            out.push(self.delta_event("thinking_delta", "thinking", &text));
        }
        if !self.held_text.is_empty() {
            self.switch_to(Open::Text, &mut out);
            let text = std::mem::take(&mut self.held_text);
            out.push(self.delta_event("text_delta", "text", &text));
        }
        self.close_open(&mut out);
        let usage = anthropic_usage(self.usage.as_ref().unwrap_or(&Value::Null));
        let stop = stop_reason(Some(&reason), self.has_tool_use);
        out.push(SseEvent {
            event: "message_delta",
            data: json!({"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": null}, "usage": usage}),
        });
        out.push(SseEvent {
            event: "message_stop",
            data: json!({"type": "message_stop"}),
        });
        out
    }

    /// 開いたブロックは閉じずに `error` だけ出して終える。
    pub fn fail(&mut self, kind: &'static str, message: &str) -> Vec<SseEvent> {
        if self.done {
            return Vec::new();
        }
        self.done = true;
        let message: String = redact(message, &self.secrets)
            .chars()
            .take(MESSAGE_LIMIT)
            .collect();
        vec![SseEvent {
            event: "error",
            data: error_body(kind, &message),
        }]
    }

    fn push_tool_fragment(&mut self, call: &Value, position: u64, out: &mut Vec<SseEvent>) {
        let index = call["index"].as_u64().unwrap_or(position);
        let tool = self.tools.entry(index).or_default();
        if let Some(id) = call["id"].as_str().filter(|s| !s.is_empty()) {
            tool.id.get_or_insert_with(|| id.to_owned());
        }
        if let Some(name) = call["function"]["name"].as_str().filter(|s| !s.is_empty()) {
            tool.name.get_or_insert_with(|| name.to_owned());
        }
        if let Some(args) = call["function"]["arguments"].as_str() {
            tool.args.push_str(args);
        }
        let (started, named) = (tool.started, tool.name.is_some());
        match self.open {
            // 開いている自分のブロックへ流す
            Some(Open::Tool(i)) if i == index => self.flush_args(index, out),
            // 別のツールが開いている間は溜めるだけ
            Some(Open::Tool(_)) => {}
            _ if !started && named => self.switch_to(Open::Tool(index), out),
            _ => {}
        }
    }

    /// 開くブロックを切り替える。違う種類なら前を閉じてから開く。
    fn switch_to(&mut self, target: Open, out: &mut Vec<SseEvent>) {
        if self.open == Some(target) {
            return;
        }
        self.close_open(out);
        let index = self.next_index;
        self.next_index += 1;
        let block = match target {
            Open::Thinking => json!({"type": "thinking", "thinking": ""}),
            Open::Text => json!({"type": "text", "text": ""}),
            Open::Tool(i) => {
                let tool = self.tools.get_mut(&i).expect("tool exists");
                tool.started = true;
                self.has_tool_use = true;
                let id = tool.id.clone().unwrap_or_else(|| format!("call_{i}"));
                json!({"type": "tool_use", "id": id, "name": tool.name, "input": {}})
            }
        };
        out.push(SseEvent {
            event: "content_block_start",
            data: json!({"type": "content_block_start", "index": index, "content_block": block}),
        });
        self.open = Some(target);
        if let Open::Tool(i) = target {
            self.flush_args(i, out);
        }
    }

    fn close_open(&mut self, out: &mut Vec<SseEvent>) {
        let Some(open) = self.open.take() else {
            return;
        };
        let index = self.next_index - 1;
        match open {
            Open::Thinking => out.push(SseEvent {
                event: "content_block_delta",
                data: json!({"type": "content_block_delta", "index": index,
                    "delta": {"type": "signature_delta", "signature": THINKING_SIGNATURE}}),
            }),
            Open::Tool(_) | Open::Text => {}
        }
        out.push(SseEvent {
            event: "content_block_stop",
            data: json!({"type": "content_block_stop", "index": index}),
        });
    }

    /// 溜めた引数のうち未送信の分を `input_json_delta` で出す。
    fn flush_args(&mut self, tool_index: u64, out: &mut Vec<SseEvent>) {
        let block = self.next_index - 1;
        let Some(tool) = self.tools.get_mut(&tool_index) else {
            return;
        };
        if tool.emitted >= tool.args.len() {
            return;
        }
        let part = tool.args[tool.emitted..].to_owned();
        tool.emitted = tool.args.len();
        out.push(SseEvent {
            event: "content_block_delta",
            data: json!({"type": "content_block_delta", "index": block,
                "delta": {"type": "input_json_delta", "partial_json": part}}),
        });
    }

    /// 現在のブロックへのテキスト系の delta。
    fn delta_event(&self, delta_type: &str, field: &str, text: &str) -> SseEvent {
        SseEvent {
            event: "content_block_delta",
            data: json!({"type": "content_block_delta", "index": self.next_index - 1,
                "delta": {"type": delta_type, field: text}}),
        }
    }
}

/// error オブジェクト → (種別, 文)。429 か rate_limit は overloaded_error。
fn error_parts(error: &Value) -> (&'static str, String) {
    let is_429 = |v: &Value| v.as_u64() == Some(429) || v.as_str() == Some("429");
    let limited = |v: &Value| v.as_str().is_some_and(|s| s.contains("rate_limit"));
    let kind = if is_429(&error["code"])
        || is_429(&error["status"])
        || limited(&error["type"])
        || limited(&error["code"])
    {
        "overloaded_error"
    } else {
        "api_error"
    };
    let message = error["message"]
        .as_str()
        .or_else(|| error.as_str())
        .unwrap_or("upstream error");
    (kind, message.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(chunks: &[Value]) -> Vec<SseEvent> {
        let mut t = StreamTranslator::new("msg_1".into(), "m".into(), vec!["sk-secret".into()]);
        let mut out = t.start();
        for c in chunks {
            out.extend(t.push(c));
        }
        out.extend(t.end());
        out
    }
    fn names(ev: &[SseEvent]) -> Vec<&'static str> {
        ev.iter().map(|e| e.event).collect()
    }
    fn delta(d: Value) -> Value {
        json!({"choices":[{"index":0,"delta":d}]})
    }
    fn finish(r: &str) -> Value {
        json!({"choices":[{"index":0,"delta":{},"finish_reason":r}]})
    }
    fn joined_json(ev: &[SseEvent], index: u64) -> String {
        ev.iter()
            .filter(|e| e.data["index"] == index && e.data["delta"]["type"] == "input_json_delta")
            .map(|e| e.data["delta"]["partial_json"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn text_only() {
        let ev = run(&[
            delta(json!({"content":"he"})),
            delta(json!({"content":"llo"})),
            finish("stop"),
        ]);
        assert_eq!(
            names(&ev),
            [
                "message_start",
                "content_block_start",
                "content_block_delta",
                "content_block_delta",
                "content_block_stop",
                "message_delta",
                "message_stop"
            ]
        );
        assert_eq!(ev[0].data["message"]["id"], "msg_1");
        assert_eq!(ev[1].data["index"], 0);
        assert_eq!(ev[1].data["content_block"]["type"], "text");
        assert_eq!(ev[3].data["delta"]["text"], "llo");
        assert_eq!(ev[5].data["delta"]["stop_reason"], "end_turn");
        assert!(
            ev[0]
                .to_bytes()
                .starts_with(b"event: message_start\ndata: {")
        );
    }

    #[test]
    fn reasoning_then_text_then_tool() {
        let ev = run(&[
            delta(json!({"reasoning_content":"hm"})),
            delta(json!({"content":"ok"})),
            delta(
                json!({"tool_calls":[{"index":0,"id":"c1","function":{"name":"f","arguments":"{\"a\""}}]}),
            ),
            delta(json!({"tool_calls":[{"index":0,"function":{"arguments":":1}"}}]})),
            finish("tool_calls"),
        ]);
        assert_eq!(
            names(&ev),
            [
                "message_start",
                "content_block_start",
                "content_block_delta",
                "content_block_delta",
                "content_block_stop",
                "content_block_start",
                "content_block_delta",
                "content_block_stop",
                "content_block_start",
                "content_block_delta",
                "content_block_delta",
                "content_block_stop",
                "message_delta",
                "message_stop"
            ]
        );
        assert_eq!(ev[1].data["content_block"]["type"], "thinking");
        assert_eq!(ev[2].data["delta"]["thinking"], "hm");
        assert_eq!(ev[3].data["delta"]["type"], "signature_delta");
        assert_eq!(ev[3].data["delta"]["signature"], "kyb1");
        assert_eq!(ev[5].data["index"], 1);
        assert_eq!(ev[8].data["index"], 2);
        assert_eq!(ev[8].data["content_block"]["id"], "c1");
        assert_eq!(ev[8].data["content_block"]["name"], "f");
        assert_eq!(ev[8].data["content_block"]["input"], json!({}));
        assert_eq!(ev[9].data["delta"]["partial_json"], "{\"a\"");
        assert_eq!(ev[10].data["delta"]["partial_json"], ":1}");
        assert_eq!(ev[12].data["delta"]["stop_reason"], "tool_use");
    }

    #[test]
    fn openrouter_reasoning_key() {
        let ev = run(&[delta(json!({"reasoning":"x"})), finish("stop")]);
        assert_eq!(ev[1].data["content_block"]["type"], "thinking");
    }

    #[test]
    fn interleaved_tool_calls_are_serialized() {
        let tc = |i: u64, id: Option<&str>, args: &str| {
            let mut c = json!({"index":i,"function":{"arguments":args}});
            if let Some(id) = id {
                c["id"] = json!(id);
                c["function"]["name"] = json!(format!("n{i}"));
            }
            delta(json!({"tool_calls":[c]}))
        };
        let ev = run(&[
            tc(0, Some("a"), "{\"x\""),
            tc(1, Some("b"), "{\"y\""),
            tc(0, None, ":1}"),
            tc(1, None, ":2}"),
            finish("tool_calls"),
        ]);
        let shape: Vec<(&str, u64)> = ev
            .iter()
            .filter(|e| e.event.starts_with("content_block_st"))
            .map(|e| (e.event, e.data["index"].as_u64().unwrap()))
            .collect();
        assert_eq!(
            shape,
            [
                ("content_block_start", 0),
                ("content_block_stop", 0),
                ("content_block_start", 1),
                ("content_block_stop", 1)
            ]
        );
        assert_eq!(joined_json(&ev, 0), "{\"x\":1}");
        assert_eq!(joined_json(&ev, 1), "{\"y\":2}");
    }

    #[test]
    fn whole_tool_call_in_one_chunk() {
        let ev = run(&[
            delta(json!({"tool_calls":[
                {"index":0,"id":"a","function":{"name":"f","arguments":"{}"}},
                {"index":1,"id":"b","function":{"name":"g","arguments":"{\"k\":1}"}}
            ]})),
            finish("tool_calls"),
        ]);
        let starts: Vec<&Value> = ev
            .iter()
            .filter(|e| e.event == "content_block_start")
            .map(|e| &e.data["content_block"])
            .collect();
        assert_eq!(starts.len(), 2);
        assert_eq!(starts[0]["name"], "f");
        assert_eq!(starts[1]["name"], "g");
        assert_eq!(joined_json(&ev, 1), "{\"k\":1}");
    }

    #[test]
    fn name_arrives_late() {
        let ev = run(&[
            delta(json!({"tool_calls":[{"index":0,"function":{"arguments":"{\"a\""}}]})),
            delta(
                json!({"tool_calls":[{"index":0,"id":"c","function":{"name":"f","arguments":":1}"}}]}),
            ),
            finish("tool_calls"),
        ]);
        let start = ev
            .iter()
            .find(|e| e.event == "content_block_start")
            .unwrap();
        assert_eq!(start.data["content_block"]["name"], "f");
        assert_eq!(start.data["content_block"]["id"], "c");
        assert_eq!(joined_json(&ev, 0), "{\"a\":1}");
    }

    #[test]
    fn usage_after_finish_is_reported() {
        let mut t = StreamTranslator::new("m".into(), "x".into(), vec![]);
        t.start();
        t.push(&delta(json!({"content":"a"})));
        assert!(t.push(&finish("stop")).is_empty());
        assert!(
            t.push(&json!({"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":3}}))
                .is_empty()
        );
        let ev = t.end();
        let md = ev.iter().find(|e| e.event == "message_delta").unwrap();
        assert_eq!(md.data["usage"]["output_tokens"], 3);
        assert_eq!(md.data["usage"]["input_tokens"], 10);
        assert_eq!(ev.last().unwrap().event, "message_stop");
    }

    #[test]
    fn truncated_stream_ends_with_error() {
        let ev = run(&[delta(json!({"content":"a"}))]);
        let last = ev.last().unwrap();
        assert_eq!(last.event, "error");
        assert_eq!(last.data["error"]["type"], "api_error");
        assert!(!names(&ev).contains(&"message_stop"));
        assert!(!names(&ev).contains(&"content_block_stop"));
    }

    #[test]
    fn error_chunk_mid_stream() {
        let mut t = StreamTranslator::new("m".into(), "x".into(), vec!["sk-secret".into()]);
        t.start();
        t.push(&delta(json!({"content":"a"})));
        let ev = t.push(&json!({"error":{"code":429,"message":"slow sk-secret"}}));
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].event, "error");
        assert_eq!(ev[0].data["error"]["type"], "overloaded_error");
        assert!(!ev[0].data.to_string().contains("sk-secret"));
        assert!(t.end().is_empty());
        assert!(t.push(&delta(json!({"content":"b"}))).is_empty());
    }

    #[test]
    fn other_error_is_api_error() {
        let mut t = StreamTranslator::new("m".into(), "x".into(), vec![]);
        let ev = t.push(&json!({"error":{"code":"server_error","message":"boom"}}));
        assert_eq!(ev[0].data["error"]["type"], "api_error");
        let ev = StreamTranslator::new("m".into(), "x".into(), vec![])
            .push(&json!({"error":{"type":"rate_limit_exceeded","message":"x"}}));
        assert_eq!(ev[0].data["error"]["type"], "overloaded_error");
    }

    #[test]
    fn empty_choices_and_null_fields_are_ignored() {
        let mut t = StreamTranslator::new("m".into(), "x".into(), vec![]);
        t.start();
        assert!(t.push(&json!({"choices":[]})).is_empty());
        assert!(
            t.push(&delta(
                json!({"content":null,"reasoning_content":null,"tool_calls":null})
            ))
            .is_empty()
        );
        assert!(t.push(&delta(json!({"content":""}))).is_empty());
    }

    fn tcall(i: u64, id: Option<&str>, args: &str) -> Value {
        let mut c = json!({"index":i,"function":{"arguments":args}});
        if let Some(id) = id {
            c["id"] = json!(id);
            c["function"]["name"] = json!(format!("n{i}"));
        }
        delta(json!({"tool_calls":[c]}))
    }
    fn block_text(ev: &[SseEvent], field: &str, dtype: &str) -> String {
        ev.iter()
            .filter(|e| e.data["delta"]["type"] == dtype)
            .map(|e| e.data["delta"][field].as_str().unwrap())
            .collect()
    }
    fn contiguous(ev: &[SseEvent]) {
        let starts: Vec<u64> = ev
            .iter()
            .filter(|e| e.event == "content_block_start")
            .map(|e| e.data["index"].as_u64().unwrap())
            .collect();
        assert_eq!(starts, (0..starts.len() as u64).collect::<Vec<_>>());
    }

    #[test]
    fn text_between_tool_fragments_keeps_arguments() {
        let ev = run(&[
            tcall(0, Some("a"), "{\"a\""),
            delta(json!({"content":"hi"})),
            tcall(0, None, ":1}"),
            finish("tool_calls"),
        ]);
        assert_eq!(joined_json(&ev, 0), "{\"a\":1}");
        assert_eq!(block_text(&ev, "text", "text_delta"), "hi");
        let text_start = ev
            .iter()
            .find(|e| e.data["content_block"]["type"] == "text")
            .unwrap();
        assert_eq!(text_start.data["index"], 1);
        contiguous(&ev);
        assert_eq!(ev.last().unwrap().event, "message_stop");
    }

    #[test]
    fn reasoning_between_tool_fragments_keeps_arguments() {
        let ev = run(&[
            tcall(0, Some("a"), "{\"a\""),
            delta(json!({"reasoning_content":"why"})),
            tcall(0, None, ":1}"),
            finish("tool_calls"),
        ]);
        assert_eq!(joined_json(&ev, 0), "{\"a\":1}");
        assert_eq!(block_text(&ev, "thinking", "thinking_delta"), "why");
        assert_eq!(block_text(&ev, "signature", "signature_delta"), "kyb1");
        contiguous(&ev);
    }

    #[test]
    fn second_tool_starts_then_first_continues() {
        let ev = run(&[
            tcall(0, Some("a"), "{\"x\""),
            tcall(1, Some("b"), "{\"y\""),
            tcall(0, None, ":1}"),
            tcall(1, None, ":2}"),
            finish("tool_calls"),
        ]);
        assert_eq!(joined_json(&ev, 0), "{\"x\":1}");
        assert_eq!(joined_json(&ev, 1), "{\"y\":2}");
        contiguous(&ev);
    }

    #[test]
    fn fragment_without_index_uses_array_position() {
        let ev = run(&[
            delta(json!({"tool_calls":[
                {"id":"a","function":{"name":"f","arguments":"{}"}},
                {"id":"b","function":{"name":"g","arguments":"{}"}}
            ]})),
            finish("tool_calls"),
        ]);
        assert_eq!(
            ev.iter()
                .filter(|e| e.event == "content_block_start")
                .count(),
            2
        );
    }
}
