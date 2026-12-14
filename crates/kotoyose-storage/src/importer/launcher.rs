//! 取り込んだセッションを「誰が始めたか」で分ける方針。ツール名の表はここだけに置く。
use serde_json::{Value, json};

/// セッションを始めた側の分類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// 人が対話で始めた (表にない launcher と不明も含む。隠さず Mine に残す)。
    Interactive,
    /// 別のツール (exec・SDK・プラグイン・`claude -p`) が始めた。
    Tool,
    /// Kotoyose 自身が始めた。取り込まない。
    Own,
}

/// (source, launcher) → 分類。表にない組は `Interactive`。
const POLICY: &[(&str, &str, Origin)] = &[
    ("codex", "codex_exec", Origin::Tool),
    ("codex", "codex_python_sdk", Origin::Tool),
    ("codex", "codex_typescript_sdk", Origin::Tool),
    ("codex", "Claude Code", Origin::Tool),
    ("codex", "kotoyose", Origin::Own),
    ("claude", "sdk-cli", Origin::Tool),
    ("claude", "sdk-py", Origin::Tool),
    ("claude", "sdk-ts", Origin::Tool),
];

/// launcher と子エージェントかどうかから分類する。Codex の thread_spawn と Cursor の subagent はツールが始めたものとして扱う。
pub fn classify(source: &str, launcher: Option<&str>, is_subagent: bool) -> Origin {
    let listed = launcher.and_then(|name| {
        POLICY
            .iter()
            .find(|(s, l, _)| *s == source && *l == name)
            .map(|(_, _, origin)| *origin)
    });
    match listed {
        Some(origin) => origin,
        None if is_subagent && matches!(source, "codex" | "cursor") => Origin::Tool,
        None => Origin::Interactive,
    }
}

/// 取り込んだ行のメタデータへ足す項目。launcher が不明で子エージェントでもない場合は None
/// (項目を付けず、Mine のまま。後で launcher が分かる取り込みが書き足せる)。
/// ツール起動と Kotoyose 自身の起動は `import_by_tool: true` になる。
pub fn metadata_fields(launcher: Option<&str>, origin: Origin, is_subagent: bool) -> Option<Value> {
    if launcher.is_none() && !is_subagent {
        return None;
    }
    let mut fields = serde_json::Map::new();
    if let Some(name) = launcher {
        fields.insert("import_launcher".into(), json!(name));
    }
    fields.insert(
        "import_by_tool".into(),
        json!(origin != Origin::Interactive),
    );
    Some(Value::Object(fields))
}

/// `metadata_fields` の結果を行のメタデータへ足す (None なら何もしない)。
pub fn merge_fields(metadata: &mut Value, fields: Option<&Value>) {
    if let (Some(target), Some(add)) = (metadata.as_object_mut(), fields.and_then(Value::as_object))
    {
        target.extend(add.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_are_filed_apart_and_everything_else_stays_interactive() {
        assert_eq!(classify("codex", Some("codex_exec"), false), Origin::Tool);
        assert_eq!(classify("codex", Some("Claude Code"), false), Origin::Tool);
        assert_eq!(classify("claude", Some("sdk-cli"), false), Origin::Tool);
        assert_eq!(classify("codex", Some("kotoyose"), false), Origin::Own);
        for launcher in [
            Some("codex-tui"),
            Some("Codex Desktop"),
            Some("brand-new"),
            None,
        ] {
            assert_eq!(
                classify("codex", launcher, false),
                Origin::Interactive,
                "{launcher:?}"
            );
        }
        assert_eq!(classify("claude", Some("cli"), false), Origin::Interactive);
        // 表は source ごと: Claude の sdk-cli を codex に当てはめない。
        assert_eq!(
            classify("codex", Some("sdk-cli"), false),
            Origin::Interactive
        );
        assert_eq!(classify("cursor", None, false), Origin::Interactive);
    }

    #[test]
    fn a_codex_subagent_counts_as_started_by_a_tool() {
        assert_eq!(classify("codex", None, true), Origin::Tool);
        assert_eq!(classify("codex", Some("codex-tui"), true), Origin::Tool);
        assert_eq!(classify("codex", Some("kotoyose"), true), Origin::Own);
        assert_eq!(classify("claude", None, true), Origin::Interactive);
        // Cursor は launcher を持たないので、subagent だけがツール起動として分かれる。
        assert_eq!(classify("cursor", None, true), Origin::Tool);
        assert_eq!(classify("cursor", None, false), Origin::Interactive);
    }

    #[test]
    fn unknown_launchers_are_not_stamped() {
        assert_eq!(metadata_fields(None, Origin::Interactive, false), None);
        assert_eq!(
            metadata_fields(None, Origin::Tool, true),
            Some(json!({"import_by_tool": true}))
        );
        assert_eq!(
            metadata_fields(Some("codex-tui"), Origin::Interactive, false),
            Some(json!({"import_launcher":"codex-tui","import_by_tool": false}))
        );
        assert_eq!(
            metadata_fields(Some("kotoyose"), Origin::Own, false),
            Some(json!({"import_launcher":"kotoyose","import_by_tool": true}))
        );
        let mut metadata = json!({"a": 1});
        merge_fields(&mut metadata, Some(&json!({"b": 2})));
        merge_fields(&mut metadata, None);
        assert_eq!(metadata, json!({"a": 1, "b": 2}));
    }
}
