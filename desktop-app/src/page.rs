//! 窓に注入する小さなスクリプトと、初回の入力画面の HTML。

/// 入力画面 (初回、`--setup`、Console に着けないとき、短いキー)。Console の URL を `ipc` で exe に渡す。
/// 外部の資源は読まず、CSP でも外へ出られないようにしている。
const SETUP_TEMPLATE: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Kotoyose</title>
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'">
<style>
html,body{height:100%;margin:0}
body{display:flex;align-items:center;justify-content:center;background:#10141c;color:#e8ecf2;font:15px/1.5 "Segoe UI",system-ui,sans-serif}
main{width:min(30rem,90vw)}
h1{font-size:1.4rem;margin:0 0 .25rem}
p{margin:.25rem 0 1rem;color:#aab4c3}
form{display:flex;gap:.5rem}
input{flex:1;padding:.6rem .7rem;border-radius:.4rem;border:1px solid #394255;background:#161b26;color:inherit;font:inherit}
button{padding:.6rem 1.1rem;border-radius:.4rem;border:0;background:#a97bff;color:#10141c;font:inherit;font-weight:600;cursor:pointer}
#error{min-height:1.5rem;margin-top:.75rem;color:#ff8a8a}
</style></head>
<body><main>
<h1>Kotoyose</h1>
<p>Enter the URL of your Kotoyose Console.</p>
<form id="form"><input id="url" type="text" placeholder="https://console.example.com" autofocus spellcheck="false" autocomplete="off"><button type="submit">Open</button></form>
<div id="error" role="alert"></div>
</main>
<script>
const initial = /*INITIAL*/null;
const form = document.getElementById("form");
const input = document.getElementById("url");
const error = document.getElementById("error");
if (initial) {
  input.value = initial.url || "";
  error.textContent = initial.error || "";
}
window.__setupError = (message) => { error.textContent = message; };
form.addEventListener("submit", (event) => {
  event.preventDefault();
  error.textContent = "";
  window.ipc.postMessage(JSON.stringify({ type: "set_console_url", url: input.value }));
});
</script></body></html>
"#;

/// 入力画面の HTML。`url` は入力欄の初期値 (いま設定されている Console)、`error` は上に出す説明。
/// 値は JSON として埋め込み、`<` は `\u003c` にして `</script>` で抜けられないようにする。
pub fn setup_html(url: Option<&str>, error: Option<&str>) -> String {
    let initial = serde_json::json!({ "url": url, "error": error })
        .to_string()
        .replace('<', "\\u003c");
    SETUP_TEMPLATE.replace("/*INITIAL*/null", &initial)
}

/// 全ページに注入するスクリプト。Console が「アプリの窓の中か」と「トーストを任せてよいか」を知るための目印。
/// `toast` が false の間、Console はこれまでどおりページの `Notification` を使う。
pub fn init_script(version: &str, toast: bool) -> String {
    let version = serde_json::to_string(version).expect("string serializes");
    format!(
        "Object.defineProperty(window,'kotoyoseDesktop',{{value:Object.freeze({{version:{version},toast:{toast}}}),enumerable:true}});{SETUP_KEY}"
    )
}

/// Ctrl+Shift+, で入力画面へ戻る。Console に着けなくなったときの逃げ道 (Console の中でも、ログイン画面でも効く)。
const SETUP_KEY: &str = "window.addEventListener('keydown',function(e){if(e.ctrlKey&&e.shiftKey&&!e.altKey&&!e.metaKey&&e.code==='Comma'){e.preventDefault();if(window.ipc)window.ipc.postMessage('{\"type\":\"open_setup\"}');}},true);";

/// WebView2 の読み込み失敗 (`COREWEBVIEW2_WEB_ERROR_STATUS`) を、入力画面に出す文にする。
pub fn load_failure_message(origin: &str, status: i32) -> String {
    let reason = match status {
        1..=5 => "its certificate was not accepted",
        6 | 12 => "the server could not be reached",
        7 => "the connection timed out",
        9..=11 => "the connection was interrupted",
        13 => "the host name could not be resolved",
        17 | 18 => "authentication is required",
        _ => "the page could not be loaded",
    };
    format!(
        "Could not open {origin}: {reason}. Check the URL and your connection, then press Open."
    )
}

/// 入力画面のエラー表示を呼ぶスクリプト (メッセージは JSON 文字列として埋め込む)。
pub fn setup_error_script(message: &str) -> String {
    let message = serde_json::to_string(message).expect("string serializes");
    format!("window.__setupError&&window.__setupError({message});")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_page_posts_the_message_the_ipc_accepts() {
        let html = setup_html(None, None);
        assert!(html.contains(r#"type: "set_console_url""#));
        assert!(html.contains("window.__setupError"));
        let message =
            crate::ipc::parse(r#"{"type":"set_console_url","url":"https://harness.example.com"}"#);
        assert!(message.is_ok());
        // 外部の資源を読まない。
        assert!(!html.contains("http://") && !html.contains("src="));
        assert!(html.contains("\"url\":null") && html.contains("\"error\":null"));
    }

    #[test]
    fn setup_page_shows_the_current_url_and_the_reason() {
        let html = setup_html(
            Some("https://harness.example.com"),
            Some("Could not reach </script><b>"),
        );
        assert!(html.contains("https://harness.example.com"));
        assert!(html.contains("Could not reach \\u003c/script>\\u003cb>"));
        // 値に `</script>` が入っても、ページ中の script は 1 つのまま。
        assert_eq!(html.matches("</script>").count(), 1);
    }

    #[test]
    fn init_script_marks_the_window_and_the_toast_capability() {
        let script = init_script("2.6.0", false);
        assert!(script.starts_with(
            "Object.defineProperty(window,'kotoyoseDesktop',{value:Object.freeze({version:\"2.6.0\",toast:false}),enumerable:true});"
        ));
        assert!(init_script("2.6.0", true).contains("toast:true"));
    }

    #[test]
    fn init_script_posts_open_setup_on_ctrl_shift_comma() {
        let script = init_script("2.6.0", false);
        assert!(script.contains("e.ctrlKey&&e.shiftKey"));
        assert!(script.contains("e.code==='Comma'"));
        // ipc が受け付ける本文と同じ。
        assert!(script.contains(r#"{"type":"open_setup"}"#));
        assert!(crate::ipc::parse(r#"{"type":"open_setup"}"#).is_ok());
    }

    #[test]
    fn error_messages_cannot_break_out_of_the_script() {
        let script = setup_error_script("bad\"); alert(1); (\"");
        assert_eq!(
            script,
            "window.__setupError&&window.__setupError(\"bad\\\"); alert(1); (\\\"\");"
        );
    }

    #[test]
    fn load_failures_are_described_without_leaking_codes_only() {
        let message = load_failure_message("https://harness.example.com", 13);
        assert!(message.starts_with("Could not open https://harness.example.com: the host name"));
        assert!(load_failure_message("https://h", 1).contains("certificate"));
        assert!(load_failure_message("https://h", 7).contains("timed out"));
        assert!(load_failure_message("https://h", 999).contains("could not be loaded"));
    }
}
