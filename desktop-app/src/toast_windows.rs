//! WinRT のトースト。Windows だけ。中身の組み立てと判断は `toast` にある。
//!
//! 押したことはアプリが動いている間だけ受け取る (動いていないときの起動 = COM activator は作らない)。

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use windows::{
    Data::Xml::Dom::XmlDocument,
    Foundation::TypedEventHandler,
    UI::Notifications::{
        ToastFailedEventArgs, ToastNotification, ToastNotificationManager, ToastNotifier,
    },
    core::{HSTRING, IInspectable},
};

use crate::{
    properties,
    shell::APP_USER_MODEL_ID,
    toast::{Notification, Notifier, ToastEvent, muted_reason},
};

/// 押されるのを待つために持っておくトーストの数。
const KEEP: usize = 32;

/// イベントループへ知らせる口。WinRT は別のスレッドから呼ぶ。
pub type Events = Arc<Mutex<dyn FnMut(ToastEvent) + Send>>;

fn send(events: &Events, event: ToastEvent) {
    if let Ok(mut events) = events.lock() {
        events(event);
    }
}

/// Windows の設定で通知が切られているか。切られていれば、起動につき 1 回だけ知らせる。
/// 値を取れない (まだ 1 回も出していないアプリなど) ときは、切られていないものとする。
fn muted(notifier: &ToastNotifier, events: &Events, reported: &AtomicBool) -> bool {
    let Some(reason) = notifier
        .Setting()
        .ok()
        .and_then(|setting| muted_reason(setting.0))
    else {
        return false;
    };
    if !reported.swap(true, Ordering::Relaxed) {
        send(events, ToastEvent::Muted(reason));
    }
    true
}

pub struct WindowsToast {
    notifier: ToastNotifier,
    events: Events,
    shown: VecDeque<ToastNotification>,
    muted_reported: Arc<AtomicBool>,
}

impl WindowsToast {
    /// 出せる状態にできなければ理由を返す (呼ぶ側は、ページの `Notification` に任せる)。
    pub fn new(events: Events) -> Result<Self, String> {
        properties::ensure_shortcut_aumid()?;
        let id = HSTRING::from(APP_USER_MODEL_ID);
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&id)
            .map_err(|error| format!("cannot create the toast notifier: {error}"))?;
        // 前の起動で出したトーストは押しても反応しないので、通知センターから消す (消せなくてもよい)。
        if let Ok(history) = ToastNotificationManager::History() {
            let _ = history.ClearWithId(&id);
        }
        let muted_reported = Arc::new(AtomicBool::new(false));
        muted(&notifier, &events, &muted_reported);
        Ok(Self {
            notifier,
            events,
            shown: VecDeque::new(),
            muted_reported,
        })
    }

    fn try_show(&mut self, notification: &Notification) -> windows::core::Result<()> {
        // 利用者が切った通知は、ページの通知にも回さない。
        if muted(&self.notifier, &self.events, &self.muted_reported) {
            return Ok(());
        }
        let document = XmlDocument::new()?;
        document.LoadXml(&HSTRING::from(notification.xml()))?;
        let toast = ToastNotification::CreateToastNotification(&document)?;
        if let Some(tag) = notification.toast_tag() {
            // 置き換えられなくても、出すことは出す。
            let _ = toast.SetTag(&HSTRING::from(tag));
        }
        let events = self.events.clone();
        let conversation_key = notification.conversation_key.clone();
        toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
            move |_, _| {
                send(
                    &events,
                    ToastEvent::Activated {
                        conversation_key: conversation_key.clone(),
                    },
                );
                Ok(())
            },
        ))?;
        let events = self.events.clone();
        let notifier = self.notifier.clone();
        let muted_reported = self.muted_reported.clone();
        let failed = notification.clone();
        toast.Failed(
            &TypedEventHandler::<ToastNotification, ToastFailedEventArgs>::new(move |_, args| {
                // 通知が切られていて失敗した場合は、ページの通知にも回さない。
                if muted(&notifier, &events, &muted_reported) {
                    return Ok(());
                }
                let code = args
                    .as_ref()
                    .and_then(|args| args.ErrorCode().ok())
                    .map_or(0, |code| code.0);
                send(
                    &events,
                    ToastEvent::Failed {
                        reason: format!("toast failed: 0x{code:08x}"),
                        notification: failed.clone(),
                    },
                );
                Ok(())
            }),
        )?;
        self.notifier.Show(&toast)?;
        self.shown.push_back(toast);
        while self.shown.len() > KEEP {
            self.shown.pop_front();
        }
        Ok(())
    }
}

impl Notifier for WindowsToast {
    fn available(&self) -> bool {
        true
    }

    fn show(&mut self, notification: &Notification) -> Result<(), String> {
        self.try_show(notification)
            .map_err(|error| format!("cannot show a toast: {error}"))
    }
}
