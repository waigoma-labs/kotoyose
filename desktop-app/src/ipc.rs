//! ページ (窓の中の Console) から exe への `window.ipc.postMessage` の受け口。
//!
//! 受け付けるメッセージは固定の型だけで、大きさと文字列の長さに上限がある。ページの出どころ (URI) の確認は
//! [`authorize`] が行う。未知のフィールドは拒否する。
//!
//! 契約 (Console 側の実装は T2):
//!
//! ```json
//! {"type":"attention","counts":{"approvals":1,"questions":0,"unread":3,"total":4},"new_items":1}
//! {"type":"notify","kind":"approval","title":"Approval needed","body":"","conversation_key":"...",
//!  "conversation_title":"...","tag":"..."}
//! {"type":"set_console_url","url":"https://..."}        // 入力画面だけ
//! {"type":"set_autostart","enabled":true}               // 入力画面だけ
//! {"type":"open_setup"}                                  // Console から入力画面へ戻る (短いキー)
//! {"type":"open_child"}                                  // Console から Child の設定画面へ切り替える
//! {"type":"open_console"}                                // Child の設定画面から Console へ戻る
//! {"type":"place_file_cancel","id":"<uuid>"}             // ファイルの複写をやめる (`place`)
//! {"type":"update_idle","check":3}                       // 更新の問い合わせに「失うものは無い」と答える (`update`)
//! {"type":"update_restart"}                              // 知らせの Restart を押した
//! ```
//!
//! `notify` の本文には会話の内容を入れない (Console が汎用の文言を渡す)。トーストに出るのは、種類ごとの固定の文言と
//! `conversation_title` だけ (`toast`)。

use serde::Deserialize;

use crate::{child::ChildPage, console_url::ConsoleUrl};

/// メッセージ全体の上限 (byte)。
pub const MAX_MESSAGE_BYTES: usize = 4096;
const MAX_TITLE: usize = 120;
const MAX_BODY: usize = 240;
const MAX_KEY: usize = 512;
const MAX_TAG: usize = 128;
const MAX_COUNT: u32 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counts {
    pub approvals: u32,
    pub questions: u32,
    pub unread: u32,
    pub total: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyKind {
    Approval,
    Question,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Message {
    Attention {
        counts: Counts,
        /// 前回から増えた項目の数。点滅の判断に使う。
        #[serde(default)]
        new_items: u32,
    },
    Notify {
        kind: NotifyKind,
        title: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        conversation_key: Option<String>,
        #[serde(default)]
        tag: Option<String>,
        /// 会話のタイトル。
        #[serde(default)]
        conversation_title: Option<String>,
    },
    SetConsoleUrl {
        url: String,
    },
    /// Windows のサインイン時に開くかどうか。
    SetAutostart {
        enabled: bool,
    },
    /// 短いキー (Ctrl+Shift+,) から入力画面を開く。Console が窓の中で押されたキーを知らせる。
    OpenSetup {},
    /// 同じ機械の Child の設定画面へ切り替える。Child が動いていなければ起動する。
    OpenChild {},
    /// Child の設定画面から、離れたときの Console の画面へ戻る。
    OpenConsole {},
    /// ファイルの複写をやめる。始める側は文字列でなくオブジェクトのメッセージで届く (`place`)。
    PlaceFileCancel {
        id: String,
    },
    /// 新しい版があるときの問い合わせ `check` に、ページが「失うものは無い」と答えた。
    UpdateIdle {
        check: u64,
    },
    /// 利用者が知らせの Restart を押した (失うものがあれば、ページが確かめたあと)。
    UpdateRestart {},
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum IpcError {
    #[error("message is too large")]
    TooLarge,
    #[error("message is not valid")]
    Malformed,
    #[error("a field is out of range")]
    OutOfRange,
}

/// 受け取った文字列を検証して [`Message`] にする。表示用の文字列は制御文字を除き、長さを切り詰める。
pub fn parse(body: &str) -> Result<Message, IpcError> {
    if body.len() > MAX_MESSAGE_BYTES {
        return Err(IpcError::TooLarge);
    }
    let mut message: Message = serde_json::from_str(body).map_err(|_| IpcError::Malformed)?;
    match &mut message {
        Message::Attention { counts, new_items } => {
            if [
                counts.approvals,
                counts.questions,
                counts.unread,
                counts.total,
                *new_items,
            ]
            .iter()
            .any(|value| *value > MAX_COUNT)
            {
                return Err(IpcError::OutOfRange);
            }
        }
        Message::Notify {
            title,
            body,
            conversation_key,
            tag,
            conversation_title,
            ..
        } => {
            *title = clean(title, MAX_TITLE);
            *conversation_title = conversation_title
                .take()
                .map(|value| clean(&value, MAX_TITLE))
                .filter(|value| !value.is_empty());
            *body = clean(body, MAX_BODY);
            if title.is_empty() {
                return Err(IpcError::OutOfRange);
            }
            for (field, limit) in [(conversation_key, MAX_KEY), (tag, MAX_TAG)] {
                if let Some(value) = field
                    && (value.len() > limit || value.chars().any(char::is_control))
                {
                    return Err(IpcError::OutOfRange);
                }
            }
        }
        Message::SetConsoleUrl { url } => {
            if url.len() > MAX_KEY {
                return Err(IpcError::OutOfRange);
            }
        }
        Message::PlaceFileCancel { id } => {
            if !crate::place::is_file_id(id) {
                return Err(IpcError::OutOfRange);
            }
        }
        Message::SetAutostart { .. }
        | Message::OpenSetup {}
        | Message::OpenChild {}
        | Message::OpenConsole {}
        | Message::UpdateIdle { .. }
        | Message::UpdateRestart {} => {}
    }
    Ok(message)
}

fn clean(value: &str, limit: usize) -> String {
    value
        .chars()
        .filter(|ch| !ch.is_control())
        .take(limit)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// 窓がいま何を表示しているか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// 初回の入力画面 (アプリ内蔵の HTML)。ほかのページは読み込まない。
    Setup,
    Console(ConsoleUrl),
    /// 同じ機械の Child の設定画面。戻り先の Console を持つ。
    Child {
        page: ChildPage,
        console: ConsoleUrl,
        /// 離れたときの Console の場所。
        back: String,
    },
}

impl Mode {
    /// 設定されている Console。入力画面の間は無い。
    pub fn console(&self) -> Option<&ConsoleUrl> {
        match self {
            Self::Setup => None,
            Self::Console(console) | Self::Child { console, .. } => Some(console),
        }
    }
}

/// 送り元のページを受け付けてよいか。本文を読む前に確かめる。
///
/// - Console: origin の `/admin` の下のページだけ。
/// - 入力画面: 内蔵の HTML (`NavigateToString` は `data:text/html...`、origin は `null`、空白のページは
///   `about:blank`) だけ。http(s) のページは受け付けない。実際の URI は実機で確かめる (T5a)。
pub fn accepts_origin(mode: &Mode, page_uri: &str) -> bool {
    match mode {
        Mode::Setup => {
            matches!(page_uri, "null" | "about:blank") || page_uri.starts_with("data:text/html")
        }
        Mode::Console(console) => console.is_console_page(page_uri),
        Mode::Child { page, .. } => page.is_page(page_uri),
    }
}

/// メッセージを受け付けてよいか (送り元の確認も含む)。
///
/// - 入力画面: `set_console_url` と `set_autostart` だけ。
/// - Console: `attention`、`notify`、`open_setup`、`open_child`、`place_file_cancel`、`update_idle`、
///   `update_restart` だけ。
/// - Child の設定画面: `open_console` だけ。
pub fn authorize(mode: &Mode, page_uri: &str, message: &Message) -> bool {
    accepts_origin(mode, page_uri)
        && matches!(
            (mode, message),
            (
                Mode::Setup,
                Message::SetConsoleUrl { .. } | Message::SetAutostart { .. }
            ) | (
                Mode::Console(_),
                Message::Attention { .. }
                    | Message::Notify { .. }
                    | Message::OpenSetup {}
                    | Message::OpenChild {}
                    | Message::PlaceFileCancel { .. }
                    | Message::UpdateIdle { .. }
                    | Message::UpdateRestart {}
            ) | (Mode::Child { .. }, Message::OpenConsole {})
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn console_mode() -> Mode {
        Mode::Console(ConsoleUrl::parse("https://harness.example.com").unwrap())
    }

    const PAGE: &str = "https://harness.example.com/admin/ui#/chat";

    #[test]
    fn parses_attention_and_defaults_new_items() {
        let message = parse(
            r#"{"type":"attention","counts":{"approvals":1,"questions":2,"unread":3,"total":6}}"#,
        )
        .unwrap();
        assert_eq!(
            message,
            Message::Attention {
                counts: Counts {
                    approvals: 1,
                    questions: 2,
                    unread: 3,
                    total: 6
                },
                new_items: 0,
            }
        );
    }

    #[test]
    fn rejects_unknown_types_and_fields() {
        for body in [
            r#"{"type":"open_url","url":"https://example.org"}"#,
            r#"{"type":"attention","counts":{"approvals":0,"questions":0,"unread":0,"total":0},"extra":1}"#,
            r#"{"type":"attention","counts":{"approvals":0,"questions":0,"unread":0,"total":0,"x":1}}"#,
            r#"{"type":"attention","counts":{"approvals":-1,"questions":0,"unread":0,"total":0}}"#,
            r#"{"type":"notify","kind":"other","title":"x"}"#,
            r#"{"type":"notify","title":"x"}"#,
            "[]",
            "null",
            "not json",
            "",
        ] {
            assert_eq!(parse(body), Err(IpcError::Malformed), "{body}");
        }
    }

    #[test]
    fn enforces_size_and_range_limits() {
        assert_eq!(
            parse(&" ".repeat(MAX_MESSAGE_BYTES + 1)),
            Err(IpcError::TooLarge)
        );
        assert_eq!(
            parse(
                r#"{"type":"attention","counts":{"approvals":0,"questions":0,"unread":0,"total":2000000}}"#
            ),
            Err(IpcError::OutOfRange)
        );
        assert_eq!(
            parse(r#"{"type":"notify","kind":"approval","title":"   "}"#),
            Err(IpcError::OutOfRange)
        );
        let long_key = format!(
            r#"{{"type":"notify","kind":"approval","title":"t","conversation_key":"{}"}}"#,
            "k".repeat(600)
        );
        assert_eq!(parse(&long_key), Err(IpcError::OutOfRange));
        assert_eq!(
            parse(r#"{"type":"notify","kind":"approval","title":"t","tag":"a\nb"}"#),
            Err(IpcError::OutOfRange)
        );
    }

    #[test]
    fn notify_text_is_cleaned_and_truncated() {
        let long = "あ".repeat(500);
        let body = format!(
            r#"{{"type":"notify","kind":"completed","title":"  Reply\u0007 ready\n","body":"{long}"}}"#
        );
        let Message::Notify { title, body, .. } = parse(&body).unwrap() else {
            panic!("notify");
        };
        assert_eq!(title, "Reply ready");
        assert_eq!(body.chars().count(), MAX_BODY);
    }

    #[test]
    fn console_accepts_attention_only_from_console_pages() {
        let attention = parse(r#"{"type":"attention","counts":{"approvals":0,"questions":0,"unread":1,"total":1},"new_items":1}"#).unwrap();
        let notify = parse(r#"{"type":"notify","kind":"failed","title":"Turn failed"}"#).unwrap();
        for message in [&attention, &notify] {
            assert!(authorize(&console_mode(), PAGE, message));
            for page in [
                "https://evil.example.com/admin/ui",
                "https://harness.example.com/other",
                "http://harness.example.com/admin/ui",
                "about:blank",
                "null",
                "",
            ] {
                assert!(!authorize(&console_mode(), page, message), "{page}");
            }
        }
    }

    #[test]
    fn set_console_url_is_accepted_only_in_setup_mode() {
        let set =
            parse(r#"{"type":"set_console_url","url":"https://harness.example.com"}"#).unwrap();
        assert!(authorize(&Mode::Setup, "null", &set));
        assert!(authorize(&Mode::Setup, "about:blank", &set));
        assert!(authorize(
            &Mode::Setup,
            "data:text/html;charset=utf-8,%3Chtml%3E",
            &set
        ));
        assert!(!authorize(&console_mode(), PAGE, &set));
        // 入力画面は、http(s) のページからのメッセージを受け付けない。
        for page in [
            "https://harness.example.com/admin/ui",
            "https://evil.example.com/",
            "http://localhost/",
            "",
        ] {
            assert!(!authorize(&Mode::Setup, page, &set), "{page}");
        }
    }

    #[test]
    fn set_autostart_comes_only_from_the_setup_page() {
        let set = parse(r#"{"type":"set_autostart","enabled":true}"#).unwrap();
        assert_eq!(set, Message::SetAutostart { enabled: true });
        assert!(authorize(&Mode::Setup, "null", &set));
        assert!(!authorize(&console_mode(), PAGE, &set));
        assert!(!authorize(&Mode::Setup, PAGE, &set));
        assert_eq!(
            parse(r#"{"type":"set_autostart","enabled":"yes"}"#),
            Err(IpcError::Malformed)
        );
        assert_eq!(
            parse(r#"{"type":"set_autostart","enabled":true,"path":"x"}"#),
            Err(IpcError::Malformed)
        );
    }

    #[test]
    fn the_conversation_title_is_optional_and_cleaned() {
        let long = "あ".repeat(500);
        let with = |title: &str| {
            let body = format!(
                r#"{{"type":"notify","kind":"completed","title":"t","conversation_title":{title}}}"#
            );
            let Message::Notify {
                conversation_title, ..
            } = parse(&body).unwrap()
            else {
                panic!("notify");
            };
            conversation_title
        };
        assert_eq!(with(r#"" a\nb ""#).as_deref(), Some("ab"));
        assert_eq!(with(r#""  ""#), None);
        assert_eq!(with("null"), None);
        assert_eq!(
            with(&format!("\"{long}\"")).unwrap().chars().count(),
            MAX_TITLE
        );
    }

    #[test]
    fn setup_mode_ignores_attention_and_notify() {
        let attention = parse(
            r#"{"type":"attention","counts":{"approvals":0,"questions":0,"unread":0,"total":0}}"#,
        )
        .unwrap();
        let notify = parse(r#"{"type":"notify","kind":"approval","title":"t"}"#).unwrap();
        assert!(!authorize(&Mode::Setup, "null", &attention));
        assert!(!authorize(&Mode::Setup, "null", &notify));
    }

    #[test]
    fn open_setup_comes_only_from_a_console_page() {
        let open = parse(r#"{"type":"open_setup"}"#).unwrap();
        assert_eq!(open, Message::OpenSetup {});
        assert!(authorize(&console_mode(), PAGE, &open));
        assert!(!authorize(
            &console_mode(),
            "https://evil.example.com/admin/ui",
            &open
        ));
        assert!(!authorize(&Mode::Setup, "null", &open));
        assert_eq!(
            parse(r#"{"type":"open_setup","x":1}"#),
            Err(IpcError::Malformed)
        );
    }

    #[test]
    fn cancelling_a_file_copy_comes_only_from_a_console_page() {
        let id = "0f8b2c1a-1111-4222-8333-944455556666";
        let cancel = parse(&format!(r#"{{"type":"place_file_cancel","id":"{id}"}}"#)).unwrap();
        assert_eq!(cancel, Message::PlaceFileCancel { id: id.into() });
        assert!(authorize(&console_mode(), PAGE, &cancel));
        assert!(!authorize(&Mode::Setup, "null", &cancel));
        assert_eq!(
            parse(r#"{"type":"place_file_cancel","id":"../x"}"#),
            Err(IpcError::OutOfRange)
        );
        // 始める側はここでは受けない (`place_windows` が添付と一緒に読む。パスの文字列を受ける口は無い)。
        assert_eq!(
            parse(&format!(r#"{{"type":"place_file","id":"{id}"}}"#)),
            Err(IpcError::Malformed)
        );
    }

    #[test]
    fn only_a_console_page_can_answer_about_the_update_or_ask_to_restart() {
        let idle = parse(r#"{"type":"update_idle","check":7}"#).unwrap();
        assert_eq!(idle, Message::UpdateIdle { check: 7 });
        let restart = parse(r#"{"type":"update_restart"}"#).unwrap();
        let console = ConsoleUrl::parse("https://harness.example.com").unwrap();
        let child = Mode::Child {
            page: ChildPage::parse("http://127.0.0.1:4321/#code").unwrap(),
            back: console.start_url(),
            console,
        };
        for message in [&idle, &restart] {
            assert!(authorize(&console_mode(), PAGE, message));
            assert!(!authorize(
                &console_mode(),
                "https://evil.example.com/admin/ui",
                message
            ));
            assert!(!authorize(&Mode::Setup, "null", message));
            assert!(!authorize(&child, "http://127.0.0.1:4321/", message));
            assert!(!authorize(&child, PAGE, message));
        }
        for body in [
            r#"{"type":"update_idle"}"#,
            r#"{"type":"update_idle","check":-1}"#,
            r#"{"type":"update_idle","check":"7"}"#,
            r#"{"type":"update_restart","page":"https://evil.example.com"}"#,
        ] {
            assert_eq!(parse(body), Err(IpcError::Malformed), "{body}");
        }
    }

    #[test]
    fn origin_is_checked_independently_of_the_body() {
        assert!(accepts_origin(&console_mode(), PAGE));
        assert!(!accepts_origin(&console_mode(), "null"));
        assert!(accepts_origin(&Mode::Setup, "null"));
        assert!(!accepts_origin(&Mode::Setup, PAGE));
    }

    #[test]
    fn switching_is_accepted_only_from_the_screen_it_leaves() {
        const CHILD: &str = "http://127.0.0.1:4321/";
        let console = ConsoleUrl::parse("https://harness.example.com").unwrap();
        let child = Mode::Child {
            page: ChildPage::parse("http://127.0.0.1:4321/#code").unwrap(),
            back: console.start_url(),
            console: console.clone(),
        };
        let open_child = parse(r#"{"type":"open_child"}"#).unwrap();
        let open_console = parse(r#"{"type":"open_console"}"#).unwrap();
        assert!(authorize(
            &Mode::Console(console.clone()),
            PAGE,
            &open_child
        ));
        assert!(!authorize(&Mode::Console(console), PAGE, &open_console));
        assert!(authorize(&child, CHILD, &open_console));
        assert!(!authorize(&child, CHILD, &open_child));
        assert!(
            !authorize(&child, PAGE, &open_console),
            "the Console is not shown now"
        );
        assert!(!authorize(&child, "http://127.0.0.1:4322/", &open_console));
        // Child の画面からは、Console の画面の用事を受け付けない。
        for body in [
            r#"{"type":"open_setup"}"#,
            r#"{"type":"notify","kind":"approval","title":"x"}"#,
            r#"{"type":"set_console_url","url":"https://evil.example.com"}"#,
        ] {
            assert!(!authorize(&child, CHILD, &parse(body).unwrap()), "{body}");
        }
    }
}
