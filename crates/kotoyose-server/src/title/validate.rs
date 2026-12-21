//! タイトルの出力の検証 (計画 2.4)。秘密の検査は部品 (`oneshot`) の責務で、ここには届かない。
use super::input::is_japanese_char;
use crate::oneshot::Verdict;
use std::sync::atomic::{AtomicBool, Ordering};

/// これを超える出力は、指示に従っていないので落とす。
const REJECT_OVER: usize = 120;
/// これを超えたら切って `…` を付ける。
const CUT_AT: usize = 60;
const LANGUAGE_HINT: &str = "Write the title in Japanese.";

const QUOTES: &[char] = &['"', '\'', '`', '「', '」', '『', '』', '“', '”', '‘', '’'];
const TRAILING_PUNCTUATION: &[char] = &['。', '.', '!', '！', '?', '？'];
const REFUSALS: &[&str] = &["i'm sorry", "i can't", "申し訳", "できません"];

/// タイトル用の `validate`。`japanese` は最初の依頼が日本語の会話か。
/// 言語が合わなければ 1 回だけ `Retry` し、2 回目は `language` で落とす。
pub(crate) struct TitleValidator {
    japanese: bool,
    retried: AtomicBool,
}

impl TitleValidator {
    pub(crate) fn new(japanese: bool) -> Self {
        Self {
            japanese,
            retried: AtomicBool::new(false),
        }
    }

    pub(crate) fn validate(&self, output: &str) -> Verdict<String> {
        // 部品は集めた全文を渡す。先頭の非空行だけを使う。
        let Some(line) = output.lines().map(str::trim).find(|line| !line.is_empty()) else {
            return Verdict::Reject("empty");
        };
        let title = collapse(&strip_decoration(line));
        let title = title.trim_end_matches(TRAILING_PUNCTUATION).trim_end();
        let length = title.chars().count();
        if length == 0 {
            return Verdict::Reject("empty");
        }
        if length > REJECT_OVER {
            return Verdict::Reject("too_long");
        }
        let title = match title.char_indices().nth(CUT_AT) {
            Some((end, _)) => format!("{}…", title[..end].trim_end()),
            None => title.to_owned(),
        };
        if is_refusal(&title) {
            return Verdict::Reject("refusal");
        }
        if self.japanese && !title.chars().any(is_japanese_char) {
            if self.retried.swap(true, Ordering::Relaxed) {
                return Verdict::Reject("language");
            }
            return Verdict::Retry(LANGUAGE_HINT.to_owned());
        }
        Verdict::Accept(title)
    }
}

/// 先頭の `Title:` / `タイトル:`、先頭の `#` `*` `-`、前後の引用符・バッククォート・「」『』を外す。
fn strip_decoration(line: &str) -> String {
    let mut text = line.trim().to_owned();
    loop {
        let before = text.clone();
        text = text
            .trim_start_matches(|c: char| matches!(c, '#' | '*' | '-') || c.is_whitespace())
            .to_owned();
        text = strip_label(&text).to_owned();
        text = text
            .trim_matches(|c: char| QUOTES.contains(&c) || c == '*' || c.is_whitespace())
            .to_owned();
        if text == before {
            return text;
        }
    }
}

fn strip_label(text: &str) -> &str {
    for label in ["title", "タイトル"] {
        let head: String = text.chars().take(label.chars().count()).collect();
        if head.to_lowercase() == label {
            let rest = &text[head.len()..];
            if let Some(rest) = rest
                .trim_start()
                .strip_prefix(':')
                .or_else(|| rest.trim_start().strip_prefix('：'))
            {
                return rest;
            }
        }
    }
    text
}

/// 連続する空白と制御文字を 1 つの空白にする。
fn collapse(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_refusal(title: &str) -> bool {
    let lower = title.to_lowercase().replace('’', "'");
    REFUSALS.iter().any(|refusal| lower.starts_with(refusal))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(output: &str) -> Verdict<String> {
        TitleValidator::new(false).validate(output)
    }

    fn accepted(output: &str) -> String {
        match run(output) {
            Verdict::Accept(title) => title,
            other => panic!("{output:?} -> {other:?}"),
        }
    }

    #[test]
    fn a_plain_title_is_accepted() {
        assert_eq!(accepted("Axum auth middleware"), "Axum auth middleware");
    }

    #[test]
    fn only_the_first_non_empty_line_is_used() {
        assert_eq!(accepted("\n\n  First line  \nSecond line"), "First line");
    }

    #[test]
    fn decoration_is_removed() {
        for (output, expected) in [
            ("Title: Fix the build", "Fix the build"),
            ("title：Fix the build", "Fix the build"),
            ("タイトル: ビルドの修正", "ビルドの修正"),
            ("# Fix the build", "Fix the build"),
            ("**Fix the build**", "Fix the build"),
            ("- Fix the build", "Fix the build"),
            ("\"Fix the build\"", "Fix the build"),
            ("`Fix the build`", "Fix the build"),
            ("「ビルドの修正」", "ビルドの修正"),
            ("『ビルドの修正』", "ビルドの修正"),
            ("## **Title: \"Fix the build\"**", "Fix the build"),
        ] {
            assert_eq!(accepted(output), expected, "{output}");
        }
    }

    #[test]
    fn trailing_punctuation_is_removed() {
        for output in [
            "Fix the build.",
            "Fix the build!",
            "Fix the build?",
            "Fix the build。",
            "Fix the build！？",
        ] {
            assert_eq!(accepted(output), "Fix the build", "{output}");
        }
    }

    #[test]
    fn whitespace_and_control_characters_collapse_to_one_space() {
        assert_eq!(accepted("Fix \t the\u{7}  build"), "Fix the build");
    }

    #[test]
    fn nothing_left_is_rejected_as_empty() {
        for output in ["", "   \n  ", "\"\"", "Title:", "。"] {
            assert_eq!(run(output), Verdict::Reject("empty"), "{output:?}");
        }
    }

    #[test]
    fn over_120_characters_is_rejected_before_any_cut() {
        assert_eq!(run(&"a".repeat(121)), Verdict::Reject("too_long"));
        // 末尾の句点を外した後の長さで判定する。
        assert_eq!(
            accepted(&format!("{}.", "a".repeat(120))).chars().count(),
            61
        );
    }

    #[test]
    fn over_60_and_up_to_120_is_cut_with_an_ellipsis() {
        let title = accepted(&"a".repeat(61));
        assert_eq!(title, format!("{}…", "a".repeat(60)));
        let title = accepted(&"あ".repeat(120));
        assert_eq!(title.chars().count(), 61);
        assert!(title.ends_with('…'));
        assert_eq!(accepted(&"a".repeat(60)), "a".repeat(60));
    }

    #[test]
    fn a_refusal_is_rejected() {
        for output in [
            "I'm sorry, but I can't help",
            "I’m sorry about that",
            "I can't do this",
            "i can't",
            "申し訳ありません",
            "できません",
        ] {
            assert_eq!(run(output), Verdict::Reject("refusal"), "{output}");
        }
        // 先頭が違えば普通の題。
        assert_eq!(accepted("Why I can't sleep"), "Why I can't sleep");
    }

    #[test]
    fn a_title_that_looks_like_a_normal_phrase_with_a_colon_inside_is_kept() {
        assert_eq!(
            accepted("OAuth token: refresh flow"),
            "OAuth token: refresh flow"
        );
    }

    #[test]
    fn a_japanese_conversation_retries_once_when_the_title_has_no_japanese() {
        let validator = TitleValidator::new(true);
        assert_eq!(
            validator.validate("Axum auth middleware"),
            Verdict::Retry("Write the title in Japanese.".into())
        );
        assert_eq!(
            validator.validate("Axum auth middleware"),
            Verdict::Reject("language")
        );
    }

    #[test]
    fn a_japanese_conversation_accepts_kana_or_kanji_titles() {
        for title in [
            "axum 認証ミドルウェア",
            "ミドルウェア",
            "認証 flow",
            "こんにちは axum",
        ] {
            assert_eq!(
                TitleValidator::new(true).validate(title),
                Verdict::Accept(title.to_owned()),
                "{title}"
            );
        }
    }

    #[test]
    fn the_retry_is_followed_by_an_accepted_japanese_title() {
        let validator = TitleValidator::new(true);
        assert!(matches!(
            validator.validate("English only"),
            Verdict::Retry(_)
        ));
        assert_eq!(
            validator.validate("認証ミドルウェア"),
            Verdict::Accept("認証ミドルウェア".into())
        );
    }

    #[test]
    fn other_languages_are_not_checked() {
        assert_eq!(accepted("Ein deutscher Titel"), "Ein deutscher Titel");
    }
}
