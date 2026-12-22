//! トースト通知の中身と差し込み口。Windows の実装は `toast_windows` にある。
//!
//! 出すのは **種類ごとの固定の文言** と **会話のタイトル** だけで、ページから受けた `title` と `body` は使わない
//! (会話の本文がロック画面や画面共有に出ないようにする)。
//!
//! 出せない (`available()` が false) 間、窓の中の `window.kotoyoseDesktop.toast` は false になり、Console は
//! これまでどおりページの `Notification` を使う (二重にならないように、true のときだけ Console が通知を `ipc` へ回す)。

use crate::ipc::{Message, NotifyKind};

/// トーストの tag の長さの上限 (UTF-16)。
const MAX_TOAST_TAG: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    /// この起動の中で通知ごとに違う番号。ページが同じ通知を 2 回出さないために使う。
    pub id: u64,
    pub kind: NotifyKind,
    /// 会話のタイトル。分からなければ `None` (固定の文言だけを出す)。
    pub conversation_title: Option<String>,
    /// 押したときに開く会話。
    pub conversation_key: Option<String>,
    /// 同じ通知を置き換えるための印。
    pub tag: Option<String>,
}

impl Notification {
    pub fn from_message(message: Message, id: u64) -> Option<Self> {
        match message {
            Message::Notify {
                kind,
                conversation_title,
                conversation_key,
                tag,
                ..
            } => Some(Self {
                id,
                kind,
                conversation_title,
                conversation_key,
                tag,
            }),
            _ => None,
        }
    }

    /// トーストで出せなかったときに、ページへ渡す形。
    pub fn for_page(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id,
            "kind": kind_name(self.kind),
            "conversation_title": self.conversation_title,
            "conversation_key": self.conversation_key,
            "tag": self.tag,
        })
    }

    /// トーストの XML。差し込む文字はすべて escape する。
    pub fn xml(&self) -> String {
        // 1 行目は太字になる。どの会話かが先に分かるように、タイトルがあれば上に置く。
        let title = self
            .conversation_title
            .as_deref()
            .filter(|title| !title.is_empty());
        let texts: String = title
            .into_iter()
            .chain([phrase(self.kind)])
            .map(|text| format!("<text>{}</text>", escape_xml(text)))
            .collect();
        format!(
            "<toast><visual><binding template=\"ToastGeneric\">{texts}</binding></visual></toast>"
        )
    }

    /// トーストの tag。長い印は、先頭と全体の要約 (FNV-1a) に縮めて、別の通知どうしが同じにならないようにする。
    pub fn toast_tag(&self) -> Option<String> {
        let tag = self.tag.as_deref().filter(|tag| !tag.is_empty())?;
        if tag.encode_utf16().count() <= MAX_TOAST_TAG {
            return Some(tag.to_owned());
        }
        let hash = tag.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        let mut head = String::new();
        for ch in tag.chars() {
            if head.encode_utf16().count() + ch.len_utf16() > MAX_TOAST_TAG - 17 {
                break;
            }
            head.push(ch);
        }
        Some(format!("{head}-{hash:016x}"))
    }
}

/// 種類ごとの固定の文言 (Console の `NOTIFY_TITLES` と同じ)。
pub fn phrase(kind: NotifyKind) -> &'static str {
    match kind {
        NotifyKind::Approval => "Approval needed",
        NotifyKind::Question => "The agent has a question",
        NotifyKind::Completed => "Reply ready",
        NotifyKind::Failed => "Turn failed",
    }
}

/// `ipc` とページで使う種類の名前。
fn kind_name(kind: NotifyKind) -> &'static str {
    match kind {
        NotifyKind::Approval => "approval",
        NotifyKind::Question => "question",
        NotifyKind::Completed => "completed",
        NotifyKind::Failed => "failed",
    }
}

/// `ToastNotifier.Setting()` の値 (`NotificationSetting`) が、通知が切られていることを示すなら、その理由。
pub fn muted_reason(setting: i32) -> Option<&'static str> {
    match setting {
        1 => Some("notifications are turned off for this app"),
        2 => Some("notifications are turned off for this user"),
        3 => Some("notifications are turned off by group policy"),
        4 => Some("notifications are turned off by the app manifest"),
        _ => None,
    }
}

/// XML の本文と属性に差し込めるようにする。XML 1.0 に置けない文字は捨てる。
pub fn escape_xml(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(ch),
            '\0'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {}
            _ => out.push(ch),
        }
    }
    out
}

/// 通知の側から、イベントループへ知らせること。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToastEvent {
    /// トーストが押された。
    Activated { conversation_key: Option<String> },
    /// 出せなかった (後から分かった失敗)。出せなかった通知は、ページに出させる。
    Failed {
        reason: String,
        notification: Notification,
    },
    /// Windows の設定で通知が切られている (記録するだけ。起動につき 1 回)。
    Muted(&'static str),
}

pub trait Notifier {
    /// この方式で実際に通知を出せるか。
    fn available(&self) -> bool;
    /// 出せなければ理由を返す。
    fn show(&mut self, notification: &Notification) -> Result<(), String>;
}

/// 出せないときの実装。何も出さない。
pub struct NoopNotifier;

impl Notifier for NoopNotifier {
    fn available(&self) -> bool {
        false
    }

    fn show(&mut self, _notification: &Notification) -> Result<(), String> {
        Err("toasts are not available".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc;

    fn notification(kind: NotifyKind, title: Option<&str>) -> Notification {
        Notification {
            id: 1,
            kind,
            conversation_title: title.map(str::to_owned),
            conversation_key: None,
            tag: None,
        }
    }

    #[test]
    fn only_notify_messages_become_notifications() {
        let notify = ipc::parse(
            r#"{"type":"notify","kind":"question","title":"Question","conversation_key":"k","conversation_title":"Fix the build"}"#,
        )
        .unwrap();
        let notification = Notification::from_message(notify, 3).unwrap();
        assert_eq!(notification.id, 3);
        assert_eq!(notification.kind, NotifyKind::Question);
        assert_eq!(notification.conversation_key.as_deref(), Some("k"));
        assert_eq!(
            notification.conversation_title.as_deref(),
            Some("Fix the build")
        );
        let attention = ipc::parse(
            r#"{"type":"attention","counts":{"approvals":0,"questions":0,"unread":0,"total":0}}"#,
        )
        .unwrap();
        assert_eq!(Notification::from_message(attention, 4), None);
    }

    #[test]
    fn the_page_gets_the_kind_names_the_ipc_reads() {
        for kind in [
            NotifyKind::Approval,
            NotifyKind::Question,
            NotifyKind::Completed,
            NotifyKind::Failed,
        ] {
            let name = notification(kind, None).for_page()["kind"].to_string();
            let body = format!(r#"{{"type":"notify","kind":{name},"title":"t"}}"#);
            let message = ipc::parse(&body).unwrap();
            assert_eq!(Notification::from_message(message, 1).unwrap().kind, kind);
        }
    }

    #[test]
    fn only_a_disabled_setting_counts_as_muted() {
        assert_eq!(muted_reason(0), None);
        for setting in 1..=4 {
            assert!(muted_reason(setting).unwrap().contains("turned off"));
        }
        assert_eq!(muted_reason(99), None);
    }

    #[test]
    fn the_text_of_the_page_is_never_shown() {
        let notify = ipc::parse(
            r#"{"type":"notify","kind":"approval","title":"SECRET-TITLE","body":"SECRET-BODY"}"#,
        )
        .unwrap();
        let xml = Notification::from_message(notify, 1).unwrap().xml();
        assert!(!xml.contains("SECRET"), "{xml}");
        assert_eq!(
            xml,
            "<toast><visual><binding template=\"ToastGeneric\"><text>Approval needed</text></binding></visual></toast>"
        );
    }

    #[test]
    fn the_conversation_title_cannot_add_markup() {
        let xml = notification(
            NotifyKind::Completed,
            Some(r#"</text><actions><action arguments='x' content="&"/></actions>"#),
        )
        .xml();
        assert_eq!(xml.matches("<text>").count(), 2);
        assert_eq!(xml.matches("</text>").count(), 2);
        assert!(xml.ends_with("<text>Reply ready</text></binding></visual></toast>"));
        assert!(!xml.contains("<actions>"));
        assert!(xml.contains("&lt;/text&gt;&lt;actions&gt;"));
        assert!(xml.contains("arguments=&apos;x&apos; content=&quot;&amp;&quot;"));
        assert_eq!(escape_xml("a\u{0}\u{8}\u{fffe}b\n"), "ab\n");
        assert_eq!(escape_xml("題名 😀"), "題名 😀");
    }

    #[test]
    fn long_tags_are_shortened_without_colliding() {
        let tagged = |tag: &str| Notification {
            tag: Some(tag.to_owned()),
            ..notification(NotifyKind::Approval, None)
        };
        assert_eq!(
            tagged("approval:1").toast_tag().as_deref(),
            Some("approval:1")
        );
        assert_eq!(notification(NotifyKind::Approval, None).toast_tag(), None);
        let first = format!("approval:{}a", "x".repeat(100));
        let second = format!("approval:{}b", "x".repeat(100));
        let (first, second) = (
            tagged(&first).toast_tag().unwrap(),
            tagged(&second).toast_tag().unwrap(),
        );
        assert_ne!(first, second);
        assert!(first.encode_utf16().count() <= MAX_TOAST_TAG);
        let wide = tagged(&"😀".repeat(60)).toast_tag().unwrap();
        assert!(wide.encode_utf16().count() <= MAX_TOAST_TAG);
    }

    #[test]
    fn the_placeholder_shows_nothing_and_reports_unavailable() {
        assert!(!NoopNotifier.available());
        assert!(
            NoopNotifier
                .show(&notification(NotifyKind::Failed, None))
                .is_err()
        );
    }
}
