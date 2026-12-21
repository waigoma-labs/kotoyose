//! PostgreSQL に書く前に NUL (U+0000) を取り除く、保存層で唯一の入口。
//!
//! PostgreSQL の `text` も `jsonb` も NUL を持てない (`jsonb` は `\u0000` のエスケープも拒否する)。
//! 道具の出力にバイナリが混ざると、そのまま書いて turn ごと保存に失敗する。そのため、外から来た
//! 文字列を書く経路は、PostgreSQL・メモリのどちらの場合も、書く前にここを通す。
//!
//! NUL は消さず `U+2400` (␀, SYMBOL FOR NULL) に置き換える。置き換えなら文字数が変わらない
//! (`prompt_chars` などの数え直しが要らない) うえ、後から NUL があったと分かる。`U+FFFD` は文字化けの
//! 結果として元から現れやすく、NUL と見分けがつかないので使わない。
//!
//! NUL が無い入力は複製しない (`Cow::Borrowed`、または何もしない)。
//!
//! ただし識別子 (会話キー・名前など、後で `WHERE` に渡して引くもの) は置き換えず、`reject_nul` で
//! 拒否する。置き換えると、元の値で引けない (書けるのに読めない) 行ができる。置き換えるのは本文・
//! JSON・タイトルなど、中身だけ。

use crate::error::{Result, StorageError};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use std::borrow::Cow;

/// NUL の置き換え。
pub const NUL_REPLACEMENT: char = '\u{2400}';

/// 識別子に NUL があれば `Invalid` で拒否する。
pub fn reject_nul(identifier: &str) -> Result<()> {
    if identifier.contains('\0') {
        Err(StorageError::Invalid("identifier must not contain NUL"))
    } else {
        Ok(())
    }
}

/// `Option<&str>` 版。
pub fn reject_nul_opt(identifier: Option<&str>) -> Result<()> {
    identifier.map_or(Ok(()), reject_nul)
}

/// NUL を `NUL_REPLACEMENT` に置き換える。NUL が無ければ借用のまま返す。
pub fn scrub_nul(text: &str) -> Cow<'_, str> {
    if text.contains('\0') {
        Cow::Owned(text.replace('\0', NUL_REPLACEMENT.encode_utf8(&mut [0; 4])))
    } else {
        Cow::Borrowed(text)
    }
}

/// 所有している文字列をその場で直す。NUL が無ければ何もしない。
pub fn scrub_nul_string(text: &mut String) {
    if text.contains('\0') {
        *text = text.replace('\0', NUL_REPLACEMENT.encode_utf8(&mut [0; 4]));
    }
}

/// `Option<String>` 版。
pub fn scrub_nul_opt(text: &mut Option<String>) {
    if let Some(text) = text {
        scrub_nul_string(text);
    }
}

/// `Option<&str>` 版。
pub fn scrub_nul_opt_str(text: Option<&str>) -> Option<Cow<'_, str>> {
    text.map(scrub_nul)
}

fn json_has_nul(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains('\0'),
        Value::Array(items) => items.iter().any(json_has_nul),
        Value::Object(map) => map
            .iter()
            .any(|(key, value)| key.contains('\0') || json_has_nul(value)),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

/// キーに NUL があるオブジェクトを作り直す。
///
/// NUL の無いキーは名前を変えない。NUL があったキーは置き換えた名前にし、それが既存のキー (置き換え前から
/// あったもの、または先に決まった別の NUL 側のキー) とぶつかるときは、`␀2`、`␀3` ... を付けて両方を残す。
/// NUL 側は元のキーの順に決めるので、入力の並びによらず同じ結果になる。
fn rebuild_object(map: &mut Map<String, Value>) {
    let (mut dirty, clean): (Vec<_>, Vec<_>) = std::mem::take(map)
        .into_iter()
        .partition(|(key, _)| key.contains('\0'));
    for (key, mut value) in clean {
        json_scrub_in_place(&mut value);
        map.insert(key, value);
    }
    dirty.sort_by(|a, b| a.0.cmp(&b.0));
    for (key, mut value) in dirty {
        json_scrub_in_place(&mut value);
        let base = scrub_nul(&key).into_owned();
        let mut name = base.clone();
        let mut suffix = 2_u32;
        while map.contains_key(&name) {
            name = format!("{base}{NUL_REPLACEMENT}{suffix}");
            suffix += 1;
        }
        map.insert(name, value);
    }
}

fn json_scrub_in_place(value: &mut Value) {
    match value {
        Value::String(text) => scrub_nul_string(text),
        Value::Array(items) => items.iter_mut().for_each(json_scrub_in_place),
        Value::Object(map) => {
            if map.keys().any(|key| key.contains('\0')) {
                rebuild_object(map);
            } else {
                map.values_mut().for_each(json_scrub_in_place);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// JSON の文字列の値とキーの NUL を、再帰的に置き換える。NUL が無ければ借用のまま返す。
pub fn scrub_nul_json(value: &Value) -> Cow<'_, Value> {
    if json_has_nul(value) {
        let mut copy = value.clone();
        json_scrub_in_place(&mut copy);
        Cow::Owned(copy)
    } else {
        Cow::Borrowed(value)
    }
}

/// 所有している JSON をその場で直す。NUL が無ければ何もしない。
pub fn scrub_nul_json_mut(value: &mut Value) {
    if json_has_nul(value) {
        json_scrub_in_place(value);
    }
}

/// `Option<Value>` 版。
pub fn scrub_nul_json_opt(value: &mut Option<Value>) {
    if let Some(value) = value {
        scrub_nul_json_mut(value);
    }
}

/// `jsonb` の列に型のまま書く値 (`Json<T>`) 用。NUL を含まなければ元の値をそのまま書く。
pub enum Scrubbed<'a, T> {
    Clean(&'a T),
    Replaced(Value),
}

impl<T: Serialize> Serialize for Scrubbed<'_, T> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Clean(value) => value.serialize(serializer),
            Self::Replaced(value) => value.serialize(serializer),
        }
    }
}

/// 直列化した結果に `\u0000` が無ければそのまま使い、あるときだけ JSON として読み直して置き換える。
pub fn scrub_nul_serialized<T: Serialize>(value: &T) -> serde_json::Result<Scrubbed<'_, T>> {
    let text = serde_json::to_string(value)?;
    if !text.contains("\\u0000") {
        return Ok(Scrubbed::Clean(value));
    }
    let mut replaced: Value = serde_json::from_str(&text)?;
    scrub_nul_json_mut(&mut replaced);
    Ok(Scrubbed::Replaced(replaced))
}

/// 型つきの値そのものを直す (メモリの保存用)。NUL が無ければ借用のまま返す。
pub fn scrub_nul_typed<T: Serialize + DeserializeOwned + Clone>(
    value: &T,
) -> serde_json::Result<Cow<'_, T>> {
    match scrub_nul_serialized(value)? {
        Scrubbed::Clean(value) => Ok(Cow::Borrowed(value)),
        Scrubbed::Replaced(replaced) => Ok(Cow::Owned(serde_json::from_value(replaced)?)),
    }
}

/// 所有している型つきの値を直す。NUL が無ければそのまま返す (メモリの保存用)。
pub fn scrub_nul_owned<T: Serialize + DeserializeOwned + Clone>(value: T) -> serde_json::Result<T> {
    let replaced = match scrub_nul_typed(&value)? {
        Cow::Owned(replaced) => Some(replaced),
        Cow::Borrowed(_) => None,
    };
    Ok(replaced.unwrap_or(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_without_nul_is_borrowed() {
        assert!(matches!(scrub_nul("plain 日本語"), Cow::Borrowed(_)));
    }

    #[test]
    fn nul_becomes_the_symbol_and_keeps_the_char_count() {
        let text = "a\0b\0";
        let scrubbed = scrub_nul(text);
        assert_eq!(scrubbed, "a\u{2400}b\u{2400}");
        assert_eq!(scrubbed.chars().count(), text.chars().count());
    }

    #[test]
    fn json_is_scrubbed_in_keys_and_values_recursively() {
        let value = json!({
            "k\u{0}ey": ["x\u{0}", {"deep\u{0}": "v\u{0}"}, 1, null, true],
            "ok": "fine",
        });
        let scrubbed = scrub_nul_json(&value);
        assert_eq!(
            *scrubbed,
            json!({
                "k\u{2400}ey": ["x\u{2400}", {"deep\u{2400}": "v\u{2400}"}, 1, null, true],
                "ok": "fine",
            })
        );
        assert!(!serde_json::to_string(&*scrubbed).unwrap().contains("u0000"));
    }

    #[test]
    fn keys_that_collide_after_scrubbing_are_both_kept_in_a_fixed_order() {
        // 置き換え前からある `a␀` は名前を変えず、NUL があった側に接尾辞が付く。
        let value = json!({"a\u{0}": 1, "a\u{2400}": 2});
        assert_eq!(
            *scrub_nul_json(&value),
            json!({"a\u{2400}": 2, "a\u{2400}\u{2400}2": 1})
        );
        // NUL 側どうしがぶつかるときは、元のキーの順 (`\0␀` が先) で決まる。
        let value = json!({"\u{2400}\u{0}": "second", "\u{0}\u{2400}": "first"});
        assert_eq!(
            *scrub_nul_json(&value),
            json!({"\u{2400}\u{2400}": "first", "\u{2400}\u{2400}\u{2400}2": "second"})
        );
        // 3 つ以上でも、既に使った接尾辞を飛ばして両方を残す。
        let value = json!({"x\u{0}": 1, "x\u{2400}": 2, "x\u{2400}\u{2400}2": 3});
        let scrubbed = scrub_nul_json(&value);
        assert_eq!(scrubbed.as_object().unwrap().len(), 3);
        assert_eq!(scrubbed["x\u{2400}\u{2400}3"], 1);
    }

    #[test]
    fn identifiers_with_nul_are_rejected() {
        assert!(reject_nul("clean-key").is_ok());
        assert!(matches!(
            reject_nul("bad\0key"),
            Err(StorageError::Invalid(_))
        ));
        assert!(reject_nul_opt(None).is_ok());
        assert!(reject_nul_opt(Some("a\0")).is_err());
    }

    #[test]
    fn serialized_values_are_only_rebuilt_when_they_contain_nul() {
        let clean = json!({"a": ["b"]});
        assert!(matches!(
            scrub_nul_serialized(&clean).unwrap(),
            Scrubbed::Clean(_)
        ));
        let dirty = json!({"a\u{0}": ["b\u{0}"]});
        let Scrubbed::Replaced(value) = scrub_nul_serialized(&dirty).unwrap() else {
            panic!("a value with NUL is rebuilt");
        };
        assert_eq!(value, json!({"a\u{2400}": ["b\u{2400}"]}));
        assert!(matches!(
            scrub_nul_typed(&String::from("plain")).unwrap(),
            Cow::Borrowed(_)
        ));
        assert_eq!(
            scrub_nul_typed(&String::from("a\u{0}")).unwrap().as_ref(),
            "a\u{2400}"
        );
    }

    #[test]
    fn clean_json_is_borrowed() {
        let value = json!({"a": ["b", {"c": 1}]});
        assert!(matches!(scrub_nul_json(&value), Cow::Borrowed(_)));
    }

    #[test]
    fn in_place_helpers_leave_clean_values_alone() {
        let mut text = String::from("clean");
        let pointer = text.as_ptr();
        scrub_nul_string(&mut text);
        assert_eq!(text.as_ptr(), pointer);
        let mut dirty = Some(String::from("a\0"));
        scrub_nul_opt(&mut dirty);
        assert_eq!(dirty.as_deref(), Some("a\u{2400}"));
    }
}
