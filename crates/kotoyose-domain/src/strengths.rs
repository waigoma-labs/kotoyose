//! モデルの得意分野 (カテゴリごとの 1-5 の評点) とその検証。
use crate::config::valid_slug;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// モデルの得意分野。`scores` はカテゴリ名 (`valid_slug`) から 1-5 の整数への対応。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelStrengths {
    pub scores: BTreeMap<String, u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub samples: Option<u32>,
}

impl ModelStrengths {
    /// 設定の不変条件を検査する。エラーは `models."<key>": ` より後ろの文を返す。
    pub fn check(&self) -> Result<(), String> {
        if self.scores.is_empty() {
            return Err("strengths.scores must not be empty".into());
        }
        for (category, score) in &self.scores {
            if !valid_slug(category) {
                return Err(format!(
                    "strengths.scores: {category:?} is not a valid name"
                ));
            }
            if !(1..=5).contains(score) {
                return Err(format!("strengths.scores.{category} must be 1-5"));
            }
        }
        if self
            .measured_at
            .as_deref()
            .is_some_and(|at| !is_rfc3339(at))
        {
            return Err("strengths.measured_at must be an RFC 3339 timestamp".into());
        }
        if self
            .measured_by
            .as_deref()
            .is_some_and(|by| by.trim().is_empty())
        {
            return Err("strengths.measured_by must not be empty".into());
        }
        Ok(())
    }
}

/// RFC 3339 の形 (`YYYY-MM-DDTHH:MM:SS`、小数秒は任意、`Z` か `±HH:MM`) だけを調べる。
/// 日付や時刻の範囲は見ない。依存を増やさないための簡易な検査。
fn is_rfc3339(text: &str) -> bool {
    let b = text.as_bytes();
    let digits = |s: &[u8]| !s.is_empty() && s.iter().all(u8::is_ascii_digit);
    if b.len() < 19
        || !digits(&b[0..4])
        || b[4] != b'-'
        || !digits(&b[5..7])
        || b[7] != b'-'
        || !digits(&b[8..10])
        || !matches!(b[10], b'T' | b't')
        || !digits(&b[11..13])
        || b[13] != b':'
        || !digits(&b[14..16])
        || b[16] != b':'
        || !digits(&b[17..19])
    {
        return false;
    }
    let mut rest = &b[19..];
    if rest.first() == Some(&b'.') {
        let fraction = rest[1..].iter().take_while(|c| c.is_ascii_digit()).count();
        if fraction == 0 {
            return false;
        }
        rest = &rest[1 + fraction..];
    }
    match rest {
        [b'Z' | b'z'] => true,
        [b'+' | b'-', offset @ ..] => {
            offset.len() == 5 && digits(&offset[0..2]) && offset[2] == b':' && digits(&offset[3..5])
        }
        _ => false,
    }
}
