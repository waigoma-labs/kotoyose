//! 会話タイトルの自動生成の設定 (`settings.title_generation`)。形だけを検証する。
//!
//! 候補の接続名が実在するか・適格かは、ここでは確かめない (設定の手編集や接続の削除の途中で
//! 設定全体が壊れないように)。実行時に飛ばし、PUT の入口だけが `oneshot_eligibility` で検査する。

use crate::{ConfigV2, DomainError};
use serde::{Deserialize, Serialize};

/// `settings` 内のキー。
pub const TITLE_GENERATION_KEY: &str = "title_generation";
/// 候補の最大数。
pub const TITLE_MAX_CANDIDATES: usize = 3;
/// 1 時間あたりの呼び出し数の範囲と既定値。
pub const TITLE_MAX_PER_HOUR_RANGE: std::ops::RangeInclusive<u32> = 1..=600;
pub const TITLE_DEFAULT_PER_HOUR: u32 = 60;
/// モデル名の最大文字数。
pub const TITLE_MODEL_MAX_CHARS: usize = 200;

/// タイトルを作る接続とモデル。先頭から順に試す。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TitleCandidate {
    pub connection: String,
    pub model: String,
    /// 推論の深さ。無ければモデルの既定。保存先は `helper_effort`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// 1 回呼び出しの候補の形の問題 (無ければ `None`)。候補を持つ設定が共通で使う。
pub(crate) fn candidates_problem(candidates: &[TitleCandidate]) -> Option<&'static str> {
    if candidates.len() > TITLE_MAX_CANDIDATES {
        return Some("candidates must have at most 3 entries");
    }
    candidates.iter().find_map(|candidate| {
        if candidate.connection.trim().is_empty() {
            return Some("candidate connection must not be empty");
        }
        if candidate
            .effort
            .as_deref()
            .is_some_and(|effort| !crate::helper_effort::effort_valid(effort))
        {
            return Some("candidate effort is not usable");
        }
        let model = &candidate.model;
        let malformed = model.is_empty()
            || model.chars().count() > TITLE_MODEL_MAX_CHARS
            || model.chars().any(|c| c.is_whitespace() || c.is_control());
        malformed.then_some(
            "candidate model must be 1 to 200 characters without whitespace or control characters",
        )
    })
}

/// `settings.title_generation` の検証済みの値。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TitleGeneration {
    /// 既定 true。ただし `candidates` が空なら何もしない。
    pub enabled: bool,
    pub max_per_hour: u32,
    pub candidates: Vec<TitleCandidate>,
}

impl Default for TitleGeneration {
    fn default() -> Self {
        Self {
            enabled: true,
            max_per_hour: TITLE_DEFAULT_PER_HOUR,
            candidates: Vec::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    enabled: Option<bool>,
    max_per_hour: Option<u64>,
    candidates: Option<Vec<TitleCandidate>>,
}

fn invalid(what: &str) -> DomainError {
    DomainError::Validation(format!("settings.{TITLE_GENERATION_KEY}: {what}"))
}

impl TitleGeneration {
    /// 形だけを検証する。エラー文に値は入れない。
    pub fn validate(&self) -> Result<(), DomainError> {
        if !TITLE_MAX_PER_HOUR_RANGE.contains(&self.max_per_hour) {
            return Err(invalid("max_per_hour must be an integer from 1 to 600"));
        }
        candidates_problem(&self.candidates).map_or(Ok(()), |what| Err(invalid(what)))
    }

    /// 動かしうるか。無効、または候補が空なら何もしない。
    pub fn active(&self) -> bool {
        self.enabled && !self.candidates.is_empty()
    }
}

impl ConfigV2 {
    /// `settings.title_generation` を検証して返す。省略した項目は既定値 (有効・60 件・候補なし)。
    pub fn title_generation(&self) -> Result<TitleGeneration, DomainError> {
        let Some(value) = self.settings.get(TITLE_GENERATION_KEY) else {
            return Ok(TitleGeneration::default());
        };
        if value.is_null() {
            return Ok(TitleGeneration::default());
        }
        let raw: Raw = serde_yaml_ng::from_value(value.clone()).map_err(|_| {
            invalid("must be a mapping of enabled, max_per_hour and candidates (connection, model)")
        })?;
        let max_per_hour = match raw.max_per_hour {
            None => TITLE_DEFAULT_PER_HOUR,
            Some(n) => u32::try_from(n).unwrap_or(u32::MAX),
        };
        let parsed = TitleGeneration {
            enabled: raw.enabled.unwrap_or(true),
            max_per_hour,
            candidates: self.with_efforts(TITLE_GENERATION_KEY, raw.candidates.unwrap_or_default()),
        };
        parsed.validate()?;
        Ok(parsed)
    }

    /// `settings.title_generation` を書く。`None` は設定を外して既定値に戻す。形が不正なら拒否する。
    pub fn set_title_generation(
        &mut self,
        value: Option<&TitleGeneration>,
    ) -> Result<(), DomainError> {
        let Some(value) = value else {
            self.settings.remove(TITLE_GENERATION_KEY);
            return Ok(());
        };
        value.validate()?;
        let value = TitleGeneration {
            candidates: self.keep_efforts(TITLE_GENERATION_KEY, &value.candidates),
            ..value.clone()
        };
        let yaml = serde_yaml_ng::to_value(value)
            .map_err(|_| invalid("cannot serialize title generation settings"))?;
        self.settings.insert(TITLE_GENERATION_KEY.into(), yaml);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(yaml: &str) -> ConfigV2 {
        serde_yaml_ng::from_str(&format!("version: 2\nsettings:\n{yaml}")).unwrap()
    }

    fn candidate(connection: &str, model: &str) -> TitleCandidate {
        TitleCandidate {
            connection: connection.into(),
            model: model.into(),
            effort: None,
        }
    }

    #[test]
    fn missing_setting_is_enabled_with_no_candidates() {
        let config = ConfigV2::default();
        let value = config.title_generation().unwrap();
        assert_eq!(value, TitleGeneration::default());
        assert!(value.enabled && value.max_per_hour == 60 && value.candidates.is_empty());
        assert!(!value.active(), "candidates が空なら動かない");
        config.validate().unwrap();
    }

    #[test]
    fn a_full_mapping_is_read_and_a_partial_one_fills_defaults() {
        let full = config(
            "  title_generation:\n    enabled: false\n    max_per_hour: 600\n    candidates:\n      - {connection: claude-local, model: claude-haiku-4-5}\n",
        );
        let value = full.title_generation().unwrap();
        assert!(!value.enabled);
        assert_eq!(value.max_per_hour, 600);
        assert_eq!(
            value.candidates,
            vec![candidate("claude-local", "claude-haiku-4-5")]
        );
        assert!(!value.active(), "無効なら候補があっても動かない");
        let partial = config("  title_generation:\n    max_per_hour: 5\n");
        let value = partial.title_generation().unwrap();
        assert!(value.enabled && value.max_per_hour == 5 && value.candidates.is_empty());
        let null = config("  title_generation:\n");
        assert_eq!(null.title_generation().unwrap(), TitleGeneration::default());
    }

    #[test]
    fn candidates_boundaries_are_inclusive() {
        let ok = |n: usize| {
            let items: String = (0..n)
                .map(|i| format!("      - {{connection: c{i}, model: m}}\n"))
                .collect();
            config(&format!("  title_generation:\n    candidates:\n{items}")).validate()
        };
        assert!(ok(0).is_ok());
        assert!(ok(3).is_ok());
        assert!(ok(4).is_err());
    }

    #[test]
    fn max_per_hour_range_is_checked_by_config_validation() {
        for good in [1, 60, 600] {
            let c = config(&format!("  title_generation:\n    max_per_hour: {good}\n"));
            c.validate().unwrap();
        }
        for bad in ["0", "601", "-1", "1.5", "\"60\"", "99999999999999"] {
            let c = config(&format!("  title_generation:\n    max_per_hour: {bad}\n"));
            assert!(c.validate().is_err(), "{bad}");
            assert!(c.title_generation().is_err(), "{bad}");
        }
    }

    #[test]
    fn model_must_be_non_empty_short_and_without_whitespace_or_control_chars() {
        let with = |model: &str| TitleGeneration {
            candidates: vec![candidate("c", model)],
            ..TitleGeneration::default()
        };
        assert!(with("claude-haiku-4-5").validate().is_ok());
        assert!(with(&"a".repeat(200)).validate().is_ok());
        assert!(with(&"あ".repeat(200)).validate().is_ok(), "文字数で数える");
        for bad in [
            "",
            "a b",
            "a\tb",
            "a\u{3000}b",
            "a\u{0}b",
            "a\u{7f}b",
            "a\u{85}b",
            " m",
            &"a".repeat(201),
        ] {
            assert!(with(bad).validate().is_err(), "{bad:?}");
        }
        let empty_connection = TitleGeneration {
            candidates: vec![candidate(" ", "m")],
            ..TitleGeneration::default()
        };
        assert!(empty_connection.validate().is_err());
    }

    #[test]
    fn a_nonexistent_connection_does_not_fail_validation() {
        let c = config(
            "  title_generation:\n    candidates:\n      - {connection: deleted-long-ago, model: m}\n",
        );
        c.validate().unwrap();
        assert!(c.title_generation().unwrap().active());
    }

    #[test]
    fn unknown_fields_and_wrong_types_are_rejected_without_echoing_values() {
        for yaml in [
            "  title_generation: 5\n",
            "  title_generation:\n    enable: true\n",
            "  title_generation:\n    enabled: \"yes\"\n",
            "  title_generation:\n    candidates: nope\n",
            "  title_generation:\n    candidates:\n      - {connection: c, model: m, extra: SECRET-VALUE}\n",
        ] {
            let error = config(yaml).validate().unwrap_err().to_string();
            assert!(error.contains("title_generation"), "{yaml}: {error}");
            assert!(!error.contains("SECRET-VALUE"), "{error}");
        }
        let too_long = config(&format!(
            "  title_generation:\n    candidates:\n      - {{connection: c, model: {}}}\n",
            "z".repeat(201)
        ));
        assert!(
            !too_long
                .validate()
                .unwrap_err()
                .to_string()
                .contains("zzzz")
        );
    }

    #[test]
    fn set_round_trips_through_yaml_and_none_removes_the_key() {
        let mut config = ConfigV2::default();
        let value = TitleGeneration {
            enabled: false,
            max_per_hour: 12,
            candidates: vec![candidate("a", "m1"), candidate("b", "m2")],
        };
        config.set_title_generation(Some(&value)).unwrap();
        assert_eq!(config.title_generation().unwrap(), value);
        let yaml = config.to_yaml_string().unwrap();
        let reloaded = ConfigV2::from_yaml_str(&yaml).unwrap();
        assert_eq!(reloaded.title_generation().unwrap(), value);
        let bad = TitleGeneration {
            max_per_hour: 0,
            ..value.clone()
        };
        assert!(config.set_title_generation(Some(&bad)).is_err());
        assert_eq!(
            config.title_generation().unwrap(),
            value,
            "失敗は何も変えない"
        );
        config.set_title_generation(None).unwrap();
        assert!(!config.settings.contains_key(TITLE_GENERATION_KEY));
        assert_eq!(
            config.title_generation().unwrap(),
            TitleGeneration::default()
        );
    }
}
