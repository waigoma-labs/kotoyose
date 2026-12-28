//! Sources の AI 検査の設定 (`settings.source_inspection`)。形だけを検証する。
//! モデルを呼ぶのは、利用者が検査を頼んだときだけ。
//!
//! 作りは `title_generation` と同じ。候補が空ならモデルは呼ばず、規則だけで調べる。

use crate::{ConfigV2, DomainError, TitleCandidate, title_generation::candidates_problem};
use serde::{Deserialize, Serialize};

/// `settings` 内のキー。
pub const INSPECTION_KEY: &str = "source_inspection";
/// 1 時間あたりの呼び出し数の範囲と既定値。大きな取り込み元は 1 回の検査で複数回呼ぶ。
pub const INSPECTION_MAX_PER_HOUR_RANGE: std::ops::RangeInclusive<u32> = 1..=600;
pub const INSPECTION_DEFAULT_PER_HOUR: u32 = 60;

/// 利用者が書く指示の上限 (文字)。
pub const INSPECTION_INSTRUCTIONS_MAX_CHARS: usize = 4_000;

/// モデルが理由を書く言語。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum InspectionLanguage {
    #[default]
    #[serde(rename = "en")]
    English,
    #[serde(rename = "ja")]
    Japanese,
}

impl InspectionLanguage {
    /// モデルへの指示に書く名前。
    pub const fn name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Japanese => "Japanese",
        }
    }

    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// `settings.source_inspection` の検証済みの値。
/// 後から足した項目は、既定のままなら書かない (知らない項目を拒む前の版でも読める)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceInspection {
    /// 既定 true。ただし `candidates` が空ならモデルを呼ばない。
    pub enabled: bool,
    pub max_per_hour: u32,
    pub candidates: Vec<TitleCandidate>,
    #[serde(skip_serializing_if = "InspectionLanguage::is_default")]
    pub language: InspectionLanguage,
    /// 何を探すか。無ければ既定の指示を使う。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

impl Default for SourceInspection {
    fn default() -> Self {
        Self {
            enabled: true,
            max_per_hour: INSPECTION_DEFAULT_PER_HOUR,
            candidates: Vec::new(),
            language: InspectionLanguage::default(),
            instructions: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    enabled: Option<bool>,
    max_per_hour: Option<u32>,
    candidates: Option<Vec<TitleCandidate>>,
    language: Option<InspectionLanguage>,
    instructions: Option<String>,
}

fn invalid(what: &str) -> DomainError {
    DomainError::Validation(format!("settings.{INSPECTION_KEY}: {what}"))
}

impl SourceInspection {
    /// 形だけを検証する。エラー文に値は入れない。
    pub fn validate(&self) -> Result<(), DomainError> {
        if !INSPECTION_MAX_PER_HOUR_RANGE.contains(&self.max_per_hour) {
            return Err(invalid("max_per_hour must be an integer from 1 to 600"));
        }
        if let Some(text) = &self.instructions {
            if text.trim().is_empty() || text.chars().count() > INSPECTION_INSTRUCTIONS_MAX_CHARS {
                return Err(invalid("instructions must be 1 to 4000 characters"));
            }
            if text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
            {
                return Err(invalid("instructions cannot contain control characters"));
            }
        }
        candidates_problem(&self.candidates).map_or(Ok(()), |what| Err(invalid(what)))
    }

    /// モデルを呼びうるか。
    pub fn active(&self) -> bool {
        self.enabled && !self.candidates.is_empty()
    }
}

impl ConfigV2 {
    /// `settings.source_inspection` を検証して返す。省略した項目は既定値 (有効・60 件・候補なし)。
    pub fn source_inspection(&self) -> Result<SourceInspection, DomainError> {
        let default = SourceInspection::default();
        let Some(value) = self
            .settings
            .get(INSPECTION_KEY)
            .filter(|value| !value.is_null())
        else {
            return Ok(default);
        };
        let raw: Raw = serde_yaml_ng::from_value(value.clone()).map_err(|_| {
            invalid("must be a mapping of enabled, max_per_hour, candidates (connection, model), language (en or ja) and instructions")
        })?;
        let parsed = SourceInspection {
            enabled: raw.enabled.unwrap_or(default.enabled),
            max_per_hour: raw.max_per_hour.unwrap_or(default.max_per_hour),
            candidates: self.with_efforts(INSPECTION_KEY, raw.candidates.unwrap_or_default()),
            language: raw.language.unwrap_or_default(),
            instructions: raw.instructions,
        };
        parsed.validate()?;
        Ok(parsed)
    }

    /// `settings.source_inspection` を書く。形が不正なら拒否する。
    pub fn set_source_inspection(&mut self, value: &SourceInspection) -> Result<(), DomainError> {
        value.validate()?;
        let value = SourceInspection {
            candidates: self.keep_efforts(INSPECTION_KEY, &value.candidates),
            ..value.clone()
        };
        let yaml = serde_yaml_ng::to_value(value)
            .map_err(|_| invalid("cannot serialize source inspection settings"))?;
        self.settings.insert(INSPECTION_KEY.into(), yaml);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_setting_never_calls_a_model_and_a_saved_one_reads_back() {
        let mut config = ConfigV2::from_yaml_str("version: 2\n").unwrap();
        let settings = config.source_inspection().unwrap();
        assert_eq!(settings, SourceInspection::default());
        assert!(!settings.active());
        let saved = SourceInspection {
            candidates: vec![TitleCandidate {
                connection: "claude".into(),
                model: "haiku".into(),
                effort: None,
            }],
            ..settings
        };
        config.set_source_inspection(&saved).unwrap();
        let written = config.to_yaml_string().unwrap();
        assert!(!written.contains("language") && !written.contains("instructions"));
        let saved = SourceInspection {
            language: InspectionLanguage::Japanese,
            instructions: Some("Look for miners.\nNothing else.".into()),
            ..saved
        };
        config.set_source_inspection(&saved).unwrap();
        assert_eq!(config.source_inspection().unwrap(), saved);
        assert!(saved.active());
    }

    #[test]
    fn malformed_settings_are_refused_when_the_config_is_read() {
        for yaml in [
            "source_inspection: {max_per_hour: 0}",
            "source_inspection: {max_per_hour: 601}",
            "source_inspection: {other: 1}",
            "source_inspection: {language: fr}",
            "source_inspection: {instructions: ' '}",
            "source_inspection: {candidates: [{connection: '', model: m}]}",
            "source_inspection: {candidates: [{connection: a, model: 'a b'}]}",
        ] {
            let text = format!("version: 2\nsettings:\n  {yaml}\n");
            let error = ConfigV2::from_yaml_str(&text).unwrap_err().to_string();
            assert!(error.contains("settings.source_inspection"), "{error}");
        }
    }
}
