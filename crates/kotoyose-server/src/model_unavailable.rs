//! 実行で 404 / 410 を受けたモデルの記録。保存せず、Host の再起動か 24 時間で消える。
//! 記録は `ConfigV2::unavailable_models` へ差し込まれ、`available_models` が選択肢から外す。

use crate::state::AppState;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use kotoyose_domain::UnavailableModel;
use std::{collections::BTreeMap, sync::Mutex};

/// 記録を覚えておく時間。廃止が一時的な誤りだったときに自然に戻す。
const RETENTION_HOURS: i64 = 24;

struct Entry {
    status: u16,
    reason: Option<String>,
    at: DateTime<Utc>,
}

#[derive(Default)]
pub(crate) struct ModelUnavailable {
    entries: Mutex<BTreeMap<String, Entry>>,
}

impl ModelUnavailable {
    pub(crate) fn mark(&self, model_ref: &str, status: u16, reason: Option<String>) {
        self.mark_at(model_ref, status, reason, Utc::now());
    }

    fn mark_at(&self, model_ref: &str, status: u16, reason: Option<String>, at: DateTime<Utc>) {
        self.entries
            .lock()
            .expect("model unavailable")
            .insert(model_ref.to_owned(), Entry { status, reason, at });
    }

    /// 記録があって消したときだけ true。
    pub(crate) fn clear(&self, model_ref: &str) -> bool {
        self.entries
            .lock()
            .expect("model unavailable")
            .remove(model_ref)
            .is_some()
    }

    pub(crate) fn snapshot(&self) -> BTreeMap<String, UnavailableModel> {
        self.snapshot_at(Utc::now())
    }

    /// 期限切れは返すと同時に捨てる。
    fn snapshot_at(&self, now: DateTime<Utc>) -> BTreeMap<String, UnavailableModel> {
        let mut entries = self.entries.lock().expect("model unavailable");
        entries.retain(|_, entry| now - entry.at < Duration::hours(RETENTION_HOURS));
        entries
            .iter()
            .map(|(key, entry)| {
                (
                    key.clone(),
                    UnavailableModel {
                        status: entry.status,
                        reason: entry.reason.clone(),
                        at: entry.at.to_rfc3339_opts(SecondsFormat::Secs, true),
                    },
                )
            })
            .collect()
    }
}

/// 記録を設定へ差し込む。変わらないときは書かない。
pub(crate) async fn apply(state: &AppState) {
    let snapshot = state.model_listing.unavailable.snapshot();
    let mut config = state.config.write().await;
    if config.unavailable_models != snapshot {
        config.unavailable_models = snapshot;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_clear_and_expire() {
        let store = ModelUnavailable::default();
        let t0 = Utc::now();
        store.mark_at("openai/a", 404, Some("gone".into()), t0);
        store.mark_at("openai/b", 410, None, t0 + Duration::hours(2));
        let soon = store.snapshot_at(t0 + Duration::hours(1));
        assert_eq!(soon["openai/a"].status, 404);
        assert_eq!(soon["openai/a"].reason.as_deref(), Some("gone"));
        // 24 時間たった a だけが消える。
        let later = store.snapshot_at(t0 + Duration::hours(25));
        assert!(!later.contains_key("openai/a"));
        assert!(later.contains_key("openai/b"));
        assert!(store.clear("openai/b"));
        assert!(!store.clear("openai/b"));
    }
}
