//! Console の URL の検証と、窓が読み込んでよい場所の判定。
//!
//! 窓が開くのは利用者が決めた Console の origin だけで、その中でも `/admin` の下に限る
//! (Console の画面・ログイン・静的ファイルはすべてここにある)。ほかの https のリンクは既定のブラウザで開き、
//! それ以外は断る。判定はすべて純粋な関数にして、Linux でも試験できるようにしている。

use url::{Host, Url};

/// 利用者が入力する URL の長さの上限。
const MAX_INPUT: usize = 512;
/// 既定のブラウザへ渡す URL の長さの上限。
const MAX_EXTERNAL: usize = 2048;
/// Console の画面が置かれている場所。
const CONSOLE_PREFIX: &str = "/admin";
const START_PATH: &str = "/admin/ui#/chat";

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConsoleUrlError {
    #[error("Enter the Console URL.")]
    Empty,
    #[error("The URL is too long.")]
    TooLong,
    #[error("This is not a valid URL.")]
    Invalid,
    #[error("Use an https:// URL. http:// is accepted only for localhost.")]
    InsecureScheme,
    #[error("The URL must not contain a user name or password.")]
    Credentials,
}

/// 検証済みの Console の origin。パス・クエリ・断片は捨てる (Console の画面は常に `/admin` の下)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleUrl {
    base: Url,
}

impl ConsoleUrl {
    /// 利用者の入力を検証する。`example.com` のようにスキームが無ければ https として扱う。
    pub fn parse(input: &str) -> Result<Self, ConsoleUrlError> {
        let input = input.trim();
        if input.is_empty() {
            return Err(ConsoleUrlError::Empty);
        }
        if input.len() > MAX_INPUT {
            return Err(ConsoleUrlError::TooLong);
        }
        let mut url = if input.contains("://") {
            Url::parse(input)
        } else {
            Url::parse(&format!("https://{input}"))
        }
        .map_err(|_| ConsoleUrlError::Invalid)?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(ConsoleUrlError::Credentials);
        }
        let host = url.host().ok_or(ConsoleUrlError::Invalid)?;
        match url.scheme() {
            "https" => {}
            "http" if is_loopback(&host) => {}
            "http" => return Err(ConsoleUrlError::InsecureScheme),
            _ => return Err(ConsoleUrlError::Invalid),
        }
        url.set_path("/");
        url.set_query(None);
        url.set_fragment(None);
        Ok(Self { base: url })
    }

    /// `https://host[:port]` の形 (末尾の `/` なし)。`desktop.json` にはこれを保存する。
    pub fn origin(&self) -> String {
        self.base.origin().ascii_serialization()
    }

    /// 窓を最初に開く URL。
    pub fn start_url(&self) -> String {
        format!("{}{START_PATH}", self.origin())
    }

    /// 会話を開く URL (`/admin` の中だけ)。キーが空・長すぎ・制御文字入りなら `None`。
    ///
    /// Console の `chatHash` と同じ形で、キーは断片の 1 区切りになるように符号化する (ページが `decodeURIComponent`
    /// する)。
    pub fn conversation_url(&self, key: &str) -> Option<String> {
        if key.is_empty() || key.len() > MAX_INPUT || key.chars().any(char::is_control) {
            return None;
        }
        let mut url = format!("{}{START_PATH}/", self.origin());
        for byte in key.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                url.push(char::from(byte));
            } else {
                url.push_str(&format!("%{byte:02X}"));
            }
        }
        self.is_console_page(&url).then_some(url)
    }

    /// 窓の中で読み込んでよい URL か。Console の origin の `/admin` の下と、空白のページだけ。
    pub fn allows_navigation(&self, target: &str) -> bool {
        target == "about:blank" || self.is_console_page(target)
    }

    /// Console のページか。`ipc` の送り元の確認にも使う。
    pub fn is_console_page(&self, target: &str) -> bool {
        let Ok(url) = Url::parse(target) else {
            return false;
        };
        // ユーザー情報付きの URL (`https://name@host/...`) は、origin が同じでも扱わない。
        url.username().is_empty()
            && url.password().is_none()
            && url.origin() == self.base.origin()
            && (url.path() == CONSOLE_PREFIX
                || url
                    .path()
                    .strip_prefix(CONSOLE_PREFIX)
                    .is_some_and(|rest| rest.starts_with('/')))
    }

    /// 既定のブラウザで開いてよい外部のリンクなら、その URL を返す。
    /// https で、ユーザー情報が無く、Console と別の origin のものに限る。
    pub fn external_link(&self, target: &str) -> Option<String> {
        if target.len() > MAX_EXTERNAL {
            return None;
        }
        let url = Url::parse(target).ok()?;
        let external = url.scheme() == "https"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.origin() != self.base.origin();
        external.then(|| url.to_string())
    }
}

fn is_loopback(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(name) => name.eq_ignore_ascii_case("localhost"),
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address.is_loopback(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn console(input: &str) -> ConsoleUrl {
        ConsoleUrl::parse(input).unwrap()
    }

    #[test]
    fn conversation_urls_stay_inside_the_console() {
        let console = console("https://harness.example.com");
        assert_eq!(
            console.conversation_url("chat:1a-2b").as_deref(),
            Some("https://harness.example.com/admin/ui#/chat/chat%3A1a-2b")
        );
        // キーに区切りや断片の記号があっても、別の場所にはならない。
        let odd = console
            .conversation_url("../../x?y#z/@evil.example.com 題")
            .unwrap();
        assert!(odd.starts_with("https://harness.example.com/admin/ui#/chat/"));
        assert_eq!(
            odd.strip_prefix("https://harness.example.com/admin/ui#/chat/")
                .unwrap()
                .find(['/', '?', '#', '@', ' ']),
            None
        );
        assert!(console.allows_navigation(&odd));
        for bad in ["", "a\nb", "a\0"] {
            assert_eq!(console.conversation_url(bad), None, "{bad:?}");
        }
        assert_eq!(console.conversation_url(&"k".repeat(MAX_INPUT + 1)), None);
    }

    #[test]
    fn accepts_https_and_adds_a_missing_scheme() {
        assert_eq!(
            console("https://harness.example.com").origin(),
            "https://harness.example.com"
        );
        assert_eq!(
            console("  harness.example.com  ").origin(),
            "https://harness.example.com"
        );
        assert_eq!(
            console("https://harness.example.com:8443/").origin(),
            "https://harness.example.com:8443"
        );
    }

    #[test]
    fn keeps_only_the_origin_of_a_pasted_url() {
        let pasted = console("https://harness.example.com/admin/ui?x=1#/chat/abc");
        assert_eq!(pasted.origin(), "https://harness.example.com");
        assert_eq!(
            pasted.start_url(),
            "https://harness.example.com/admin/ui#/chat"
        );
    }

    #[test]
    fn http_is_limited_to_loopback() {
        assert_eq!(
            console("http://localhost:8080").origin(),
            "http://localhost:8080"
        );
        assert_eq!(
            console("http://127.0.0.1:8080").origin(),
            "http://127.0.0.1:8080"
        );
        assert_eq!(console("http://[::1]:8080").origin(), "http://[::1]:8080");
        assert_eq!(
            ConsoleUrl::parse("http://harness.example.com"),
            Err(ConsoleUrlError::InsecureScheme)
        );
        assert_eq!(
            ConsoleUrl::parse("http://127.0.0.1.example.com"),
            Err(ConsoleUrlError::InsecureScheme)
        );
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(ConsoleUrl::parse("   "), Err(ConsoleUrlError::Empty));
        assert_eq!(
            ConsoleUrl::parse("https://user:pass@harness.example.com"),
            Err(ConsoleUrlError::Credentials)
        );
        assert_eq!(
            ConsoleUrl::parse("https://user@harness.example.com"),
            Err(ConsoleUrlError::Credentials)
        );
        assert_eq!(
            ConsoleUrl::parse("ftp://harness.example.com"),
            Err(ConsoleUrlError::Invalid)
        );
        assert_eq!(
            ConsoleUrl::parse("file:///C:/x"),
            Err(ConsoleUrlError::Invalid)
        );
        assert_eq!(
            ConsoleUrl::parse("javascript:alert(1)"),
            Err(ConsoleUrlError::Invalid)
        );
        assert_eq!(ConsoleUrl::parse("https://"), Err(ConsoleUrlError::Invalid));
        assert_eq!(
            ConsoleUrl::parse(&"a".repeat(600)),
            Err(ConsoleUrlError::TooLong)
        );
    }

    #[test]
    fn navigation_is_limited_to_the_console_under_admin() {
        let console = console("https://harness.example.com");
        for allowed in [
            "https://harness.example.com/admin/ui#/chat",
            "https://harness.example.com/admin/login?next=%2Fadmin%2Fui",
            "https://harness.example.com/admin",
            "https://harness.example.com:443/admin/ui",
            "about:blank",
        ] {
            assert!(console.allows_navigation(allowed), "{allowed}");
        }
        for denied in [
            "https://harness.example.com/",
            "https://harness.example.com/administrator",
            "https://harness.example.com/v1/models",
            "http://harness.example.com/admin/ui",
            "https://harness.example.com:8443/admin/ui",
            "https://evil.example.com/admin/ui",
            "https://harness.example.com.evil.com/admin/ui",
            "https://harness.example.com@evil.example/admin/ui",
            "https://user@harness.example.com/admin/ui",
            "https://user:pw@harness.example.com/admin/ui",
            "file:///C:/Windows/win.ini",
            "javascript:alert(1)",
            "data:text/html,hi",
            "not a url",
            "",
        ] {
            assert!(!console.allows_navigation(denied), "{denied}");
        }
    }

    #[test]
    fn about_blank_is_not_a_console_page() {
        assert!(!console("https://harness.example.com").is_console_page("about:blank"));
    }

    #[test]
    fn only_other_https_sites_go_to_the_default_browser() {
        let console = console("https://harness.example.com");
        assert_eq!(
            console
                .external_link("https://docs.example.org/a?b=1")
                .as_deref(),
            Some("https://docs.example.org/a?b=1")
        );
        for refused in [
            "http://docs.example.org/",
            "file:///C:/Windows/System32/calc.exe",
            "javascript:alert(1)",
            "mailto:a@example.org",
            "ms-msdt:/id",
            "https://user:pw@docs.example.org/",
            "https://harness.example.com/admin/ui",
            "not a url",
        ] {
            assert_eq!(console.external_link(refused), None, "{refused}");
        }
        assert_eq!(
            console.external_link(&format!("https://docs.example.org/{}", "a".repeat(3000))),
            None
        );
    }
}
