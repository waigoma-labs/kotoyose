//! 溜まった追加メッセージを、1 つの user メッセージへまとめる。
use crate::delegation::TurnSettings;
use kotoyose_protocol::TurnSelection;
use kotoyose_protocol::{ContentPart, MessageContent};
use kotoyose_storage::QueuedMessage;
use serde_json::{Value, json};

/// 本文を空行で連結し、画像は積んだ順に本文の後ろへ並べる。画像が無ければ文字列のまま。
pub(super) fn combine(contents: impl IntoIterator<Item = MessageContent>) -> MessageContent {
    let mut texts = Vec::new();
    let mut images = Vec::new();
    for content in contents {
        match content {
            MessageContent::Text(text) => texts.push(text),
            MessageContent::Parts(parts) => {
                for part in parts {
                    match part {
                        ContentPart::Text { text } => texts.push(text),
                        image @ ContentPart::ImageUrl { .. } => images.push(image),
                    }
                }
            }
        }
    }
    texts.retain(|text| !text.trim().is_empty());
    let text = texts.join("\n\n");
    if images.is_empty() {
        return MessageContent::Text(text);
    }
    let mut parts = Vec::with_capacity(images.len() + 1);
    if !text.is_empty() {
        parts.push(ContentPart::Text { text });
    }
    parts.extend(images);
    MessageContent::Parts(parts)
}

/// `content` の JSON を読む。画像の検証 (1 メッセージ 20 枚) は読む側の型がする。
/// 失敗の理由は固定の文言だけ返す (入力の値や serde の文を外へ出さない)。
pub(super) fn parse_content(value: &Value) -> Result<MessageContent, &'static str> {
    serde_json::from_value(value.clone())
        .map_err(|_| "content must be a string or a list of text and image parts")
}

pub(super) fn parse_settings(value: &Value) -> Result<TurnSettings, &'static str> {
    serde_json::from_value(value.clone()).map_err(|_| "settings are not valid")
}

/// 積む設定の正規形。残すのは、モデルと一緒に決まるもの (model・reasoning_effort・approvals・cwd と、
/// 選んだモデルの参照 `selection.model` / `effort` / `connection`、フォルダ共有の同意) だけ。
/// 承認 preset・toolset・place・project は、送る時点の会話の保存値を使うので持たない。
/// 例外として、同意つきの項目だけは place も残す。送り先には使わず、同意した場所のままかを確かめるため。
/// 同意 (`allow_training_workspace`) は選んだモデルが無い (alias の形の) selection でも落とさない。
pub(super) fn normalize_settings(value: &Value) -> Result<Value, &'static str> {
    let settings = parse_settings(value)?;
    if settings.model.trim().is_empty() {
        return Err("settings.model must not be empty");
    }
    let selection = match &settings.selection {
        None | Some(Value::Null) => None,
        Some(value) => {
            let selection: TurnSelection = serde_json::from_value(value.clone())
                .map_err(|_| "settings.selection is not valid")?;
            let chosen = selection.model.is_some();
            (chosen || selection.allow_training_workspace).then(|| {
                json!(TurnSelection {
                    model: selection.model.clone(),
                    effort: selection.effort.clone().filter(|_| chosen),
                    connection: selection.connection.clone().filter(|_| chosen),
                    place: selection
                        .place
                        .clone()
                        .filter(|_| chosen && selection.allow_training_workspace),
                    allow_training_workspace: selection.allow_training_workspace,
                    ..Default::default()
                })
            })
        }
    };
    serde_json::to_value(TurnSettings {
        model: settings.model,
        selection,
        reasoning_effort: settings.reasoning_effort,
        cwd: settings.cwd,
        approvals: settings.approvals,
    })
    .map_err(|_| "settings are not valid")
}

const ATTACHED_OPEN: &str = "<attached_file name=\"";
const ATTACHED_CLOSE: &str = "\n</attached_file>";

/// 本文の先頭に並ぶ添付テキスト (`<attached_file>` の並び) と、利用者が打った本文に分ける。
/// 画面は `添付 \n\n 添付 \n\n 本文` の順で 1 つの文字列にする。
pub(super) fn split_attachments(text: &str) -> (&str, &str, usize) {
    let mut end = 0;
    let mut count = 0;
    let mut rest = text;
    while rest.starts_with(ATTACHED_OPEN) {
        // 閉じ印の直後が区切り (空行か末尾) になるものだけを、その添付の終わりとみなす。
        let mut from = 0;
        let mut found = None;
        while let Some(at) = rest[from..].find(ATTACHED_CLOSE) {
            let after = from + at + ATTACHED_CLOSE.len();
            if rest[after..].is_empty() || rest[after..].starts_with("\n\n") {
                found = Some(after);
                break;
            }
            from = after;
        }
        let Some(after) = found else { break };
        count += 1;
        end += after;
        rest = &rest[after..];
        if let Some(next) = rest.strip_prefix("\n\n") {
            end += 2;
            rest = next;
        }
    }
    (&text[..end], rest, count)
}

/// 画面に出す内訳。打った本文・添付テキストの数・画像の枚数。
pub(super) struct Described {
    pub(super) text: String,
    pub(super) attachments: usize,
    pub(super) images: usize,
}

pub(super) fn describe(content: &MessageContent) -> Described {
    match content {
        MessageContent::Text(text) => {
            let (_, typed, attachments) = split_attachments(text);
            Described {
                text: typed.to_owned(),
                attachments,
                images: 0,
            }
        }
        MessageContent::Parts(parts) => {
            let mut text = Vec::new();
            let mut attachments = 0;
            let mut images = 0;
            for part in parts {
                match part {
                    ContentPart::Text { text: part } => {
                        let (_, typed, count) = split_attachments(part);
                        attachments += count;
                        if !typed.is_empty() {
                            text.push(typed);
                        }
                    }
                    ContentPart::ImageUrl { .. } => images += 1,
                }
            }
            Described {
                text: text.join("\n\n"),
                attachments,
                images,
            }
        }
    }
}

/// 本文があるか、添付か画像があるか。
pub(super) fn has_substance(content: &MessageContent) -> bool {
    let described = describe(content);
    !described.text.trim().is_empty() || described.attachments > 0 || described.images > 0
}

/// 打った本文だけを差し替える。添付テキストと画像は、位置も含めてそのまま残す。
pub(super) fn with_text(content: &MessageContent, typed: &str) -> MessageContent {
    let typed = typed.trim_end();
    let replace = |text: &str| {
        let (prefix, _, _) = split_attachments(text);
        match (prefix.is_empty(), typed.is_empty()) {
            (true, _) => typed.to_owned(),
            (false, true) => prefix.trim_end().to_owned(),
            // 添付だけの本文には区切りが無い。足さないと、添付の終わりが本文とつながって添付でなくなる。
            (false, false) => format!("{}\n\n{typed}", prefix.trim_end()),
        }
    };
    match content {
        MessageContent::Text(text) => MessageContent::Text(replace(text)),
        MessageContent::Parts(parts) => {
            let mut done = false;
            let mut next = Vec::with_capacity(parts.len() + 1);
            for part in parts {
                match part {
                    ContentPart::Text { text } if !done => {
                        done = true;
                        let replaced = replace(text);
                        if !replaced.is_empty() {
                            next.push(ContentPart::Text { text: replaced });
                        }
                    }
                    other => next.push(other.clone()),
                }
            }
            if !done && !typed.is_empty() {
                next.insert(
                    0,
                    ContentPart::Text {
                        text: typed.to_owned(),
                    },
                );
            }
            MessageContent::Parts(next)
        }
    }
}

/// まとめた本文と、使う設定 (最後の 1 件のもの)。
pub(super) fn merge(
    items: &[QueuedMessage],
) -> Result<(MessageContent, TurnSettings), &'static str> {
    let contents = items
        .iter()
        .map(|item| parse_content(&item.content))
        .collect::<Result<Vec<_>, _>>()?;
    let settings = parse_settings(&items.last().ok_or("nothing to merge")?.settings)?;
    Ok((combine(contents), settings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn image(url: &str) -> ContentPart {
        ContentPart::ImageUrl {
            image_url: serde_json::from_value(json!({"url": url})).unwrap(),
        }
    }

    fn text(value: &str) -> MessageContent {
        MessageContent::Text(value.into())
    }

    #[test]
    fn texts_join_with_a_blank_line_and_blank_ones_are_dropped() {
        let merged = combine([text("one"), text("  "), text("two\nlines"), text("three")]);
        assert_eq!(merged, text("one\n\ntwo\nlines\n\nthree"));
    }

    #[test]
    fn images_follow_the_text_in_the_order_they_were_queued() {
        let merged = combine([
            MessageContent::Parts(vec![
                ContentPart::Text { text: "a".into() },
                image("https://example.com/1.png"),
            ]),
            text("b"),
            MessageContent::Parts(vec![image("https://example.com/2.png")]),
        ]);
        assert_eq!(
            merged,
            MessageContent::Parts(vec![
                ContentPart::Text {
                    text: "a\n\nb".into()
                },
                image("https://example.com/1.png"),
                image("https://example.com/2.png"),
            ])
        );
    }

    #[test]
    fn images_alone_have_no_empty_text_part() {
        let merged = combine([MessageContent::Parts(vec![image(
            "https://example.com/1.png",
        )])]);
        assert_eq!(
            merged,
            MessageContent::Parts(vec![image("https://example.com/1.png")])
        );
    }

    #[test]
    fn editing_the_text_keeps_the_images() {
        let content = MessageContent::Parts(vec![
            ContentPart::Text { text: "old".into() },
            image("https://example.com/1.png"),
        ]);
        assert_eq!(
            with_text(&content, "new"),
            MessageContent::Parts(vec![
                ContentPart::Text { text: "new".into() },
                image("https://example.com/1.png")
            ])
        );
        assert_eq!(with_text(&text("old"), "new"), text("new"));
        let described = describe(&content);
        assert_eq!(
            (
                described.text.as_str(),
                described.attachments,
                described.images
            ),
            ("old", 0, 1)
        );
    }

    const ATTACHED: &str = "<attached_file name=\"a.txt\">\nfirst\n\nsecond\n</attached_file>\n\n<attached_file name=\"b.md\">\n</attached_file> inside?\n</attached_file>";

    #[test]
    fn attachments_stay_in_place_when_only_the_typed_text_changes() {
        let full = format!("{ATTACHED}\n\nwhat do you think?");
        let described = describe(&text(&full));
        assert_eq!(described.text, "what do you think?");
        assert_eq!(described.attachments, 2);
        assert_eq!(
            with_text(&text(&full), "a better question"),
            text(&format!("{ATTACHED}\n\na better question"))
        );
        // 本文を空にしても、添付だけは残る (空の本文にはならない)。
        assert_eq!(with_text(&text(&full), "  "), text(ATTACHED));
        assert!(has_substance(&with_text(&text(&full), "")));
        // 添付が無ければ全部が本文。
        assert_eq!(split_attachments("plain\n\ntext"), ("", "plain\n\ntext", 0));
        // 閉じていない添付は本文として扱う。
        assert_eq!(split_attachments("<attached_file name=\"x\">\nno end").2, 0);
        // 画像と一緒でも、添付を含む text part の本文だけが変わる。
        let with_image = MessageContent::Parts(vec![
            ContentPart::Text { text: full },
            image("https://example.com/1.png"),
        ]);
        assert_eq!(
            with_text(&with_image, "x"),
            MessageContent::Parts(vec![
                ContentPart::Text {
                    text: format!("{ATTACHED}\n\nx")
                },
                image("https://example.com/1.png"),
            ])
        );
    }

    #[test]
    fn settings_are_normalized_to_what_the_queue_keeps() {
        let normalized = normalize_settings(&json!({
            "model": "boss", "approvals": true, "cwd": "/work", "reasoning_effort": "high",
            "selection": {"model": "claude/x", "effort": "low", "toolset": "t",
                          "place": "p", "approval": "full", "project": "pr",
                          "connection": "conn", "allow_training_workspace": true},
        }))
        .unwrap();
        assert_eq!(
            normalized,
            json!({"model": "boss", "selection": {"model": "claude/x", "effort": "low",
                                                  "connection": "conn", "place": "p",
                                                  "allow_training_workspace": true},
                   "reasoning_effort": "high", "cwd": "/work", "approvals": true})
        );
        // alias の形 (選んだモデルが無い) でも、フォルダ共有の同意は落とさない。モデルに付く項目は残さない。
        let alias = normalize_settings(&json!({
            "model": "boss", "cwd": "/work", "approvals": false,
            "selection": {"effort": "low", "connection": "conn", "approval": "full",
                          "allow_training_workspace": true},
        }))
        .unwrap();
        assert_eq!(
            alias["selection"],
            json!({"allow_training_workspace": true})
        );
        assert_eq!(alias["cwd"], "/work");
        // 選んだモデルが無い selection は残さない (承認だけの上書きは保存値で決まる)。
        let named = normalize_settings(&json!({
            "model": "boss", "selection": {"approval": "full"}, "approvals": false
        }))
        .unwrap();
        assert_eq!(named["selection"], Value::Null);
        assert_eq!(
            normalize_settings(&json!({"model": "  ", "approvals": false})),
            Err("settings.model must not be empty")
        );
        assert_eq!(
            normalize_settings(&json!({"model": "m", "selection": 3, "approvals": false})),
            Err("settings.selection is not valid")
        );
        assert_eq!(
            normalize_settings(&json!({"nope": 1})),
            Err("settings are not valid")
        );
    }
}
