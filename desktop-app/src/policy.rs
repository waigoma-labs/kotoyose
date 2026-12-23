//! 窓の遷移と新しい窓の要求に対する判断。純粋な関数。

use crate::ipc::Mode;

/// ページの遷移 (`with_navigation_handler`) を窓の中で読み込んでよいか。
///
/// - 入力画面: 内蔵の HTML と空白のページだけ。リンクも入力画面から出られない。
/// - Console: origin の `/admin` の下だけ。
/// - Child の設定画面: Child が返した origin だけ。Console へは exe が戻す。
///
/// 外部のリンクをブラウザへ渡すのは `new_window` (`target="_blank"` / `window.open`) だけで、
/// 遷移ハンドラは利用者の操作がなくても呼ばれうるので、ここではブラウザを開かない。
pub fn allow_navigation(mode: &Mode, url: &str) -> bool {
    match mode {
        Mode::Setup => url == "about:blank" || url.starts_with("data:text/html"),
        Mode::Console(console) => console.allows_navigation(url),
        Mode::Child { page, .. } => url == "about:blank" || page.is_page(url),
    }
}

/// `target="_blank"` と `window.open` (`with_new_window_req_handler`)。窓は決して増やさない。
/// 返した URL は既定のブラウザで開く。Console 自身への新しい窓は断る (Cookie が別の窓に無いため)。
pub fn new_window(mode: &Mode, url: &str) -> Option<String> {
    match mode {
        Mode::Setup => None,
        // Child の設定画面のリンク (提供元のサインインなど) も、https の外部のものだけをブラウザで開く。
        Mode::Console(console) | Mode::Child { console, .. } => console.external_link(url),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::console_url::ConsoleUrl;

    fn console() -> Mode {
        Mode::Console(ConsoleUrl::parse("https://harness.example.com").unwrap())
    }

    #[test]
    fn console_mode_keeps_the_console_and_never_opens_the_browser_by_navigation() {
        assert!(allow_navigation(
            &console(),
            "https://harness.example.com/admin/ui#/chat"
        ));
        for denied in [
            "https://docs.example.org/page",
            "http://docs.example.org/",
            "file:///C:/Windows/win.ini",
            "javascript:alert(1)",
            "data:text/html,<script>1</script>",
            "https://harness.example.com/v1/models",
            "https://user@harness.example.com/admin/ui",
        ] {
            assert!(!allow_navigation(&console(), denied), "{denied}");
        }
    }

    #[test]
    fn setup_mode_never_leaves_the_built_in_page() {
        assert!(allow_navigation(&Mode::Setup, "about:blank"));
        assert!(allow_navigation(
            &Mode::Setup,
            "data:text/html;charset=utf-8,%3Chtml%3E"
        ));
        assert!(!allow_navigation(&Mode::Setup, "https://docs.example.org/"));
        assert!(!allow_navigation(
            &Mode::Setup,
            "https://harness.example.com/admin/ui"
        ));
    }

    #[test]
    fn new_windows_open_only_external_https_links_in_the_browser() {
        assert_eq!(
            new_window(&console(), "https://docs.example.org/").as_deref(),
            Some("https://docs.example.org/")
        );
        for refused in [
            "https://harness.example.com/admin/ui#/chat/abc",
            "http://docs.example.org/",
            "file:///C:/x",
            "about:blank",
            "javascript:alert(1)",
        ] {
            assert_eq!(new_window(&console(), refused), None, "{refused}");
        }
        assert_eq!(new_window(&Mode::Setup, "https://docs.example.org/"), None);
    }

    #[test]
    fn child_mode_keeps_the_window_on_the_child_page() {
        let console = ConsoleUrl::parse("https://harness.example.com").unwrap();
        let mode = Mode::Child {
            page: crate::child::ChildPage::parse("http://127.0.0.1:4321/#code").unwrap(),
            back: console.start_url(),
            console,
        };
        assert!(allow_navigation(&mode, "http://127.0.0.1:4321/#code"));
        for url in [
            "http://127.0.0.1:9000/",
            "https://harness.example.com/admin/ui",
            "https://docs.example.org/",
        ] {
            assert!(!allow_navigation(&mode, url), "{url}");
        }
        assert!(new_window(&mode, "https://docs.example.org/").is_some());
        assert_eq!(new_window(&mode, "http://127.0.0.1:9000/"), None);
    }
}
