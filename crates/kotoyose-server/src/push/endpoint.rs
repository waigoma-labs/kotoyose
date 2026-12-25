//! 購読の endpoint の検査。Host から任意の先へ要求を送らせないため、既知の push サービスだけを許す。

const MAX_LENGTH: usize = 2048;
/// これと同じホスト名だけを許す。
const HOSTS: [&str; 1] = ["fcm.googleapis.com"];
/// このドメインの下のホスト名を許す。
const SUFFIXES: [&str; 3] = [
    ".push.services.mozilla.com",
    ".push.apple.com",
    ".notify.windows.com",
];

/// 許してよければ、VAPID の `aud` に使う origin を返す。
///
/// `https` の既知のホストだけ。IP アドレス、ポートの指定、userinfo、符号化したホスト名は拒否する。
/// URL の解釈の違いを突かれないよう、文字列のままの authority もホスト名そのものであることを確かめる。
pub(crate) fn audience(endpoint: &str) -> Option<String> {
    if endpoint.len() > MAX_LENGTH || !endpoint.bytes().all(|b| b.is_ascii_graphic() && b != b'\\')
    {
        return None;
    }
    let authority = endpoint
        .strip_prefix("https://")?
        .split(['/', '?', '#'])
        .next()?;
    if !authority
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
    {
        return None;
    }
    let host = authority.to_ascii_lowercase();
    if host.split('.').any(str::is_empty)
        || !(HOSTS.contains(&host.as_str()) || SUFFIXES.iter().any(|s| host.ends_with(s)))
        || url::Url::parse(endpoint).ok()?.host_str() != Some(host.as_str())
    {
        return None;
    }
    Some(format!("https://{host}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_known_push_services_are_accepted() {
        for (endpoint, origin) in [
            (
                "https://fcm.googleapis.com/fcm/send/abc:def",
                "https://fcm.googleapis.com",
            ),
            (
                "https://updates.push.services.mozilla.com/wpush/v2/abc",
                "https://updates.push.services.mozilla.com",
            ),
            (
                "https://web.push.apple.com/QOabc",
                "https://web.push.apple.com",
            ),
            (
                "https://wns2-par02p.notify.windows.com/w/?token=BQYAAAC%2b",
                "https://wns2-par02p.notify.windows.com",
            ),
        ] {
            assert_eq!(audience(endpoint).as_deref(), Some(origin), "{endpoint}");
        }
    }

    #[test]
    fn internal_addresses_look_alikes_and_dressed_up_urls_are_refused() {
        for endpoint in [
            "",
            "not a url",
            "http://fcm.googleapis.com/fcm/send/a",
            "HTTPS://fcm.googleapis.com/fcm/send/a",
            "https://127.0.0.1/a",
            "https://[::1]/a",
            "https://2130706433/a",
            "https://169.254.169.254/latest",
            "https://localhost/a",
            "https://example.com/a",
            "https://fcm.googleapis.com.evil.example/a",
            "https://evilfcm.googleapis.com/a",
            "https://a.fcm.googleapis.com/a",
            "https://push.apple.com.evil.example/a",
            "https://evilpush.apple.com/a",
            "https://push.apple.com/a",
            "https://.push.apple.com/a",
            "https://fcm.googleapis.com./a",
            "https://fcm.googleapis.com:443/a",
            "https://fcm.googleapis.com:8443/a",
            concat!("https://user", "@fcm.googleapis.com/a"),
            concat!("https://user:pass", "@fcm.googleapis.com/a"),
            concat!("https://", "@fcm.googleapis.com/a"),
            concat!("https://fcm.googleapis.com", "@127.0.0.1/a"),
            concat!("https://127.0.0.1\\", "@fcm.googleapis.com/a"),
            "https://fcm%2egoogleapis.com/a",
            "https:/fcm.googleapis.com/a",
            "https://fcm.googleapis.com/a b",
            " https://fcm.googleapis.com/a",
            "https://fcm.googleapis.com/a\r\nX: y",
        ] {
            assert_eq!(audience(endpoint), None, "{endpoint:?}");
        }
        let long = format!("https://fcm.googleapis.com/{}", "a".repeat(2100));
        assert_eq!(audience(&long), None);
    }
}
