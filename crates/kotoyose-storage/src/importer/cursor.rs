use super::*;
use chrono::{FixedOffset, NaiveDateTime, TimeZone};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::collections::HashSet;

static TIMESTAMP_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^\s*<timestamp>(.*?)</timestamp>\s*").expect("static regex"));
static CLOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"([A-Z][a-z]{2}) (\d{1,2}), (\d{4}), (\d{1,2}:\d{2} [AP]M)(?: \(UTC(?:([+-])(\d{1,2})(?::(\d{2}))?)?\))?")
        .expect("static regex")
});
static CONTEXT_OPEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^<([A-Za-z_][\w-]*)[\s>]").expect("static regex"));

/// `<name>` で始まり、対応する `</name>` も含む。`<Button> doesn't render` のような本文は含めない。
fn is_context_block(text: &str) -> bool {
    CONTEXT_OPEN
        .captures(text)
        .is_some_and(|c| text.contains(&format!("</{}>", &c[1])))
}

/// `<timestamp>Monday, Nov 30, 2026, 3:48 PM (UTC+9)</timestamp>` の時刻。解釈できなければ None。
fn timestamp_tag(raw: &str) -> Option<DateTime<Utc>> {
    let body = TIMESTAMP_TAG.captures(raw)?.get(1)?.as_str();
    let c = CLOCK.captures(body)?;
    let local = NaiveDateTime::parse_from_str(
        &format!("{} {} {} {}", &c[1], &c[2], &c[3], &c[4]),
        "%b %d %Y %I:%M %p",
    )
    .ok()?;
    let sign = if c.get(5).is_some_and(|m| m.as_str() == "-") {
        -1
    } else {
        1
    };
    let field = |i| c.get(i).and_then(|m| m.as_str().parse::<i32>().ok());
    let seconds = sign * (field(6).unwrap_or(0) * 3600 + field(7).unwrap_or(0) * 60);
    FixedOffset::east_opt(seconds)?
        .from_local_datetime(&local)
        .single()
        .map(|t| t.with_timezone(&Utc))
}
fn varint(data: &[u8], offset: &mut usize) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let b = *data.get(*offset)?;
        *offset += 1;
        if shift == 63 && b > 1 {
            return None;
        }
        value |= u64::from(b & 127) << shift;
        if b < 128 {
            return Some(value);
        }
    }
    None
}
fn references(data: &[u8]) -> Option<Vec<(u64, String)>> {
    let mut offset = 0;
    let mut refs = vec![];
    while offset < data.len() {
        let key = varint(data, &mut offset)?;
        if key >> 3 == 0 {
            return None;
        }
        let wire = key & 7;
        let size = match wire {
            0 => {
                varint(data, &mut offset)?;
                continue;
            }
            1 => 8,
            2 => usize::try_from(varint(data, &mut offset)?).ok()?,
            5 => 4,
            _ => return None,
        };
        let end = offset.checked_add(size)?;
        let bytes = data.get(offset..end)?;
        if wire == 2 && size == 32 {
            refs.push((key >> 3, hex::encode(bytes)));
        }
        offset = end;
    }
    Some(refs)
}
/// SQLite を読み取り専用で開き、root の参照順でメッセージを走査する。循環参照は一度だけ処理する。
pub fn parse_cursor(path: &Path) -> Result<Vec<ImportedTurn>> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let raw: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key='0'", [], |r| r.get(0))
        .optional()?;
    let Some(raw) = raw else { return Ok(vec![]) };
    let meta: Value =
        serde_json::from_slice(&hex::decode(&raw).unwrap_or_else(|_| raw.as_bytes().to_vec()))?;
    let id = meta["agentId"]
        .as_str()
        .or_else(|| path.parent()?.file_name()?.to_str())
        .unwrap_or("unknown");
    let title = normalized_title(meta["name"].as_str())
        .filter(|s| !["new agent", "new chat", "untitled"].contains(&s.to_lowercase().as_str()));
    let mut pending = meta["latestRootBlobId"]
        .as_str()
        .map(|s| vec![s.to_owned()])
        .unwrap_or_default();
    let root = pending.first().cloned();
    let created_at = meta["createdAt"]
        .as_i64()
        .and_then(DateTime::from_timestamp_millis);
    let subagent = meta["subagentInfo"].is_object();
    // 助手メッセージに model は無い。meta か system メッセージの構造化項目だけを使う (本文は読まない)。
    let mut model_hint = meta["lastUsedModel"].as_str().map(str::to_owned);
    let mut visited = HashSet::new();
    let mut turns = vec![];
    let mut draft = None;
    while let Some(blob) = pending.pop() {
        if !visited.insert(blob.clone()) {
            continue;
        }
        let data: Option<Vec<u8>> = conn
            .query_row("SELECT data FROM blobs WHERE id=?1", [&blob], |r| r.get(0))
            .optional()?;
        let Some(data) = data else { continue };
        if !data.starts_with(b"{") {
            let mut refs =
                references(&data).ok_or(StorageError::Invalid("Cursor blob encoding"))?;
            if Some(&blob) == root.as_ref() {
                refs.sort_by_key(|(field, _)| *field != 13);
            }
            pending.extend(refs.into_iter().rev().map(|(_, id)| id));
            continue;
        }
        let message: Value = serde_json::from_slice(&data)?;
        let role = message["role"].as_str().unwrap_or("");
        let mut content = text(&message["content"]);
        if role == "system" && model_hint.is_none() {
            model_hint = message["providerOptions"]["cursor"]["systemPromptFingerprint"]["model"]
                .as_str()
                .map(str::to_owned);
        }
        if role == "user" {
            if message["providerOptions"]["cursor"]["isSummary"] == true
                || content.contains("<system_notification>")
            {
                continue;
            }
            let tagged = timestamp_tag(&content);
            let body = TIMESTAMP_TAG.replace(&content, "").into_owned();
            if let Some((_, rest)) = body.split_once("<user_query>") {
                content = rest
                    .split("</user_query>")
                    .next()
                    .unwrap_or("")
                    .trim()
                    .into();
            } else if is_context_block(body.trim_start()) {
                // <user_info> などの注入コンテキストは、利用者の発話ではない。
                continue;
            } else {
                content = body;
            }
            if content.is_empty() {
                continue;
            }
            finish(&mut turns, &mut draft);
            // 時刻が無いメッセージは createdAt + ターン番号 (秒) で、順序を保ち再取り込みでも同じ値にする。
            let stamp = timestamp(&message["timestamp"])
                .or(tagged)
                .or_else(|| created_at.map(|t| t + chrono::Duration::seconds(turns.len() as i64)));
            let mut turn = new_turn("cursor", id, content, stamp);
            turn.is_subagent = subagent;
            draft = Some(turn);
        } else if role == "assistant"
            && let Some(t) = &mut draft
        {
            append_response(t, content, timestamp(&message["timestamp"]));
            if let Some(model) = message["model"].as_str() {
                t.model = model.into();
            }
        }
    }
    finish(&mut turns, &mut draft);
    for t in &mut turns {
        t.session_title = title.clone();
        if t.model == "unknown"
            && let Some(model) = &model_hint
        {
            t.model = model.clone();
        }
    }
    Ok(turns)
}
