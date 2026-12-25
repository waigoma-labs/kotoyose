//! サブスクの 5 時間枠を先に始める設定 (`settings.usage_windows`)。形だけを検証する。
//!
//! 5 時間枠は最初に使った時から数える。短い文を 1 通送って枠を始めておくと、その分だけ早く戻る。
//! 接続名 → 始め方の表で、表に無い接続には何も送らない。

use std::collections::BTreeMap;

use crate::{ConfigV2, DomainError, TITLE_MODEL_MAX_CHARS};
use chrono::{NaiveTime, Weekday};
use serde::{Deserialize, Serialize};

/// `settings` 内のキー。
pub const USAGE_WINDOWS_KEY: &str = "usage_windows";
/// 1 つの接続に決められる時刻の数。
pub const USAGE_WINDOW_MAX_TIMES: usize = 6;

/// いつ枠を始めるか。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartMode {
    #[default]
    Off,
    /// 枠が切れるたびに次を始める。
    Always,
    /// 決めた時刻に、枠が動いていなければ始める。
    Scheduled,
}

/// 1 つの接続の始め方。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowStart {
    pub mode: StartMode,
    pub model: String,
    /// `HH:MM` (Host の時計)。`scheduled` のときだけ使う。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub times: Vec<String>,
    /// `mon`〜`sun`。空なら毎日。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<String>,
}

fn invalid(what: &str) -> DomainError {
    DomainError::Validation(format!("settings.{USAGE_WINDOWS_KEY}: {what}"))
}

impl WindowStart {
    pub fn parsed_times(&self) -> Option<Vec<NaiveTime>> {
        self.times
            .iter()
            .map(|time| NaiveTime::parse_from_str(time, "%H:%M").ok())
            .collect()
    }

    /// 動かす曜日か。
    pub fn runs_on(&self, day: Weekday) -> bool {
        self.days.is_empty()
            || self
                .days
                .iter()
                .any(|name| name.parse::<Weekday>() == Ok(day))
    }

    fn validate(&self) -> Result<(), DomainError> {
        let model = &self.model;
        if self.mode != StartMode::Off && model.is_empty() {
            return Err(invalid("choose a model"));
        }
        if model.chars().count() > TITLE_MODEL_MAX_CHARS
            || model.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(invalid(
                "model must be at most 200 characters without whitespace or control characters",
            ));
        }
        if self.times.len() > USAGE_WINDOW_MAX_TIMES || self.parsed_times().is_none() {
            return Err(invalid("times must be at most 6 entries like 07:00"));
        }
        if self.mode == StartMode::Scheduled && self.times.is_empty() {
            return Err(invalid("set at least one time"));
        }
        if self.days.iter().any(|day| day.parse::<Weekday>().is_err()) {
            return Err(invalid("days must be mon, tue, wed, thu, fri, sat or sun"));
        }
        Ok(())
    }
}

impl ConfigV2 {
    /// `settings.usage_windows` を検証して返す。
    pub fn usage_windows(&self) -> Result<BTreeMap<String, WindowStart>, DomainError> {
        let Some(value) = self
            .settings
            .get(USAGE_WINDOWS_KEY)
            .filter(|value| !value.is_null())
        else {
            return Ok(BTreeMap::new());
        };
        let parsed: BTreeMap<String, WindowStart> = serde_yaml_ng::from_value(value.clone())
            .map_err(|_| {
                invalid("must map connection names to mode (off, always or scheduled), model, times and days")
            })?;
        parsed.values().try_for_each(WindowStart::validate)?;
        Ok(parsed)
    }

    /// `settings.usage_windows` を書く。空なら外す。形が不正なら拒否する。
    pub fn set_usage_windows(
        &mut self,
        value: &BTreeMap<String, WindowStart>,
    ) -> Result<(), DomainError> {
        value.values().try_for_each(WindowStart::validate)?;
        if value.is_empty() {
            self.settings.remove(USAGE_WINDOWS_KEY);
            return Ok(());
        }
        let yaml =
            serde_yaml_ng::to_value(value).map_err(|_| invalid("cannot serialize the settings"))?;
        self.settings.insert(USAGE_WINDOWS_KEY.into(), yaml);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(yaml: &str) -> Result<BTreeMap<String, WindowStart>, DomainError> {
        ConfigV2::from_yaml_str(&format!(
            "version: 2\nsettings:\n  usage_windows:\n    claude: {yaml}\n"
        ))
        .and_then(|config| config.usage_windows())
    }

    #[test]
    fn a_setting_reads_back_and_days_default_to_every_day() {
        let all = read("{mode: scheduled, model: haiku, times: ['07:00'], days: [mon]}").unwrap();
        assert!(all["claude"].runs_on(Weekday::Mon) && !all["claude"].runs_on(Weekday::Sun));
        assert!(read("{mode: always, model: haiku}").unwrap()["claude"].runs_on(Weekday::Sun));
        let mut config = ConfigV2::from_yaml_str("version: 2\n").unwrap();
        assert!(config.usage_windows().unwrap().is_empty());
        config.set_usage_windows(&all).unwrap();
        assert_eq!(config.usage_windows().unwrap(), all);
    }

    #[test]
    fn malformed_settings_are_refused() {
        for yaml in [
            "{mode: always, model: ''}",
            "{mode: always, model: 'a b'}",
            "{mode: scheduled, model: m}",
            "{mode: scheduled, model: m, times: ['25:00']}",
            "{mode: scheduled, model: m, times: ['07:00'], days: [someday]}",
            "{mode: sometimes, model: m}",
        ] {
            assert!(read(yaml).is_err(), "{yaml}");
        }
    }
}
