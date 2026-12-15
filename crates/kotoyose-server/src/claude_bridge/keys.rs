//! 変換先の接続のキー選び。cooldown と値の有無は chat_execution と同じ状態を見る。
use crate::state::AppState;
use chrono::{DateTime, Utc};
use kotoyose_domain::{
    Connection,
    resolve::{key_cooldown_key, key_wide_cooldown_key},
};

/// キーを選んだ結果。使えるものが無いときは理由の一番強いもの (休み > 値なし) を返す。
pub(crate) enum KeyPick {
    Key {
        name: String,
        value: String,
    },
    /// 全部が cooldown・残高切れ。一番早い再開の時刻。
    Resting {
        until: DateTime<Utc>,
        /// その休みが残高切れ (402) 由来か。
        credits: bool,
    },
    /// 値を解決できないキーしか残っていない。
    NoValue,
    /// 試し済みで尽きた。
    None,
}

/// cooldown の鍵に使うキー名。1 本の接続は `None`。
pub(crate) fn cooldown_name(upstream: &Connection, name: &str) -> Option<String> {
    upstream.auth.has_key_list().then(|| name.to_owned())
}

/// 書かれた順に、休んでおらず値があり `tried` に無い最初のキーを選ぶ。
/// 認証で拒否されたキーも飛ばさない (chat_execution と同じ)。
pub(crate) async fn pick_key(
    state: &AppState,
    upstream_name: &str,
    upstream: &Connection,
    model_ref: &str,
    tried: &[String],
) -> KeyPick {
    let mut resting: Option<(DateTime<Utc>, bool)> = None;
    let mut no_value = false;
    let now = Utc::now();
    for entry in upstream.auth.key_entries() {
        let key = cooldown_name(upstream, &entry.name);
        let until = {
            let states = state.pool_state.read().await;
            // (再開の時刻, キー全体の休みか)。長い方が、このキーを使えるようになる時刻。
            [
                (
                    key_cooldown_key(model_ref, upstream_name, key.as_deref()),
                    false,
                ),
                (key_wide_cooldown_key(upstream_name, key.as_deref()), true),
            ]
            .iter()
            .filter_map(|(id, wide)| {
                states
                    .get(id)
                    .and_then(|s| s.cooldown_until)
                    .map(|until| (until, *wide))
            })
            .filter(|(until, _)| *until > now)
            .max_by_key(|(until, _)| *until)
        };
        if let Some(until) = until {
            resting = Some(match resting {
                Some(current) if current.0 <= until.0 => current,
                _ => until,
            });
            continue;
        }
        if tried.contains(&entry.name) {
            continue;
        }
        match crate::routes::admin_provider_auth::resolve_secret(
            state,
            entry.secret.as_deref(),
            entry.env.as_deref(),
        )
        .await
        {
            Some(value) => {
                return KeyPick::Key {
                    name: entry.name,
                    value,
                };
            }
            None => no_value = true,
        }
    }
    match (resting, no_value) {
        (Some((until, credits)), _) => KeyPick::Resting { until, credits },
        (None, true) => KeyPick::NoValue,
        (None, false) => KeyPick::None,
    }
}
