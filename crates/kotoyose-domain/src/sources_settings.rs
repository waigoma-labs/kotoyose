//! Sources の GitHub 取得に使う既定のトークン (`settings.sources_github_token`)。
//!
//! 値は Secret の名前だけを持つ。取り込み元が自分の `token_secret` を持たないときに使う。

use crate::{ConfigV2, DomainError};

/// `settings` 内の既定トークン (Secret 名) のキー。
pub const SOURCES_GITHUB_TOKEN_KEY: &str = "sources_github_token";

/// Secret 名の形式。`kotoyose-sources` の取り込み元の `token_secret` と同じ規則。
pub fn valid_secret_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 128
        && !name.contains(['/', '\\'])
        && !name.contains("..")
}

impl ConfigV2 {
    /// `settings.sources_github_token` を検証して返す。未設定なら `None`。
    pub fn try_sources_github_token_secret(&self) -> Result<Option<String>, DomainError> {
        let Some(value) = self.settings.get(SOURCES_GITHUB_TOKEN_KEY) else {
            return Ok(None);
        };
        let bad = || {
            DomainError::Validation(format!(
                "settings.{SOURCES_GITHUB_TOKEN_KEY} must be a valid secret name"
            ))
        };
        match value {
            serde_yaml_ng::Value::Null => Ok(None),
            serde_yaml_ng::Value::String(name) if valid_secret_name(name) => Ok(Some(name.clone())),
            _ => Err(bad()),
        }
    }

    /// 使用時点の既定トークンの Secret 名。設定が不正な場合は `None` (検証は保存時に済んでいる)。
    pub fn sources_github_token_secret(&self) -> Option<String> {
        self.try_sources_github_token_secret().ok().flatten()
    }

    /// 既定トークンの Secret 名を書く。`None` で設定を外す。
    pub fn set_sources_github_token_secret(
        &mut self,
        name: Option<&str>,
    ) -> Result<(), DomainError> {
        match name {
            None => {
                self.settings.remove(SOURCES_GITHUB_TOKEN_KEY);
            }
            Some(name) => {
                if !valid_secret_name(name) {
                    return Err(DomainError::Validation(format!(
                        "settings.{SOURCES_GITHUB_TOKEN_KEY} must be a valid secret name"
                    )));
                }
                self.settings.insert(
                    SOURCES_GITHUB_TOKEN_KEY.into(),
                    serde_yaml_ng::Value::String(name.into()),
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(yaml: &str) -> ConfigV2 {
        serde_yaml_ng::from_str(&format!("version: 2\nsettings:\n{yaml}")).unwrap()
    }

    #[test]
    fn unset_means_no_default() {
        let config = ConfigV2::default();
        assert_eq!(config.sources_github_token_secret(), None);
        config.validate().unwrap();
    }

    #[test]
    fn a_name_is_read_back() {
        let config = config("  sources_github_token: gh-default\n");
        assert_eq!(
            config.sources_github_token_secret().as_deref(),
            Some("gh-default")
        );
        config.validate().unwrap();
    }

    #[test]
    fn invalid_values_fail_config_validation() {
        for yaml in [
            "  sources_github_token: ''\n",
            "  sources_github_token: a/b\n",
            "  sources_github_token: a..b\n",
            "  sources_github_token: 5\n",
            "  sources_github_token: [a]\n",
        ] {
            let error = config(yaml).validate().unwrap_err().to_string();
            assert!(error.contains("sources_github_token"), "{yaml}: {error}");
        }
    }

    #[test]
    fn set_and_clear_round_trip() {
        let mut config = ConfigV2::default();
        config.set_sources_github_token_secret(Some("gh")).unwrap();
        assert_eq!(config.sources_github_token_secret().as_deref(), Some("gh"));
        assert!(config.set_sources_github_token_secret(Some("a/b")).is_err());
        config.set_sources_github_token_secret(None).unwrap();
        assert!(!config.settings.contains_key(SOURCES_GITHUB_TOKEN_KEY));
    }
}
