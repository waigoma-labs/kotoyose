//! count_tokens の見積もり (変換先に相当する API が無いため)。
use serde_json::Value;

/// 画像 1 枚あたりの見積もり。
const IMAGE_TOKENS: u64 = 1600;

/// system・メッセージの text・ツールの JSON の文字数 / 4 (切り上げ) + 画像。
pub fn estimate_input_tokens(body: &Value) -> u64 {
    let mut chars = 0u64;
    let mut images = 0u64;
    if let Some(system) = body.get("system") {
        walk(system, &mut chars, &mut images);
    }
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        for message in messages {
            walk(&message["content"], &mut chars, &mut images);
        }
    }
    if let Some(tools) = body.get("tools") {
        chars += tools.to_string().chars().count() as u64;
    }
    chars.div_ceil(4) + images * IMAGE_TOKENS
}

fn walk(content: &Value, chars: &mut u64, images: &mut u64) {
    match content {
        Value::String(text) => *chars += text.chars().count() as u64,
        Value::Array(blocks) => blocks.iter().for_each(|b| walk(b, chars, images)),
        Value::Object(block) => match block.get("type").and_then(Value::as_str) {
            Some("image") => *images += 1,
            Some("text") => walk(&block["text"], chars, images),
            Some("tool_use") => *chars += block["input"].to_string().chars().count() as u64,
            Some("tool_result") => walk(&block["content"], chars, images),
            Some("thinking") => walk(&block["thinking"], chars, images),
            _ => {}
        },
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn estimate_counts_text_tools_and_images() {
        let overhead = json!([{"name": "T", "description": ""}]).to_string().len();
        let tools = json!([{"name": "T", "description": "d".repeat(400 - overhead)}]);
        assert_eq!(tools.to_string().chars().count(), 400);
        let body = json!({
            "system": "s".repeat(400),
            "messages": [{"role": "user", "content": "u".repeat(400)}],
            "tools": tools,
        });
        assert_eq!(estimate_input_tokens(&body), 300);
        let with_image = json!({
            "messages": [{"role": "user", "content": [
                {"type": "image", "source": {"type": "url", "url": "http://x"}}
            ]}],
        });
        assert_eq!(estimate_input_tokens(&with_image), 1600);
    }
}
