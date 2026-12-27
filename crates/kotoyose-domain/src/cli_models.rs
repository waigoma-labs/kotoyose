//! subscription CLI が答えるモデル一覧の解釈と、同梱カタログとの突き合わせ (純粋関数)。
//!
//! プロセスの実行は runtime / server が担い、ここは出力の文字列・JSON だけを受け取る。
//! 一覧を取れた provider では、同梱カタログに載っていても CLI が出さないモデルを
//! 「未対応」と印付けする。取得に失敗した・まだ取っていない場合は何も印付けしない。

use serde::Serialize;
use serde_json::Value;

/// CLI が報告した 1 件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliModel {
    pub id: String,
    pub label: Option<String>,
}

/// 過去に一覧へ現れたモデル。最後に見えた時刻を持つ (メモリ上だけ)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenModel {
    pub id: String,
    pub label: Option<String>,
    /// RFC 3339。
    pub last_seen: String,
}

/// provider ごとの CLI 一覧の取得結果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliListing {
    /// 直近に成功した取得で返ったモデル。
    pub current: Vec<CliModel>,
    /// 一度でも現れたモデルと最後に見えた時刻。`current` を含む。
    pub seen: Vec<SeenModel>,
    /// 直近に成功した時刻 (RFC 3339)。一度も成功していなければ `None`。
    pub fetched_at: Option<String>,
    /// 直近の試行が失敗したときの理由。成功すれば `None`。
    pub error: Option<String>,
}

impl CliListing {
    /// 「一覧に無い = 未対応」と言える状態か。直近の取得が成功しているときだけ。
    pub fn authoritative(&self) -> bool {
        self.fetched_at.is_some() && self.error.is_none()
    }

    /// 現在の一覧が `model` を提供しているか (完全一致、または effort 付きの別名)。
    pub fn offers(&self, provider: &str, model: &str) -> bool {
        always_offered(provider, model)
            || self
                .current
                .iter()
                .any(|listed| listed.id == model || is_effort_variant(model, &listed.id))
    }
}

/// provider (正規名) → 取得結果。
pub type CliListings = std::collections::BTreeMap<String, CliListing>;

/// effort を表す接尾辞。`<id>-<effort>[-fast]` を同じモデルの別名とみなす。
pub const EFFORT_SUFFIXES: [&str; 4] = ["low", "medium", "high", "xhigh"];

/// `id` が `base` に effort (と `-fast`) を付けたものか。完全一致は含めない。
/// 例: `grok-4.7` に対する `grok-4.7-low`、`grok-4.7-high-fast`。
pub fn is_effort_variant(base: &str, id: &str) -> bool {
    let Some(rest) = id
        .strip_prefix(base)
        .and_then(|rest| rest.strip_prefix('-'))
    else {
        return false;
    };
    let effort = rest.strip_suffix("-fast").unwrap_or(rest);
    EFFORT_SUFFIXES.contains(&effort)
}

/// `<id>-<effort>[-fast]` を `(id, effort)` に分ける。effort の接尾辞が無ければ `None`。
pub fn split_effort(id: &str) -> Option<(&str, &str)> {
    let stem = id.strip_suffix("-fast").unwrap_or(id);
    EFFORT_SUFFIXES.iter().find_map(|effort| {
        let base = stem.strip_suffix(effort)?.strip_suffix('-')?;
        (!base.is_empty()).then_some((base, *effort))
    })
}

/// effort 違いの ID を 1 つにまとめた model。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantGroup {
    /// 利用者が選ぶ ID (effort の接尾辞を除いたもの)。
    pub base: String,
    /// 表示名。base 自身が一覧にあればその名前、無ければ接尾辞側の名前から effort の語を除いたもの。
    pub label: Option<String>,
    /// 一覧に現れた effort。`EFFORT_SUFFIXES` の順。
    pub efforts: Vec<String>,
}

/// 表示名から effort の語 (`(High)`、`Low Fast` など) を取り除く。
fn strip_effort_words(label: &str) -> String {
    let trimmed = label.trim();
    if trimmed.ends_with(')')
        && let Some(open) = trimmed.rfind(" (")
    {
        return trimmed[..open].trim_end().to_owned();
    }
    let mut words: Vec<&str> = trimmed.split_whitespace().collect();
    const WORDS: [&str; 6] = ["low", "medium", "high", "xhigh", "extra", "fast"];
    while words
        .last()
        .is_some_and(|word| WORDS.contains(&word.to_ascii_lowercase().as_str()))
    {
        words.pop();
    }
    words.join(" ")
}

/// 一覧のうち、同じ base を共有して effort だけが違う ID を 1 つにまとめる。
/// まとめるのは、base 自身が一覧にある・接尾辞付きが 2 種類以上ある・`known(base)` が真のとき。
/// 接尾辞付きが 1 つだけで base も知られていない ID は、そのままの ID として残す。
pub fn group_variants(models: &[CliModel], known: &dyn Fn(&str) -> bool) -> Vec<VariantGroup> {
    let mut groups: Vec<(String, Vec<(&CliModel, &str)>)> = Vec::new();
    for entry in models {
        if let Some((base, effort)) = split_effort(&entry.id) {
            match groups.iter_mut().find(|(known_base, _)| known_base == base) {
                Some((_, members)) => members.push((entry, effort)),
                None => groups.push((base.to_owned(), vec![(entry, effort)])),
            }
        }
    }
    groups
        .into_iter()
        .filter_map(|(base, members)| {
            let own = models.iter().find(|entry| entry.id == base);
            let efforts: Vec<String> = EFFORT_SUFFIXES
                .iter()
                .filter(|effort| members.iter().any(|(_, found)| found == *effort))
                .map(|effort| (*effort).to_owned())
                .collect();
            let distinct = efforts.len() >= 2;
            (own.is_some() || distinct || known(&base)).then(|| VariantGroup {
                label: own
                    .and_then(|entry| entry.label.clone())
                    .or_else(|| {
                        members
                            .iter()
                            .find_map(|(entry, _)| entry.label.as_deref())
                            .map(strip_effort_words)
                    })
                    .filter(|label| !label.is_empty()),
                base,
                efforts,
            })
        })
        .collect()
}

/// 一覧に無いことを「未対応」の根拠にできる provider か。出力の形式を実機で確かめていない
/// grok は、一覧を足すだけにして、未対応の印付けには使わない。
pub fn marks_unsupported(provider: &str) -> bool {
    provider != "grok"
}

/// 一覧に出ないが CLI が受け付ける固定の指定 (provider 正規名, model)。
const ALWAYS_OFFERED: [(&str, &str); 1] = [("cursor", "auto")];

fn always_offered(provider: &str, model: &str) -> bool {
    ALWAYS_OFFERED
        .iter()
        .any(|(known, id)| *known == provider && *id == model)
}

/// 表示や ID に混ざる不可視文字 (ゼロ幅スペースなど) を取り除く。
pub fn strip_invisible(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !matches!(
                c,
                '\u{200B}'..='\u{200F}' | '\u{2060}' | '\u{FEFF}' | '\u{00AD}' | '\u{202A}'..='\u{202E}'
            )
        })
        .collect()
}

/// ANSI のエスケープ列 (色・カーソル・OSC) を取り除く。
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(next) = chars.next() {
                    if next == '\u{7}' {
                        break;
                    }
                    if next == '\u{1b}' {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// 一覧の前後に付く見出しや案内の行。解釈できなくても失敗とは数えない。
fn is_header(line: &str) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    ["available models", "fetching", "tip:"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

/// 実在しそうな ID か。小文字・数字・`.-_/[]=` だけで、英字か数字を含む。
/// 配信されるバナー (`Loading`、`Warning:`) を ID として拾わないための絞り込み。
fn plausible_id(id: &str) -> bool {
    valid_id(id) && id == id.to_ascii_lowercase() && id.chars().any(|c| c.is_ascii_alphanumeric())
}

/// 行ごとの解釈結果から一覧を作る。見出しを除いた行のうち、ID と読めた行が半分に満たなければ
/// (または 1 つも無ければ) 一覧として信用せず空を返す。
fn parse_lines(output: &str, parse_line: impl Fn(&str) -> Option<CliModel>) -> Vec<CliModel> {
    let clean = strip_ansi(output);
    let lines: Vec<&str> = clean
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !is_header(line))
        .collect();
    let models: Vec<CliModel> = lines
        .iter()
        .filter_map(|line| parse_line(line))
        .filter(|entry| plausible_id(&entry.id))
        .collect();
    if models.is_empty() || models.len() * 2 < lines.len() {
        return Vec::new();
    }
    dedupe(models)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | '[' | ']' | '=')
        })
}

fn model(id: &str, label: &str) -> Option<CliModel> {
    let id = strip_invisible(id).trim().to_owned();
    if !valid_id(&id) {
        return None;
    }
    let label = strip_invisible(label).trim().to_owned();
    Some(CliModel {
        label: (!label.is_empty() && label != id).then_some(label),
        id,
    })
}

/// 同じ id の 2 つ目以降を除く。
pub fn dedupe(models: Vec<CliModel>) -> Vec<CliModel> {
    let mut seen = std::collections::HashSet::new();
    models
        .into_iter()
        .filter(|entry| seen.insert(entry.id.clone()))
        .collect()
}

/// `cursor-agent --list-models`。`<id> - <label>` の行だけを拾い、見出しや Tip 行は捨てる。
/// 既定を示す ` (default)` はラベルから外す。解釈できた行が半分に満たなければ空 (失敗) を返す。
pub fn parse_cursor_list(output: &str) -> Vec<CliModel> {
    parse_lines(output, |line| {
        let (id, label) = line.split_once(" - ")?;
        let label = strip_invisible(label);
        let label = label.trim().trim_end_matches("(default)").trim_end();
        model(id, label)
    })
}

/// `agy models`。`<id>\t<label>` の行だけを拾い、`Fetching available models...` は捨てる。
/// 解釈できた行が半分に満たなければ空 (失敗) を返す。
pub fn parse_tab_list(output: &str) -> Vec<CliModel> {
    parse_lines(output, |line| {
        let (id, label) = line.split_once('\t')?;
        model(id, label)
    })
}

/// codex app-server `model/list` の `result`。`hidden: true` は一覧に出さない。
pub fn parse_codex_models(result: &Value) -> Vec<CliModel> {
    dedupe(
        result["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| item["hidden"] != true)
            .filter_map(|item| {
                let id = item["id"].as_str().or_else(|| item["model"].as_str())?;
                model(id, item["displayName"].as_str().unwrap_or_default())
            })
            .collect(),
    )
}

/// Claude Code の `initialize` 応答の `models`。実体の ID (`resolvedModel`) を使い、
/// 別名 (`opus` など) と `default` は同じモデルの重複なので落とす。
pub fn parse_claude_models(models: &Value) -> Vec<CliModel> {
    dedupe(
        models
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| item["value"] != "default")
            .filter_map(|item| {
                // 実体の ID (resolvedModel) を持たない別名だけの項目は、モデルとして扱わない。
                let id = item["resolvedModel"].as_str()?;
                model(id, item["displayName"].as_str().unwrap_or_default())
            })
            .collect(),
    )
}

/// Console 向けの provider の出どころ。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ListingSource {
    /// 同梱カタログだけ (未取得・失敗)。
    Bundled,
    /// CLI の一覧を取得できている。
    Cli,
}

/// `fetched_at` があれば CLI、無ければ同梱カタログ。
pub fn listing_source(listing: Option<&CliListing>) -> ListingSource {
    match listing {
        Some(listing) if listing.fetched_at.is_some() => ListingSource::Cli,
        _ => ListingSource::Bundled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CURSOR: &str = "Available models\n\ncomposer-2.5 - Composer 2.5 (default)\ngrok-4.7-low - Grok 4.7 Low\ngrok-4.7-low-fast - Grok 4.7 Low Fast\u{200B}\u{200B}\ngrok-4.7-xhigh - Grok 4.7 Extra High\ncursor-grok-4.6-medium - Grok 4.6 Medium\n\nTip: use --model <id> (or /model <id> in interactive mode) to switch. Parameterized models also accept quoted overrides, e.g. --model 'claude-opus-4-8[context=1m,effort=high,fast=false]'.\n";
    const AGY: &str = "Fetching available models...\ngemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\ngemini-pro-orchestrator\tOrchestrator (Carbon)\nclaude-opus-5-5-low\tClaude Opus 5.5 (Low)\n";

    #[test]
    fn cursor_list_skips_headings_tips_and_zero_width_chars() {
        let models = parse_cursor_list(CURSOR);
        let ids: Vec<_> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "composer-2.5",
                "grok-4.7-low",
                "grok-4.7-low-fast",
                "grok-4.7-xhigh",
                "cursor-grok-4.6-medium"
            ]
        );
        assert_eq!(models[0].label.as_deref(), Some("Composer 2.5"));
        assert_eq!(models[2].label.as_deref(), Some("Grok 4.7 Low Fast"));
    }

    #[test]
    fn agy_list_skips_the_fetching_line() {
        let models = parse_tab_list(AGY);
        assert_eq!(models.len(), 3);
        assert_eq!(models[0].id, "gemini-4-hydrogen-high");
        assert_eq!(models[0].label.as_deref(), Some("Gemini 4 Hydrogen (High)"));
    }

    #[test]
    fn banners_and_ansi_colour_do_not_break_or_pollute_the_list() {
        let cursor = "\u{1b}[2mLoading - please wait\u{1b}[0m\nAvailable models\n\n\u{1b}[32mcomposer-2.5 - Composer 2.5 (default)\u{1b}[0m\ngrok-4.7-low - Grok 4.7 Low\n";
        let models = parse_cursor_list(cursor);
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["composer-2.5", "grok-4.7-low"]
        );
        assert_eq!(models[0].label.as_deref(), Some("Composer 2.5"));
        let agy = "Warning:\tcredentials expire soon\nFetching available models...\ngemini-4-neon-high\tGemini 4 Neon (High)\ngemini-4-neon-low\tGemini 4 Neon (Low)\n";
        let models = parse_tab_list(agy);
        assert_eq!(models.len(), 2);
        assert!(models.iter().all(|m| m.id.starts_with("gemini")));
        assert_eq!(strip_ansi("\u{1b}]0;title\u{7}x\u{1b}[1;31my"), "xy");
    }

    #[test]
    fn output_that_is_mostly_unparsable_is_not_a_list() {
        // 見出しを除いた 4 行のうち、ID と読めたのは 1 行だけ。
        let noisy =
            "Loading - please wait\nRetrying - network\nERROR - something broke\nok-model - Fine\n";
        assert!(parse_cursor_list(noisy).is_empty());
        assert!(parse_cursor_list("Loading - please wait\n").is_empty());
        assert!(parse_tab_list("Warning:\tsomething\nError:\tother\n").is_empty());
    }

    #[test]
    fn claude_entries_without_a_resolved_model_are_dropped() {
        let models = json!([
            {"value":"opus","displayName":"Opus"},
            {"value":"sonnet","resolvedModel":"claude-sonnet-5-5","displayName":"Sonnet 5.5"}
        ]);
        let parsed = parse_claude_models(&models);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "claude-sonnet-5-5");
    }

    #[test]
    fn garbage_and_empty_output_yield_nothing() {
        assert!(parse_cursor_list("").is_empty());
        assert!(parse_cursor_list("Error: not logged in\n").is_empty());
        assert!(parse_tab_list("Error: not logged in\n").is_empty());
    }

    #[test]
    fn codex_models_use_ids_and_skip_hidden() {
        let result = json!({"data":[
            {"id":"gpt-6.3-astra","displayName":"GPT-6.3-Astra","hidden":false},
            {"id":"gpt-old","displayName":"Old","hidden":true},
            {"id":"gpt-6.2-sol","displayName":"GPT-6.2-Sol"}
        ],"nextCursor":null});
        let models = parse_codex_models(&result);
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["gpt-6.3-astra", "gpt-6.2-sol"]
        );
        assert!(parse_codex_models(&json!({})).is_empty());
    }

    #[test]
    fn claude_models_use_resolved_ids_without_default_or_duplicates() {
        let models = json!([
            {"value":"default","resolvedModel":"claude-opus-5-5","displayName":"Default (recommended)"},
            {"value":"opus","resolvedModel":"claude-opus-5-5","displayName":"Opus 5.5"},
            {"value":"claude-opus-5-5","resolvedModel":"claude-opus-5-5","displayName":"Opus 5.5"},
            {"value":"sonnet","resolvedModel":"claude-sonnet-5-5","displayName":"Sonnet 5.5"}
        ]);
        let parsed = parse_claude_models(&models);
        assert_eq!(
            parsed.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["claude-opus-5-5", "claude-sonnet-5-5"]
        );
    }

    #[test]
    fn effort_variants_match_with_optional_fast() {
        assert!(is_effort_variant("grok-4.7", "grok-4.7-low"));
        assert!(is_effort_variant("grok-4.7", "grok-4.7-high-fast"));
        assert!(is_effort_variant("grok-4.7", "grok-4.7-xhigh"));
        assert!(!is_effort_variant("grok-4.7", "grok-4.7"));
        assert!(!is_effort_variant("grok-4.7", "grok-4.7-fast"));
        assert!(!is_effort_variant("grok-4.7", "grok-4.70-low"));
        assert!(!is_effort_variant("grok-4.7", "cursor-grok-4.7-low"));
        assert!(!is_effort_variant("grok-4.7", "grok-4.7-turbo"));
    }

    fn m(id: &str, label: &str) -> CliModel {
        CliModel {
            id: id.into(),
            label: Some(label.into()),
        }
    }

    #[test]
    fn split_effort_strips_the_suffix_and_an_optional_fast() {
        assert_eq!(
            split_effort("grok-4.7-high-fast"),
            Some(("grok-4.7", "high"))
        );
        assert_eq!(
            split_effort("claude-opus-5-5-low"),
            Some(("claude-opus-5-5", "low"))
        );
        assert_eq!(
            split_effort("gemini-4-neon-xhigh"),
            Some(("gemini-4-neon", "xhigh"))
        );
        assert_eq!(split_effort("composer-2.5"), None);
        assert_eq!(split_effort("grok-4.7-fast"), None);
        assert_eq!(split_effort("-low"), None);
    }

    #[test]
    fn effort_variants_collapse_to_one_base_with_the_found_efforts() {
        let models = vec![
            m("claude-opus-5-5-low", "Claude Opus 5.5 (Low)"),
            m("claude-opus-5-5-high", "Claude Opus 5.5 (High)"),
            m("gemini-4-neon-medium", "Gemini 4 Neon (Medium)"),
            m("gemini-4-neon-xhigh", "Gemini 4 Neon (XHigh)"),
            m("grok-4.7-low", "Grok 4.7 Low"),
            m("grok-4.7-high-fast", "Grok 4.7 High Fast"),
            m("lonely-high", "Lonely (High)"),
            m("composer-2.5", "Composer 2.5"),
        ];
        let groups = group_variants(&models, &|_| false);
        let by = |base: &str| groups.iter().find(|g| g.base == base).cloned();
        let opus = by("claude-opus-5-5").unwrap();
        assert_eq!(opus.efforts, ["low", "high"]);
        assert_eq!(opus.label.as_deref(), Some("Claude Opus 5.5"));
        assert_eq!(by("gemini-4-neon").unwrap().efforts, ["medium", "xhigh"]);
        assert_eq!(by("grok-4.7").unwrap().label.as_deref(), Some("Grok 4.7"));
        // 1 種類だけで base も知られていない ID はまとめない。知られていればまとめる。
        assert!(by("lonely").is_none());
        let known = group_variants(&models, &|base| base == "lonely");
        assert!(known.iter().any(|g| g.base == "lonely"));
        // base 自身が一覧にあれば、その名前を使う。
        let with_base = group_variants(&[m("x", "X Model"), m("x-low", "X (Low)")], &|_| false);
        assert_eq!(with_base[0].label.as_deref(), Some("X Model"));
    }

    #[test]
    fn grok_never_marks_unsupported() {
        assert!(marks_unsupported("codex"));
        assert!(!marks_unsupported("grok"));
    }

    #[test]
    fn offers_by_exact_id_variant_or_fixed_entry() {
        let listing = CliListing {
            current: parse_cursor_list(CURSOR),
            fetched_at: Some("2026-12-15T00:00:00Z".into()),
            ..Default::default()
        };
        assert!(listing.authoritative());
        assert!(listing.offers("cursor", "composer-2.5"));
        assert!(listing.offers("cursor", "grok-4.7"));
        assert!(listing.offers("cursor", "auto"));
        assert!(!listing.offers("cursor", "gone-model"));
        assert!(!listing.offers("claude", "auto"));
    }

    #[test]
    fn authority_needs_a_success_and_no_later_failure() {
        let mut listing = CliListing::default();
        assert!(!listing.authoritative());
        listing.fetched_at = Some("t".into());
        assert!(listing.authoritative());
        listing.error = Some("CLI timed out".into());
        assert!(!listing.authoritative());
        assert_eq!(listing_source(Some(&listing)), ListingSource::Cli);
        assert_eq!(listing_source(None), ListingSource::Bundled);
    }
}
