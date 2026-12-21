//! 委譲の子の承認の判断役の設定 (`settings.approval_judge`)。形だけを検証する。
//!
//! 作りは `title_generation` と同じ。候補の接続名が実在するか・適格かは、ここでは確かめない
//! (実行時に飛ばし、PUT の入口だけが `oneshot_eligibility` で検査する)。候補が空なら判断役は付かない。

use crate::{ConfigV2, DomainError, TitleCandidate};
use serde::{Deserialize, Serialize};

/// `settings` 内のキー。
pub const JUDGE_KEY: &str = "approval_judge";
/// 候補の最大数。
pub const JUDGE_MAX_CANDIDATES: usize = 3;
/// 1 時間あたりの呼び出し数の範囲と既定値 (やり直しも 1 件に数える)。
pub const JUDGE_MAX_PER_HOUR_RANGE: std::ops::RangeInclusive<u32> = 1..=1200;
pub const JUDGE_DEFAULT_PER_HOUR: u32 = 120;
/// 親 agent の窓 (秒) の範囲と既定値。**0 (親 agent の段を使わない) か、この範囲**。親が答える時間を取るため、
/// 短すぎる窓 (1〜29 秒) は認めない。
pub const JUDGE_PARENT_WINDOW_RANGE: std::ops::RangeInclusive<u32> = 30..=300;
pub const JUDGE_DEFAULT_PARENT_WINDOW: u32 = 90;

/// 親 agent の窓として正しい値か (0 か `JUDGE_PARENT_WINDOW_RANGE`)。
pub fn parent_window_valid(seconds: u32) -> bool {
    seconds == 0 || JUDGE_PARENT_WINDOW_RANGE.contains(&seconds)
}
/// モデル名の最大文字数。
pub const JUDGE_MODEL_MAX_CHARS: usize = 200;

/// 判断役の接続とモデル。`title_generation` の候補と同じ形。
pub type JudgeCandidate = TitleCandidate;

/// `settings.approval_judge` の検証済みの値。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApprovalJudge {
    /// 既定 true。ただし `candidates` が空なら何もしない。
    pub enabled: bool,
    pub max_per_hour: u32,
    pub candidates: Vec<JudgeCandidate>,
    /// 判断役が決めなかった要求を親 agent の答えへ待つ秒数 (3e の段 ③)。0 で親の段を使わない。
    pub parent_window_seconds: u32,
}

impl Default for ApprovalJudge {
    fn default() -> Self {
        Self {
            enabled: true,
            max_per_hour: JUDGE_DEFAULT_PER_HOUR,
            candidates: Vec::new(),
            parent_window_seconds: JUDGE_DEFAULT_PARENT_WINDOW,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    enabled: Option<bool>,
    max_per_hour: Option<u64>,
    candidates: Option<Vec<JudgeCandidate>>,
    parent_window_seconds: Option<u64>,
}

fn invalid(what: &str) -> DomainError {
    DomainError::Validation(format!("settings.{JUDGE_KEY}: {what}"))
}

impl ApprovalJudge {
    /// 形だけを検証する。エラー文に値は入れない。
    pub fn validate(&self) -> Result<(), DomainError> {
        if !JUDGE_MAX_PER_HOUR_RANGE.contains(&self.max_per_hour) {
            return Err(invalid("max_per_hour must be an integer from 1 to 1200"));
        }
        if !parent_window_valid(self.parent_window_seconds) {
            return Err(invalid(
                "parent_window_seconds must be 0 (off) or an integer from 30 to 300",
            ));
        }
        if self.candidates.len() > JUDGE_MAX_CANDIDATES {
            return Err(invalid("candidates must have at most 3 entries"));
        }
        for candidate in &self.candidates {
            if candidate.connection.trim().is_empty() {
                return Err(invalid("candidate connection must not be empty"));
            }
            let model = &candidate.model;
            if model.is_empty()
                || model.chars().count() > JUDGE_MODEL_MAX_CHARS
                || model.chars().any(|c| c.is_whitespace() || c.is_control())
            {
                return Err(invalid(
                    "candidate model must be 1 to 200 characters without whitespace or control characters",
                ));
            }
        }
        Ok(())
    }

    /// 動かしうるか。無効、または候補が空なら判断役は付かない。
    pub fn active(&self) -> bool {
        self.enabled && !self.candidates.is_empty()
    }

    /// 親 agent の段 (3e の段 ③) を使うか。判断役が動き、窓が 0 でないとき。
    pub fn parent_stage_on(&self) -> bool {
        self.active() && self.parent_window_seconds > 0
    }
}

impl ConfigV2 {
    /// `settings.approval_judge` を検証して返す。省略した項目は既定値 (有効・120 件・候補なし)。
    pub fn approval_judge(&self) -> Result<ApprovalJudge, DomainError> {
        let Some(value) = self.settings.get(JUDGE_KEY) else {
            return Ok(ApprovalJudge::default());
        };
        if value.is_null() {
            return Ok(ApprovalJudge::default());
        }
        let raw: Raw = serde_yaml_ng::from_value(value.clone()).map_err(|_| {
            invalid(
                "must be a mapping of enabled, max_per_hour, parent_window_seconds and candidates (connection, model)",
            )
        })?;
        let max_per_hour = match raw.max_per_hour {
            None => JUDGE_DEFAULT_PER_HOUR,
            Some(n) => u32::try_from(n).unwrap_or(u32::MAX),
        };
        let parsed = ApprovalJudge {
            enabled: raw.enabled.unwrap_or(true),
            max_per_hour,
            candidates: raw.candidates.unwrap_or_default(),
            parent_window_seconds: match raw.parent_window_seconds {
                None => JUDGE_DEFAULT_PARENT_WINDOW,
                Some(n) => u32::try_from(n).unwrap_or(u32::MAX),
            },
        };
        parsed.validate()?;
        Ok(parsed)
    }

    /// `settings.approval_judge` を書く。`None` は設定を外して既定値に戻す。形が不正なら拒否する。
    pub fn set_approval_judge(&mut self, value: Option<&ApprovalJudge>) -> Result<(), DomainError> {
        let Some(value) = value else {
            self.settings.remove(JUDGE_KEY);
            return Ok(());
        };
        value.validate()?;
        let yaml = serde_yaml_ng::to_value(value)
            .map_err(|_| invalid("cannot serialize approval judge settings"))?;
        self.settings.insert(JUDGE_KEY.into(), yaml);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(yaml: &str) -> ConfigV2 {
        serde_yaml_ng::from_str(&format!("version: 2\nsettings:\n{yaml}")).unwrap()
    }

    fn candidate(connection: &str, model: &str) -> JudgeCandidate {
        JudgeCandidate {
            connection: connection.into(),
            model: model.into(),
        }
    }

    #[test]
    fn missing_setting_is_enabled_with_no_candidates_and_does_not_run() {
        let config = ConfigV2::default();
        let value = config.approval_judge().unwrap();
        assert_eq!(value, ApprovalJudge::default());
        assert!(value.enabled && value.max_per_hour == 120 && value.candidates.is_empty());
        assert!(!value.active());
        config.validate().unwrap();
    }

    #[test]
    fn a_full_mapping_is_read_and_a_disabled_one_does_not_run() {
        let full = config(
            "  approval_judge:\n    enabled: false\n    max_per_hour: 1200\n    candidates:\n      - {connection: c, model: m}\n",
        );
        let value = full.approval_judge().unwrap();
        assert!(!value.enabled);
        assert_eq!(value.max_per_hour, 1200);
        assert_eq!(value.candidates, vec![candidate("c", "m")]);
        assert!(!value.active());
        let on = config("  approval_judge:\n    candidates:\n      - {connection: c, model: m}\n");
        assert!(on.approval_judge().unwrap().active());
    }

    #[test]
    fn bounds_are_inclusive() {
        let ok = |n: usize| {
            let items: String = (0..n)
                .map(|i| format!("      - {{connection: c{i}, model: m}}\n"))
                .collect();
            config(&format!("  approval_judge:\n    candidates:\n{items}")).validate()
        };
        assert!(ok(0).is_ok() && ok(3).is_ok() && ok(4).is_err());
        for good in [1, 120, 1200] {
            config(&format!("  approval_judge:\n    max_per_hour: {good}\n"))
                .validate()
                .unwrap();
        }
        for bad in ["0", "1201", "-1", "1.5", "\"60\"", "99999999999999"] {
            let c = config(&format!("  approval_judge:\n    max_per_hour: {bad}\n"));
            assert!(c.validate().is_err(), "{bad}");
        }
    }

    #[test]
    fn the_parent_window_defaults_to_ninety_seconds_and_is_off_or_thirty_to_three_hundred() {
        assert_eq!(
            ConfigV2::default()
                .approval_judge()
                .unwrap()
                .parent_window_seconds,
            90
        );
        for good in ["0", "30", "90", "300"] {
            let c = config(&format!(
                "  approval_judge:\n    parent_window_seconds: {good}\n"
            ));
            c.validate().unwrap();
            assert_eq!(
                c.approval_judge().unwrap().parent_window_seconds,
                good.parse::<u32>().unwrap()
            );
        }
        for bad in ["1", "29", "301", "-1", "1.5", "\"60\"", "99999999999999"] {
            let c = config(&format!(
                "  approval_judge:\n    parent_window_seconds: {bad}\n"
            ));
            assert!(c.validate().is_err(), "{bad}");
        }
    }

    #[test]
    fn model_and_connection_shape_is_checked_without_echoing_values() {
        let with = |model: &str| ApprovalJudge {
            candidates: vec![candidate("c", model)],
            ..ApprovalJudge::default()
        };
        assert!(with("claude-haiku-4-5").validate().is_ok());
        for bad in ["", "a b", "a\tb", "a\u{0}b", &"a".repeat(201)] {
            assert!(with(bad).validate().is_err(), "{bad:?}");
        }
        let empty = ApprovalJudge {
            candidates: vec![candidate(" ", "m")],
            ..ApprovalJudge::default()
        };
        assert!(empty.validate().is_err());
        for yaml in [
            "  approval_judge: 5\n",
            "  approval_judge:\n    enable: true\n",
            "  approval_judge:\n    candidates:\n      - {connection: c, model: m, extra: SECRET-VALUE}\n",
        ] {
            let error = config(yaml).validate().unwrap_err().to_string();
            assert!(error.contains("approval_judge"), "{error}");
            assert!(!error.contains("SECRET-VALUE"), "{error}");
        }
    }

    #[test]
    fn a_nonexistent_connection_does_not_fail_validation() {
        let c = config(
            "  approval_judge:\n    candidates:\n      - {connection: deleted-long-ago, model: m}\n",
        );
        c.validate().unwrap();
        assert!(c.approval_judge().unwrap().active());
    }

    #[test]
    fn set_round_trips_and_none_removes_the_key() {
        let mut config = ConfigV2::default();
        let value = ApprovalJudge {
            enabled: false,
            max_per_hour: 12,
            candidates: vec![candidate("a", "m1"), candidate("b", "m2")],
            parent_window_seconds: 45,
        };
        config.set_approval_judge(Some(&value)).unwrap();
        assert_eq!(config.approval_judge().unwrap(), value);
        let reloaded = ConfigV2::from_yaml_str(&config.to_yaml_string().unwrap()).unwrap();
        assert_eq!(reloaded.approval_judge().unwrap(), value);
        let bad = ApprovalJudge {
            max_per_hour: 0,
            ..value.clone()
        };
        assert!(config.set_approval_judge(Some(&bad)).is_err());
        assert_eq!(config.approval_judge().unwrap(), value);
        config.set_approval_judge(None).unwrap();
        assert!(!config.settings.contains_key(JUDGE_KEY));
    }
}
