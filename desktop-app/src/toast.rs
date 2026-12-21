//! トースト通知の差し込み口。
//!
//! 方式 (ページの `Notification`、WinRT のトースト、トレイのバルーン) は実機の試験 (T5a) で決める。
//! それまでは何もしない [`NoopNotifier`] を使う。`available()` が false の間、窓の中の
//! `window.kotoyoseDesktop.toast` は false になり、Console はこれまでどおりページの `Notification` を使う
//! (二重にならないように、true になったときだけ Console が通知を `ipc` へ回す)。

use crate::ipc::{Message, NotifyKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub kind: NotifyKind,
    pub title: String,
    pub body: String,
    /// 押したときに開く会話。
    pub conversation_key: Option<String>,
    /// 同じ通知を置き換えるための印。
    pub tag: Option<String>,
}

impl Notification {
    pub fn from_message(message: Message) -> Option<Self> {
        match message {
            Message::Notify {
                kind,
                title,
                body,
                conversation_key,
                tag,
            } => Some(Self {
                kind,
                title,
                body,
                conversation_key,
                tag,
            }),
            _ => None,
        }
    }
}

pub trait Notifier {
    /// この方式で実際に通知を出せるか。
    fn available(&self) -> bool;
    fn show(&self, notification: &Notification);
}

/// 方式が決まるまでの仮の実装。何も出さない。
pub struct NoopNotifier;

impl Notifier for NoopNotifier {
    fn available(&self) -> bool {
        false
    }

    fn show(&self, _notification: &Notification) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc;

    #[test]
    fn only_notify_messages_become_notifications() {
        let notify = ipc::parse(
            r#"{"type":"notify","kind":"question","title":"Question","conversation_key":"k"}"#,
        )
        .unwrap();
        let notification = Notification::from_message(notify).unwrap();
        assert_eq!(notification.kind, NotifyKind::Question);
        assert_eq!(notification.conversation_key.as_deref(), Some("k"));
        let attention = ipc::parse(
            r#"{"type":"attention","counts":{"approvals":0,"questions":0,"unread":0,"total":0}}"#,
        )
        .unwrap();
        assert_eq!(Notification::from_message(attention), None);
    }

    #[test]
    fn the_placeholder_shows_nothing_and_reports_unavailable() {
        assert!(!NoopNotifier.available());
    }
}
