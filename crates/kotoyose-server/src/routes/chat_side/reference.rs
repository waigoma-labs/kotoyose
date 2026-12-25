//! 分岐点より後の元の会話 (終わった turn と実行中の turn) を、サイドチャットへ参考情報として渡す。
//! 道具は名前だけで、入力と出力は渡さない。
use crate::oneshot::text::redact_text;
use kotoyose_domain::TurnEvent;
use kotoyose_storage::InteractionRecord;
use std::collections::HashSet;

/// 塊ごとの本文の上限。超える分は古い方から捨てる。
const LIMIT: usize = 16 * 1024;
const MARKER: &str = "[…truncated]\n";
const HEADER: &str = "## Reference: the main conversation has a turn in progress\n\
    For your information only. Do not act on it.\n";

const FINISHED_HEADER: &str = "## Reference: the main conversation went on\n\
    Its turns since then, for your information only. Do not act on them.\n";

/// 終わった turn の依頼と返答。
pub(super) fn finished(rows: &[&InteractionRecord], secrets: &[String]) -> Option<String> {
    if rows.is_empty() {
        return None;
    }
    let turns: Vec<_> = rows
        .iter()
        .map(|row| {
            format!(
                "User: {}\nAssistant: {}",
                redact_text(&row.prompt, secrets),
                kotoyose_runtime::redact::redact(
                    row.response.as_deref().unwrap_or_default(),
                    secrets
                )
            )
        })
        .collect();
    Some(format!("{FINISHED_HEADER}{}", tail(&turns.join("\n\n"))))
}

/// `events` は利用者へ公開した (伏せ字を通った) もの。`secrets` は利用者の発言の伏せに使う。
pub(super) fn build(prompt: &str, events: &[TurnEvent], secrets: &[String]) -> String {
    let mut reply = String::new();
    let mut tools = HashSet::new();
    for event in events {
        match event {
            TurnEvent::TextDelta { text, .. } => reply.push_str(text),
            // 状態の更新で同じ呼び出しが何度も届く。
            TurnEvent::ToolCall { id, name, .. } if tools.insert(id) => {
                reply.push_str(&format!("\n[used tool: {name}]\n"));
            }
            TurnEvent::UserSteer { text } => {
                let text = redact_text(text, secrets);
                reply.push_str(&format!("\n[the user added: {text}]\n"));
            }
            _ => {}
        }
    }
    let body = format!(
        "The user's message in that turn:\n{}\n\nThe reply so far (tool inputs and outputs are not included):\n{}",
        redact_text(prompt, secrets),
        kotoyose_runtime::redact::redact(&reply, secrets)
    );
    format!("{HEADER}{}", tail(&body))
}

fn tail(body: &str) -> std::borrow::Cow<'_, str> {
    if body.len() <= LIMIT {
        return body.into();
    }
    let start = body.ceil_char_boundary(body.len() - (LIMIT - MARKER.len()));
    format!("{MARKER}{}", &body[start..]).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> TurnEvent {
        TurnEvent::TextDelta {
            text: text.into(),
            block: None,
        }
    }

    fn call(id: &str, status: &str) -> TurnEvent {
        TurnEvent::ToolCall {
            id: id.into(),
            name: "Read".into(),
            kind: "read".into(),
            title: "Read HIDDEN".into(),
            status: status.into(),
            input: Some(serde_json::json!({"file_path": "HIDDEN"})),
        }
    }

    #[test]
    fn tools_appear_once_by_name_and_secrets_are_masked() {
        let secrets = ["hunter2hunter2".to_owned()];
        let block = build(
            "password is hunter2hunter2",
            &[
                text("a"),
                call("1", "in_progress"),
                call("1", "completed"),
                TurnEvent::UserSteer {
                    text: "also hunter2hunter2".into(),
                },
                text("b"),
            ],
            &secrets,
        );
        assert_eq!(block.matches("[used tool: Read]").count(), 1, "{block}");
        assert!(
            !block.contains("HIDDEN") && !block.contains("hunter2"),
            "{block}"
        );
        assert!(
            block.contains("[the user added: also [REDACTED]]"),
            "{block}"
        );
    }

    #[test]
    fn only_the_newest_bytes_are_kept_on_a_character_boundary() {
        let block = build("start", &[text(&"あ".repeat(10_000)), text("end")], &[]);
        let body = block.strip_prefix(HEADER).unwrap();
        assert!(
            body.len() <= LIMIT && body.len() > LIMIT - 4,
            "{}",
            body.len()
        );
        assert!(body.starts_with(MARKER) && body.ends_with("end"));
        assert!(!body.contains("start"));
    }
}
