//! 1 回呼び出しの用途 (タイトル・承認の判断役) が共有する、伏せと切り詰め。
//!
//! 伏せてから切る (切り口に秘密の一部が残らない)。切った印は戻り値で返し、呼び出し側が扱う。
use kotoyose_runtime::redact::redact;
use regex::Regex;
use std::sync::LazyLock;

pub(crate) const REDACTED: &str = "[REDACTED]";

/// 秘密を示すキーの語。
const KEYWORD: &str = r"(?:password|passwd|secret|token|api[_-]?key)";
/// キーの語の前後に付く識別子の文字 (`DB_PASSWORD`・`client_secret`・`access_token` など)。
/// 日本語などは含めない (隣の語を巻き込まない)。
const AROUND: &str = r"[A-Za-z0-9_.-]*";
/// 引用符付きの値。値の中のエスケープされた引用符 (`\"`) を越えて最後まで取る。
const DOUBLE_QUOTED: &str = r#""(?:[^"\\\n]|\\.)*""#;
const SINGLE_QUOTED: &str = r"'(?:[^'\\\n]|\\.)*'";

static JSON_ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"(?i)"[^"\n]*{KEYWORD}[^"\n]*"\s*:\s*(?:{DOUBLE_QUOTED}|[^\s,}}\]"]+)"#
    ))
    .expect("json assignment pattern")
});
static QUOTED_ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"(?i){AROUND}{KEYWORD}{AROUND}\s*[:=]\s*(?:{DOUBLE_QUOTED}|{SINGLE_QUOTED})"#
    ))
    .expect("quoted assignment pattern")
});
static BARE_ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"(?i){AROUND}{KEYWORD}{AROUND}\s*[:=]\s*[^\s"']+"#
    ))
    .expect("bare assignment pattern")
});

/// `password=…` などの代入の形を伏せる。キーの語の前後に識別子の文字があってもよい
/// (`DB_PASSWORD=…`・`"access_token": "…"`)。引用符付きの値を先に処理し、
/// `password: "a b c"` の `"a` だけを伏せて残りを漏らさない。
pub(crate) fn redact_assignments(text: &str) -> String {
    let text = JSON_ASSIGNMENT.replace_all(text, REDACTED);
    let text = QUOTED_ASSIGNMENT.replace_all(&text, REDACTED);
    BARE_ASSIGNMENT.replace_all(&text, REDACTED).into_owned()
}

/// 既知の秘密・token の形・PEM・Bearer・`KEY=値` / JSON の形を伏せ、前後の空白を落とす。長さは切らない。
pub(crate) fn redact_text(text: &str, secrets: &[String]) -> String {
    redact_assignments(&redact(text, secrets)).trim().to_owned()
}

/// `max` 文字 (Unicode のスカラー値) に切る。切ったら `…` を付け、切ったかを返す。
pub(crate) fn clip(text: &str, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((end, _)) => (format!("{}…", &text[..end]), true),
        None => (text.to_owned(), false),
    }
}
