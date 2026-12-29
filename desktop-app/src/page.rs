//! 窓に注入する小さなスクリプトと、初回の入力画面の HTML。

use crate::toast::Notification;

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
input[type=text]{flex:1;padding:.6rem .7rem;border-radius:.4rem;border:1px solid #394255;background:#161b26;color:inherit;font:inherit}
button{padding:.6rem 1.1rem;border-radius:.4rem;border:0;background:#a97bff;color:#10141c;font:inherit;font-weight:600;cursor:pointer}
#error{min-height:1.5rem;margin-top:.75rem;color:#ff8a8a}
label{display:flex;gap:.5rem;align-items:center;margin-top:1rem;color:#aab4c3;cursor:pointer}
label[hidden]{display:none}
input[type=checkbox]{margin:0;accent-color:#a97bff}
</style></head>
<body><main>
<h1>Kotoyose</h1>
<p>Enter the URL of your Kotoyose Console.</p>
<form id="form"><input id="url" type="text" placeholder="https://console.example.com" autofocus spellcheck="false" autocomplete="off"><button type="submit">Open</button></form>
<label id="signin" hidden><input id="autostart" type="checkbox">Open when you sign in to Windows</label>
<div id="error" role="alert"></div>
</main>
<script>
const initial = /*INITIAL*/null;
const form = document.getElementById("form");
const input = document.getElementById("url");
const error = document.getElementById("error");
const autostart = document.getElementById("autostart");
if (initial) {
  input.value = initial.url || "";
  error.textContent = initial.error || "";
  if (typeof initial.autostart === "boolean") {
    autostart.checked = initial.autostart;
    document.getElementById("signin").hidden = false;
  }
}
window.__setupError = (message) => { error.textContent = message; };
window.__setupAutostart = (enabled, message) => { autostart.checked = enabled; error.textContent = message; };
autostart.addEventListener("change", () => {
  error.textContent = "";
  window.ipc.postMessage(JSON.stringify({ type: "set_autostart", enabled: autostart.checked }));
});
form.addEventListener("submit", (event) => {
  event.preventDefault();
  error.textContent = "";
  window.ipc.postMessage(JSON.stringify({ type: "set_console_url", url: input.value }));
});
</script></body></html>
"#;

/// 入力画面の HTML。`url` は入力欄の初期値 (いま設定されている Console)、`error` は上に出す説明。
/// `autostart` はサインイン時に開く設定の今の値で、`None` (起動 exe が無い) なら欄を出さない。
/// 値は JSON として埋め込み、`<` は `\u003c` にして `</script>` で抜けられないようにする。
pub fn setup_html(url: Option<&str>, error: Option<&str>, autostart: Option<bool>) -> String {
    let initial = serde_json::json!({ "url": url, "error": error, "autostart": autostart })
        .to_string()
        .replace('<', "\\u003c");
    SETUP_TEMPLATE.replace("/*INITIAL*/null", &initial)
}

/// この PC の Host が動き始めるのを待つ間の画面。
pub const STARTING_HTML: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Kotoyose</title>
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">
<style>
html,body{height:100%;margin:0}
body{display:flex;align-items:center;justify-content:center;background:#10141c;color:#aab4c3;font:15px/1.5 "Segoe UI",system-ui,sans-serif}
</style></head>
<body><p role="status">Starting Kotoyose…</p></body></html>
"#;

/// `window.kotoyoseDesktop` を作る関数。node の試験もこのファイルをそのまま動かす。
const INIT: &str = include_str!("init.js");

/// 全ページに注入するスクリプト。Console が「アプリの窓の中か」と「トーストを任せてよいか」を知るための目印。
/// `toast` が false の間、Console はこれまでどおりページの `Notification` を使う。
/// 途中で出せなくなったら、exe が [`toast_off_script`] で下ろす。
pub fn init_script(version: &str, toast: bool, child: bool) -> String {
    let version = serde_json::to_string(version).expect("string serializes");
    format!("{}({version},{toast},{child});{SETUP_KEY}", INIT.trim_end())
}

/// `window.kotoyoseDesktop.toast` を false にする (Console はページの `Notification` に戻る)。
/// `failed` はトーストで出せなかった通知で、ページに渡して出させる。値は JSON として埋め込む。
pub fn toast_off_script(failed: Option<&Notification>) -> String {
    let failed = failed.map_or(serde_json::Value::Null, Notification::for_page);
    // JSON の文字列の中にだけ現れる文字を逃がす (古い JavaScript では行の区切りになる文字と、`<`)。
    let failed = failed
        .to_string()
        .replace('<', "\\u003c")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    format!("window.__kotoyoseToastOff&&window.__kotoyoseToastOff({failed});")
}

/// 新しい版の有無を Console に伝えるイベントの名前。
pub const UPDATE_EVENT: &str = "kotoyose:update";

/// 新しい版が入ったことを Console に伝える (`ready` が false なら取り下げ)。`check` があるときは、失うものが
/// 無ければ `update_idle` で答えてほしい。`failed` は再起動できなかったこと。このイベントを知らないページは
/// 何もしない。
pub fn update_script(ready: bool, check: Option<u64>, failed: bool) -> String {
    let detail = serde_json::json!({ "ready": ready, "check": check, "failed": failed });
    format!("window.dispatchEvent(new CustomEvent(\"{UPDATE_EVENT}\",{{detail:{detail}}}));")
}

/// Child の設定画面を開けなかったことを Console に伝える。理由は JSON 文字列として埋め込む。
pub fn child_failed_script(reason: &str) -> String {
    let reason = serde_json::to_string(reason).expect("string serializes");
    format!(
        "window.dispatchEvent(new CustomEvent(\"kotoyose:child-failed\",{{detail:{{reason:{reason}}}}}));"
    )
}

/// 開いているページが `target` と同じ Console の画面なら、読み込み直さずに場所だけを替えるスクリプト。
/// 別のページ (ログイン画面など) なら `None` で、呼ぶ側が `target` を読み込む。
pub fn open_in_place_script(current: &str, target: &str) -> Option<String> {
    let (page, fragment) = target.split_once('#')?;
    let current_page = current.split_once('#').map_or(current, |(page, _)| page);
    (current_page == page).then(|| {
        let fragment = serde_json::to_string(&format!("#{fragment}")).expect("string serializes");
        format!("location.hash={fragment};")
    })
}

/// サインイン時に開く設定を変えられなかったとき、欄を元に戻して理由を出すスクリプト。
pub fn setup_autostart_script(enabled: bool, message: &str) -> String {
    let message = serde_json::to_string(message).expect("string serializes");
    format!("window.__setupAutostart&&window.__setupAutostart({enabled},{message});")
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
        let html = setup_html(None, None, None);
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
    fn setup_page_has_the_sign_in_choice_only_when_the_launcher_exists() {
        for (autostart, initial) in [
            (None, "\"autostart\":null"),
            (Some(false), "\"autostart\":false"),
            (Some(true), "\"autostart\":true"),
        ] {
            let html = setup_html(None, None, autostart);
            assert!(html.contains(initial), "{initial}");
            // 欄は隠して置き、値があるときだけページが出す。
            assert!(html.contains("<label id=\"signin\" hidden>"));
            assert!(html.contains("Open when you sign in to Windows"));
        }
        assert!(setup_html(None, None, None).contains(r#"type: "set_autostart""#));
        assert!(crate::ipc::parse(r#"{"type":"set_autostart","enabled":false}"#).is_ok());
        assert_eq!(
            setup_autostart_script(false, "no\"pe"),
            "window.__setupAutostart&&window.__setupAutostart(false,\"no\\\"pe\");"
        );
    }

    #[test]
    fn setup_page_shows_the_current_url_and_the_reason() {
        let html = setup_html(
            Some("https://harness.example.com"),
            Some("Could not reach </script><b>"),
            None,
        );
        assert!(html.contains("https://harness.example.com"));
        assert!(html.contains("Could not reach \\u003c/script>\\u003cb>"));
        // 値に `</script>` が入っても、ページ中の script は 1 つのまま。
        assert_eq!(html.matches("</script>").count(), 1);
    }

    #[test]
    fn init_script_marks_the_window_and_the_toast_capability() {
        let script = init_script("2.6.0", false, true);
        assert!(script.contains("\"kotoyoseDesktop\""));
        assert!(script.contains("\"__kotoyoseToastOff\""));
        assert!(script.contains("})(\"2.6.0\",false,true);window.addEventListener('keydown'"));
        assert!(init_script("2.6.0", true, false).contains("})(\"2.6.0\",true,false);"));
        // `files` は、受け口を登録できた窓にだけ足す目印を読む。
        assert!(script.contains("get files() { return window.__kotoyoseDesktopFiles === true; }"));
        assert!(crate::place::FILES_MARK_SCRIPT.contains("\"__kotoyoseDesktopFiles\""));
        assert!(!script.contains("defineProperty(window,\"__kotoyoseDesktopFiles\""));
    }

    #[test]
    fn a_toast_that_could_not_be_shown_is_handed_to_the_page_as_data() {
        assert_eq!(
            toast_off_script(None),
            "window.__kotoyoseToastOff&&window.__kotoyoseToastOff(null);"
        );
        let notification = Notification {
            id: 7,
            kind: crate::ipc::NotifyKind::Question,
            conversation_title: Some("\"); alert(1); (\" </script> \u{2028}\u{2029}\\".into()),
            conversation_key: Some("chat:1".into()),
            tag: None,
        };
        let script = toast_off_script(Some(&notification));
        let json = script
            .strip_prefix("window.__kotoyoseToastOff&&window.__kotoyoseToastOff(")
            .and_then(|rest| rest.strip_suffix(");"))
            .unwrap();
        assert!(!json.contains('<') && !json.contains(['\u{2028}', '\u{2029}']));
        // 逃がしても、読み戻すと同じ値になる。
        let value: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "id": 7,
                "kind": "question",
                "conversation_title": notification.conversation_title,
                "conversation_key": "chat:1",
                "tag": null,
            })
        );
    }

    #[test]
    fn a_conversation_opens_in_place_only_on_the_same_console_page() {
        let target = "https://h.example.com/admin/ui#/chat/chat%3A1";
        assert_eq!(
            open_in_place_script("https://h.example.com/admin/ui#/usage", target).as_deref(),
            Some("location.hash=\"#/chat/chat%3A1\";")
        );
        assert!(open_in_place_script("https://h.example.com/admin/ui", target).is_some());
        for other in [
            "https://h.example.com/admin/login",
            "https://evil.example.com/admin/ui",
            "about:blank",
            "",
        ] {
            assert_eq!(open_in_place_script(other, target), None, "{other}");
        }
    }

    #[test]
    fn init_script_posts_open_setup_on_ctrl_shift_comma() {
        let script = init_script("2.6.0", false, true);
        assert!(script.contains("e.ctrlKey&&e.shiftKey"));
        assert!(script.contains("e.code==='Comma'"));
        // ipc が受け付ける本文と同じ。
        assert!(script.contains(r#"{"type":"open_setup"}"#));
        assert!(crate::ipc::parse(r#"{"type":"open_setup"}"#).is_ok());
    }

    #[test]
    fn the_update_is_handed_to_the_page_as_data() {
        assert_eq!(
            update_script(true, Some(3), false),
            "window.dispatchEvent(new CustomEvent(\"kotoyose:update\",{detail:{\"check\":3,\"failed\":false,\"ready\":true}}));"
        );
        assert!(update_script(false, None, false).contains("\"check\":null"));
    }

    #[test]
    fn a_child_failure_is_handed_to_the_page_as_data() {
        assert_eq!(
            child_failed_script("no\"pe"),
            "window.dispatchEvent(new CustomEvent(\"kotoyose:child-failed\",{detail:{reason:\"no\\\"pe\"}}));"
        );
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
