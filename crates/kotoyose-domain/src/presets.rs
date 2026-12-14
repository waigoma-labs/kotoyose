//! API キー接続のプリセットと、claude driver の追加 env の許可リスト。
//! データは `data/api_presets.yaml` にあり、ビルドに埋め込む。コードに分岐を足さず行を足すだけで増やせる。

use crate::Driver;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::OnceLock};

/// 接続の `env` の値 1 つの上限 (バイト)。
pub const ENV_VALUE_MAX_BYTES: usize = 4096;

/// 残量の読み方。接続の `base_url` のホストがプリセットと一致したときに使う。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum QuotaSource {
    /// OpenRouter の `GET /api/v1/key`。
    OpenrouterKey,
    /// 応答ヘッダーの `x-ratelimit-*`。
    Headers,
}

fn yes() -> bool {
    true
}

/// 接続のフォームの初期値になる 1 行。保存される設定にはプリセットの id を残さない。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiPreset {
    pub id: String,
    pub label: String,
    pub driver: Driver,
    pub provider: String,
    pub base_url: String,
    pub secret_hint: String,
    pub docs: String,
    pub note: String,
    /// claude driver の追加 env の初期値。
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota: Option<QuotaSource>,
    /// `/models` を持つか。持たなければモデル一覧を取りに行かない。
    #[serde(default = "yes")]
    pub models_endpoint: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetFile {
    claude_env_allowlist: Vec<String>,
    presets: Vec<ApiPreset>,
}

fn file() -> &'static PresetFile {
    static FILE: OnceLock<PresetFile> = OnceLock::new();
    FILE.get_or_init(|| {
        serde_yaml_ng::from_str(include_str!("../data/api_presets.yaml"))
            .expect("embedded api_presets.yaml must parse")
    })
}

/// 同梱のプリセットを、ファイルの順で返す。
pub fn api_presets() -> &'static [ApiPreset] {
    &file().presets
}

/// URL のホスト部 (小文字、ポートなし)。スキームがなければ `None`。
fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let host = authority.split(':').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// 接続の `base_url` のホストと driver が一致する最初のプリセット。手で書いた接続でも、
/// 残量の読み方や `/models` の有無をプリセットのデータで決めるのに使う。
pub fn preset_for(base_url: &str, driver: Driver) -> Option<&'static ApiPreset> {
    let host = host_of(base_url)?;
    api_presets().iter().find(|preset| {
        preset.driver == driver && host_of(&preset.base_url).as_deref() == Some(&host)
    })
}

/// claude driver の接続の `env` に書けるキーの一覧。
pub fn claude_env_allowlist() -> &'static [String] {
    &file().claude_env_allowlist
}

/// `env` のキーが許可リストにあるか。
pub fn claude_env_allowed(key: &str) -> bool {
    claude_env_allowlist().iter().any(|allowed| allowed == key)
}

/// `env` のキーが許可リストにあり、値が NUL なしで上限内か。
pub fn validate_claude_env(env: &BTreeMap<String, String>) -> Result<(), String> {
    for (key, value) in env {
        if !claude_env_allowed(key) {
            return Err(format!("env key {key:?} is not allowed"));
        }
        if value.contains('\0') || value.len() > ENV_VALUE_MAX_BYTES {
            return Err(format!(
                "env value for {key:?} must not contain NUL and must be at most {ENV_VALUE_MAX_BYTES} bytes"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn a_preset_is_found_by_host_and_driver() {
        let sakura = preset_for("https://api.ai.sakura.ad.jp/v1", Driver::Openai).unwrap();
        assert!(!sakura.models_endpoint);
        // 別のパスや大文字でも、同じホストなら同じプリセット。
        assert_eq!(
            preset_for("https://OPENROUTER.AI/api/v1/", Driver::Openai)
                .unwrap()
                .id,
            "openrouter"
        );
        assert_eq!(
            preset_for("https://openrouter.ai/api", Driver::Claude)
                .unwrap()
                .id,
            "openrouter-anthropic"
        );
        assert!(preset_for("https://example.com/v1", Driver::Openai).is_none());
        assert!(preset_for("not a url", Driver::Openai).is_none());
    }

    #[test]
    fn bundled_presets_are_consistent() {
        let presets = api_presets();
        let ids: BTreeSet<_> = presets.iter().map(|p| &p.id).collect();
        assert_eq!(ids.len(), presets.len(), "preset ids must be unique");
        for preset in presets {
            assert!(
                preset.base_url.starts_with("https://"),
                "{} base_url must be https",
                preset.id
            );
            assert!(matches!(preset.driver, Driver::Openai | Driver::Claude));
            if preset.driver != Driver::Claude {
                assert!(preset.env.is_empty(), "{} env needs claude", preset.id);
            }
            validate_claude_env(&preset.env).unwrap_or_else(|e| panic!("{}: {e}", preset.id));
            assert!(preset.docs.starts_with("https://"));
            assert!(
                crate::valid_secret_name(&preset.secret_hint),
                "{}",
                preset.id
            );
        }
        assert_eq!(
            presets
                .iter()
                .filter(|p| p.driver == Driver::Openai)
                .count(),
            7
        );
        assert_eq!(
            presets
                .iter()
                .filter(|p| p.driver == Driver::Claude)
                .count(),
            5
        );
    }

    #[test]
    fn bundled_preset_details() {
        let by_id = |id: &str| api_presets().iter().find(|p| p.id == id).unwrap();
        for (id, url) in [
            ("openrouter", "https://openrouter.ai/api/v1"),
            ("groq", "https://api.groq.com/openai/v1"),
            (
                "gemini",
                "https://generativelanguage.googleapis.com/v1beta/openai/",
            ),
            ("cerebras", "https://api.cerebras.ai/v1"),
            ("deepseek", "https://api.deepseek.com"),
            ("nvidia", "https://integrate.api.nvidia.com/v1"),
            ("sakura", "https://api.ai.sakura.ad.jp/v1"),
            ("deepseek-anthropic", "https://api.deepseek.com/anthropic"),
            ("zai-anthropic", "https://api.z.ai/api/anthropic"),
            ("kimi-anthropic", "https://api.moonshot.ai/anthropic"),
            ("minimax-anthropic", "https://api.minimax.io/anthropic"),
            ("openrouter-anthropic", "https://openrouter.ai/api"),
        ] {
            assert_eq!(by_id(id).base_url, url, "{id}");
        }
        assert!(!by_id("sakura").models_endpoint);
        assert!(by_id("gemini").note.contains("project"));
        assert!(by_id("nvidia").note.contains("research"));
    }

    #[test]
    fn env_rules() {
        let ok: BTreeMap<_, _> = [("API_TIMEOUT_MS".to_string(), "1".to_string())].into();
        assert!(validate_claude_env(&ok).is_ok());
        let bad: BTreeMap<_, _> = [("NODE_OPTIONS".to_string(), "x".to_string())].into();
        assert!(validate_claude_env(&bad).is_err());
        let nul: BTreeMap<_, _> = [("API_TIMEOUT_MS".to_string(), "a\0b".to_string())].into();
        assert!(validate_claude_env(&nul).is_err());
        let big: BTreeMap<_, _> = [(
            "API_TIMEOUT_MS".to_string(),
            "x".repeat(ENV_VALUE_MAX_BYTES + 1),
        )]
        .into();
        assert!(validate_claude_env(&big).is_err());
    }
}
