//! AI helper (タイトル・承認の判断役・Sources の検査) の候補ごとの effort (`settings.helper_efforts`)。
//!
//! 候補の設定は知らない項目を拒む。前の版に戻しても起動できるように、effort は候補の中ではなく、別のキーに置く。
//! 読めない値は、設定が無いのと同じに扱う。

use crate::{ConfigV2, TitleCandidate};

/// `settings` 内のキー。値は helper のキーごとの `{connection, model, effort}` の一覧。
const HELPER_EFFORTS_KEY: &str = "helper_efforts";
const MAX_CHARS: usize = 32;

/// CLI の引数や API の本文にそのまま入れてよい形か。
pub(crate) fn effort_valid(effort: &str) -> bool {
    !effort.is_empty()
        && effort.len() <= MAX_CHARS
        && effort
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
        && !effort.starts_with('-')
}

impl ConfigV2 {
    /// `helper` の候補に、保存した effort を付けて返す。
    pub(crate) fn with_efforts(
        &self,
        helper: &str,
        mut candidates: Vec<TitleCandidate>,
    ) -> Vec<TitleCandidate> {
        let mut saved: Vec<TitleCandidate> = self
            .settings
            .get(HELPER_EFFORTS_KEY)
            .and_then(|all| all.get(helper))
            .and_then(|list| serde_yaml_ng::from_value(list.clone()).ok())
            .unwrap_or_default();
        for candidate in &mut candidates {
            // 同じ接続とモデルの候補が 2 つあれば、並びの順に当てる。
            if candidate.effort.is_none()
                && let Some(at) = saved.iter().position(|known| {
                    known.connection == candidate.connection && known.model == candidate.model
                })
            {
                candidate.effort = saved
                    .remove(at)
                    .effort
                    .filter(|effort| effort_valid(effort));
            }
        }
        candidates
    }

    /// `helper` の候補の effort を別のキーへ移し、候補からは外して返す。
    pub(crate) fn keep_efforts(
        &mut self,
        helper: &str,
        candidates: &[TitleCandidate],
    ) -> Vec<TitleCandidate> {
        let mut all = self
            .settings
            .remove(HELPER_EFFORTS_KEY)
            .and_then(|all| match all {
                serde_yaml_ng::Value::Mapping(map) => Some(map),
                _ => None,
            })
            .unwrap_or_default();
        all.remove(helper);
        if candidates
            .iter()
            .any(|candidate| candidate.effort.is_some())
            && let Ok(list) = serde_yaml_ng::to_value(candidates)
        {
            all.insert(helper.into(), list);
        }
        if !all.is_empty() {
            self.settings.insert(
                HELPER_EFFORTS_KEY.into(),
                serde_yaml_ng::Value::Mapping(all),
            );
        }
        candidates
            .iter()
            .map(|candidate| TitleCandidate {
                effort: None,
                ..candidate.clone()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TitleGeneration;

    fn candidate(model: &str, effort: Option<&str>) -> TitleCandidate {
        TitleCandidate {
            connection: "c".into(),
            model: model.into(),
            effort: effort.map(str::to_owned),
        }
    }

    #[test]
    fn effort_is_kept_beside_the_candidates_so_an_older_version_still_reads_them() {
        let mut config = ConfigV2::default();
        let settings = TitleGeneration {
            candidates: vec![
                candidate("a", None),
                candidate("b", Some("high")),
                candidate("a", Some("low")),
            ],
            ..TitleGeneration::default()
        };
        config.set_title_generation(Some(&settings)).unwrap();
        let written = serde_yaml_ng::to_string(&config.settings["title_generation"]).unwrap();
        assert!(!written.contains("effort"), "{written}");
        let read = ConfigV2::from_yaml_str(&config.to_yaml_string().unwrap()).unwrap();
        assert_eq!(read.title_generation().unwrap(), settings);
        // ほかの helper の設定は触らない。
        assert!(read.approval_judge().unwrap().candidates.is_empty());

        let plain = TitleGeneration {
            candidates: vec![candidate("a", None)],
            ..TitleGeneration::default()
        };
        config.set_title_generation(Some(&plain)).unwrap();
        assert!(!config.settings.contains_key(HELPER_EFFORTS_KEY));
    }

    #[test]
    fn an_unreadable_effort_is_as_good_as_none() {
        for value in [
            "5",
            "{title_generation: x}",
            "{title_generation: [{connection: c, model: a, effort: '--x'}]}",
        ] {
            let config = ConfigV2::from_yaml_str(&format!(
                "version: 2\nsettings:\n  helper_efforts: {value}\n  title_generation: {{candidates: []}}\n"
            ))
            .unwrap();
            assert_eq!(
                config.with_efforts("title_generation", vec![candidate("a", None)])[0].effort,
                None
            );
        }
        let wrong = TitleGeneration {
            candidates: vec![candidate("a", Some("not good"))],
            ..TitleGeneration::default()
        };
        assert!(wrong.validate().is_err());
    }
}
