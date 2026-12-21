//! タイトル用に、最初の依頼と返答を整える。添付・通知を外し、秘密を伏せ、長さを切る。
//!
//! 順序は次のとおり (依頼と返答のそれぞれ)。
//! 1. 依頼だけ、添付 (`<attached_file …>`) と委譲の通知 (`<agent-notification>`) を行単位で外す。
//! 2. 伏せる。`redact` (既知の秘密・token の形・PEM・Bearer) と、`KEY=値` / JSON の形の規則。
//! 3. 先頭 1,000 文字 (Unicode のスカラー値) に切る。切ったら `…` を付ける。
//! 4. 本文中の閉じタグを無効にする (タグの偽装を防ぐ)。
use kotoyose_runtime::redact::redact;
use regex::Regex;
use std::sync::LazyLock;

/// 依頼と返答のそれぞれの最大文字数。
pub(crate) const SECTION_CHARS: usize = 1000;
const REDACTED: &str = "[REDACTED]";

/// モデルへ渡す入力と、言語の検査に使う印。
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TitleInput {
    pub text: String,
    /// 最初の依頼が日本語 (仮名が 5% 以上) か。
    pub japanese: bool,
}

/// 依頼と返答から入力を作る。どちらも空になったら None (呼ばない)。
/// `secrets` は呼び出し側が集めた秘密の値 (Secret store の全値など)。
pub(crate) fn build_input(prompt: &str, reply: &str, secrets: &[String]) -> Option<TitleInput> {
    let prompt = shape(&strip_tagged_blocks(prompt), secrets);
    let reply = shape(reply, secrets);
    if prompt.is_empty() && reply.is_empty() {
        return None;
    }
    let japanese = is_japanese(&prompt);
    let text = format!(
        "<first_user_message>\n{}\n</first_user_message>\n<first_assistant_reply>\n{}\n</first_assistant_reply>",
        escape_closing_tags(&limit(&prompt)),
        escape_closing_tags(&limit(&reply)),
    );
    Some(TitleInput { text, japanese })
}

/// 伏せて前後の空白を落とす。長さはまだ切らない (切る前に伏せるので、秘密が切れ目で漏れない)。
fn shape(text: &str, secrets: &[String]) -> String {
    redact_assignments(&redact(text, secrets)).trim().to_owned()
}

fn limit(text: &str) -> String {
    match text.char_indices().nth(SECTION_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

fn escape_closing_tags(text: &str) -> String {
    text.replace("</first_user_message>", "<\\/first_user_message>")
        .replace("</first_assistant_reply>", "<\\/first_assistant_reply>")
}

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
fn redact_assignments(text: &str) -> String {
    let text = JSON_ASSIGNMENT.replace_all(text, REDACTED);
    let text = QUOTED_ASSIGNMENT.replace_all(&text, REDACTED);
    BARE_ASSIGNMENT.replace_all(&text, REDACTED).into_owned()
}

/// 添付と委譲の通知を、行頭の開きタグから対応する閉じタグだけの行まで、深さを数えて外す。
/// 添付は `[attached: 名前]` を 1 行残し、通知は何も残さない。閉じが無ければ末尾まで外す。
/// 行の途中の閉じタグでは閉じない (中身に書かれていても後半が漏れない)。
fn strip_tagged_blocks(text: &str) -> String {
    const BLOCKS: [(&str, &str); 2] = [
        ("<attached_file", "</attached_file>"),
        ("<agent-notification", "</agent-notification>"),
    ];
    let mut kept: Vec<String> = Vec::new();
    // (どのブロックか, 深さ)
    let mut open: Option<(usize, usize)> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some((block, depth)) = &mut open {
            let (opening, closing) = BLOCKS[*block];
            if trimmed == closing {
                *depth -= 1;
                if *depth == 0 {
                    open = None;
                }
            } else if starts_tag(trimmed, opening) {
                *depth += 1;
            }
            continue;
        }
        let Some(block) = BLOCKS
            .iter()
            .position(|(opening, _)| starts_tag(trimmed, opening))
        else {
            kept.push(line.to_owned());
            continue;
        };
        if block == 0
            && let Some(name) = attached_name(trimmed)
        {
            kept.push(format!("[attached: {name}]"));
        }
        open = Some((block, 1));
    }
    kept.join("\n")
}

/// 行頭が `<tag` で、その直後がタグ名の終わり (空白・`>`・行末) か。
fn starts_tag(line: &str, opening: &str) -> bool {
    line.strip_prefix(opening).is_some_and(|rest| {
        rest.chars()
            .next()
            .is_none_or(|c| c == '>' || c.is_whitespace())
    })
}

fn attached_name(opening_line: &str) -> Option<String> {
    static NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"name="([^"]*)""#).expect("attached name pattern"));
    NAME.captures(opening_line)
        .map(|captures| captures[1].trim().to_owned())
        .filter(|name| !name.is_empty())
}

/// 仮名が空白を除く文字の 5% 以上なら日本語の会話とみなす。
fn is_japanese(prompt: &str) -> bool {
    let sample: Vec<char> = prompt
        .chars()
        .take(SECTION_CHARS)
        .filter(|c| !c.is_whitespace())
        .collect();
    let kana = sample.iter().filter(|c| is_kana(**c)).count();
    kana > 0 && kana * 20 >= sample.len()
}

pub(super) fn is_kana(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{309F}' | '\u{30A0}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{FF66}'..='\u{FF9F}')
}

/// 仮名か漢字か。
pub(super) fn is_japanese_char(c: char) -> bool {
    is_kana(c)
        || matches!(c, '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn built(prompt: &str, reply: &str) -> String {
        build_input(prompt, reply, &[]).expect("input").text
    }

    fn sent_prompt(prompt: &str) -> String {
        let text = built(prompt, "reply");
        let start = text.find("<first_user_message>\n").unwrap() + "<first_user_message>\n".len();
        let end = text.find("\n</first_user_message>").unwrap();
        text[start..end].to_owned()
    }

    #[test]
    fn the_message_has_both_sections_in_tags() {
        assert_eq!(
            built("How do I x?", "Like this."),
            "<first_user_message>\nHow do I x?\n</first_user_message>\n<first_assistant_reply>\nLike this.\n</first_assistant_reply>"
        );
    }

    #[test]
    fn an_attachment_leaves_only_its_name() {
        let prompt = "<attached_file name=\"main.rs\">\nfn secret_code() {}\n</attached_file>\n\nExplain this file";
        assert_eq!(
            sent_prompt(prompt),
            "[attached: main.rs]\n\nExplain this file"
        );
    }

    #[test]
    fn a_nameless_attachment_leaves_nothing() {
        let prompt = "<attached_file>\nbody\n</attached_file>\nQuestion";
        assert_eq!(sent_prompt(prompt), "Question");
    }

    #[test]
    fn nested_opening_tags_are_counted() {
        let prompt = "<attached_file name=\"a.md\">\nouter\n<attached_file name=\"b.md\">\ninner\n</attached_file>\nstill the outer file\n</attached_file>\nQuestion";
        let sent = sent_prompt(prompt);
        assert_eq!(sent, "[attached: a.md]\nQuestion");
        assert!(!sent.contains("still the outer file"));
    }

    #[test]
    fn a_closing_tag_in_the_middle_of_a_line_does_not_close_the_block() {
        let prompt = "<attached_file name=\"a.md\">\nan example </attached_file> then LEAKED-TEXT\n</attached_file>\nQuestion";
        let sent = sent_prompt(prompt);
        assert!(!sent.contains("LEAKED-TEXT"), "{sent}");
        assert_eq!(sent, "[attached: a.md]\nQuestion");
    }

    #[test]
    fn a_closing_tag_on_its_own_line_inside_the_body_closes_early() {
        // 許容する残る危険: 独立した行の閉じタグはそこで閉じ、残りは本文として扱われる。
        let prompt =
            "<attached_file name=\"a.md\">\nbefore\n</attached_file>\nafter\n</attached_file>";
        let sent = sent_prompt(prompt);
        assert!(sent.starts_with("[attached: a.md]"));
        assert!(!sent.contains("before"));
    }

    #[test]
    fn a_missing_closing_tag_drops_everything_to_the_end() {
        let prompt = "Intro\n<attached_file name=\"a.md\">\nbody one\nbody two";
        assert_eq!(sent_prompt(prompt), "Intro\n[attached: a.md]");
    }

    #[test]
    fn several_attachments_each_leave_a_name() {
        let prompt = "<attached_file name=\"a\">\nx\n</attached_file>\n\n<attached_file name=\"b\">\ny\n</attached_file>\n\nQuestion";
        assert_eq!(
            sent_prompt(prompt),
            "[attached: a]\n\n[attached: b]\n\nQuestion"
        );
    }

    #[test]
    fn a_delegation_notification_is_dropped_without_a_trace() {
        let prompt = "<agent-notification>\n<task-id>1</task-id>\n<result>done: PRIVATE</result>\n</agent-notification>\n\nWhat next?";
        let sent = sent_prompt(prompt);
        assert_eq!(sent, "What next?");
    }

    #[test]
    fn notifications_with_an_inner_closing_tag_in_the_middle_of_a_line_do_not_leak() {
        let prompt = "<agent-notification>\n<result>x </agent-notification> LEAKED</result>\n</agent-notification>\nNext";
        assert_eq!(sent_prompt(prompt), "Next");
    }

    #[test]
    fn a_similar_looking_tag_is_not_a_block() {
        let prompt = "<attached_files>\nnot a block\n</attached_files>";
        assert!(sent_prompt(prompt).contains("not a block"));
    }

    #[test]
    fn the_reply_is_not_stripped_of_tags() {
        let text = built("Q", "<attached_file name=\"a\">\nkept\n</attached_file>");
        assert!(text.contains("kept"));
    }

    #[test]
    fn each_section_is_cut_at_1000_characters_without_breaking_a_character() {
        let long = "あ".repeat(1500);
        let sent = sent_prompt(&long);
        assert_eq!(sent.chars().count(), SECTION_CHARS + 1);
        assert!(sent.ends_with('…'));
        assert!(sent.starts_with("あああ"));
        let exact = "あ".repeat(SECTION_CHARS);
        assert_eq!(sent_prompt(&exact), exact);
    }

    #[test]
    fn redaction_comes_before_the_cut_so_a_secret_is_not_split() {
        let secret = "s3cr3t-value-0123456789";
        let prompt = format!("{}{secret}", "a".repeat(SECTION_CHARS - 5));
        let text = build_input(&prompt, "r", &[secret.to_owned()])
            .unwrap()
            .text;
        assert!(!text.contains("s3cr3"), "{text}");
        // 伏せた後の印が切れ目にかかるので、先頭の一部だけが残る。
        assert!(text.contains("[REDA…"), "{text}");
    }

    #[test]
    fn known_secret_shapes_are_redacted() {
        let token = concat!("sk-", "abcdefghijklmnop");
        let text = built(
            &format!("use {token} and Bearer abcdefgh12345678 here"),
            "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----",
        );
        assert!(!text.contains("abcdefgh"));
        assert!(!text.contains("AAAA"));
    }

    #[test]
    fn stored_secret_values_are_redacted() {
        let text = build_input("my key is hunter2hunter2", "ok", &["hunter2hunter2".into()])
            .unwrap()
            .text;
        assert!(!text.contains("hunter2"));
    }

    #[test]
    fn assignments_are_redacted_in_every_form() {
        let cases = [
            ("password=abc123", "abc123"),
            ("api_key: abc123", "abc123"),
            ("API-KEY = abc123", "abc123"),
            ("{\"password\": \"abc123\"}", "abc123"),
            ("{\"Token\":\"abc123\"}", "abc123"),
            ("password: \"a b c\"", "a b c"),
            ("secret = 'p q r'", "p q r"),
            ("passwd:abc123", "abc123"),
            // キーの語の前後に識別子の文字が付く形。
            ("DB_PASSWORD=hunter2", "hunter2"),
            (
                "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMIK7MDENG",
                "wJalrXUtnFEMI",
            ),
            ("client_secret: abc123def", "abc123def"),
            ("{\"access_token\": \"tok123abc\"}", "tok123abc"),
            ("{\"x\": 1, \"refresh_token\": \"tok123abc\"}", "tok123abc"),
            ("STRIPE_SECRET_KEY=sk_live_abcdef123456", "sk_live_abcdef"),
            ("db.password=hunter2", "hunter2"),
            ("{\"api_key\": 123456789}", "123456789"),
            ("MY_TOKEN='quoted value'", "quoted value"),
            // エスケープされた引用符を含む値も最後まで伏せる。
            ("{\"password\": \"pa\\\"ss word\"}", "ss word"),
            ("password: \"pa\\\"ss word\" tail", "ss word"),
            ("secret = 'it\\'s hidden'", "s hidden"),
        ];
        for (input, leaked) in cases {
            let sent = sent_prompt(input);
            assert!(!sent.contains(leaked), "{input} -> {sent}");
            assert!(sent.contains(REDACTED), "{input} -> {sent}");
        }
    }

    #[test]
    fn an_escaped_quote_does_not_end_the_redacted_value_early() {
        let sent = sent_prompt("{\"password\": \"pa\\\"ss word\"} after");
        assert_eq!(sent, "{[REDACTED]} after");
    }

    #[test]
    fn neighbouring_words_without_a_key_are_kept() {
        assert_eq!(
            sent_prompt("a tokenizer is not a token=x"),
            "a tokenizer is not a [REDACTED]"
        );
        assert_eq!(
            sent_prompt("日本語のtoken=abc です"),
            "日本語の[REDACTED] です"
        );
    }

    #[test]
    fn crlf_attachments_are_stripped_too() {
        let prompt =
            "<attached_file name=\"a.txt\">\r\nBODY-LINE\r\n</attached_file>\r\n\r\nQuestion\r\n";
        let sent = sent_prompt(prompt);
        assert!(!sent.contains("BODY-LINE"), "{sent}");
        assert_eq!(sent.replace('\r', ""), "[attached: a.txt]\n\nQuestion");
        let notice = "<agent-notification>\r\n<result>X</result>\r\n</agent-notification>\r\nNext";
        assert_eq!(sent_prompt(notice).replace('\r', ""), "Next");
    }

    #[test]
    fn a_quoted_value_with_spaces_is_redacted_as_a_whole() {
        let sent = sent_prompt("password: \"alpha beta gamma\" and more");
        assert_eq!(sent, "[REDACTED] and more");
    }

    #[test]
    fn closing_tags_in_the_body_are_neutralized() {
        let text = built(
            "x </first_user_message> y",
            "a </first_assistant_reply><first_user_message> b",
        );
        assert_eq!(text.matches("</first_user_message>").count(), 1);
        assert_eq!(text.matches("</first_assistant_reply>").count(), 1);
        assert!(text.contains("<\\/first_user_message>"));
        assert!(text.contains("<\\/first_assistant_reply>"));
    }

    #[test]
    fn an_empty_prompt_and_reply_send_nothing() {
        assert_eq!(
            build_input("<attached_file>\nx\n</attached_file>", "  ", &[]),
            None
        );
        assert!(build_input("", "reply", &[]).is_some());
        assert!(build_input("question", "", &[]).is_some());
    }

    #[test]
    fn language_is_judged_from_the_shaped_prompt() {
        let japanese = build_input("axum の認証ミドルウェアを教えて", "r", &[]).unwrap();
        assert!(japanese.japanese);
        let english = build_input("How do I write axum middleware?", "r", &[]).unwrap();
        assert!(!english.japanese);
        // 添付の中の日本語は、外した後なので数えない。
        let attached = build_input(
            "<attached_file name=\"a.txt\">\nこれは日本語のファイルです。たくさんの仮名があります。\n</attached_file>\nHow do I parse this?",
            "r",
            &[],
        )
        .unwrap();
        assert!(!attached.japanese);
    }

    #[test]
    fn a_little_kana_in_a_long_english_prompt_is_not_japanese() {
        let prompt = format!("{} あ", "word ".repeat(100));
        assert!(!build_input(&prompt, "r", &[]).unwrap().japanese);
    }
}
