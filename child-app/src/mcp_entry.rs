//! policy.json の `mcp` の 1 件。画面が保存する形と手で書いた形の両方を読み、turn に渡す `McpServer` にする。
//!
//! 読み込みの検査 (`readable`) は緩くする。ここで断ると policy.json 全体が無効になり、関係のない turn まで止まる。
//! 直してほしいことは、保存のとき (`check`、`warning`) か、その MCP を使う turn (`server`) で伝える。
use anyhow::{Context, Result, ensure};
use kotoyose_domain::McpServer;
use reqwest::{
    Url,
    header::{HeaderName, HeaderValue},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// URL でつなぐ MCP か。`type` が無い項目は、v2.7 までの画面が保存したコマンドの MCP。
fn remote(spec: &Value) -> bool {
    matches!(spec["type"].as_str(), Some("http" | "sse"))
}

fn text_map(value: &Value) -> Option<BTreeMap<String, String>> {
    match value {
        Value::Null => Some(BTreeMap::new()),
        _ => serde_json::from_value(value.clone()).ok(),
    }
}

/// 値を取り出せる形か。
pub fn readable(spec: &Value) -> bool {
    let named = |key: &str| spec[key].as_str().is_some_and(|value| !value.is_empty());
    let target = if remote(spec) {
        named("url") && text_map(&spec["headers"]).is_some()
    } else {
        named("command")
            && spec["args"]
                .as_array()
                .is_some_and(|args| args.iter().all(Value::is_string))
            && text_map(&spec["env"]).is_some()
    };
    target && (spec["description"].is_null() || spec["description"].is_string())
}

fn http_url(value: &str) -> bool {
    Url::parse(value).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
}

/// 保存してよい内容か。エラー文に値は入れない (環境変数とヘッダーは秘密になりうる)。
pub fn check(name: &str, spec: &Value) -> Result<()> {
    ensure!(readable(spec), "Check the settings of MCP '{name}'.");
    let clean = |value: &str| !value.contains('\0');
    if remote(spec) {
        ensure!(
            spec["url"].as_str().is_some_and(http_url),
            "The URL of MCP '{name}' must start with http:// or https://."
        );
        let headers = text_map(&spec["headers"]).unwrap_or_default();
        ensure!(
            headers.iter().all(|(key, value)| {
                HeaderName::try_from(key.as_str()).is_ok()
                    && HeaderValue::try_from(value.as_str()).is_ok()
            }),
            "Check the headers of MCP '{name}'."
        );
        return Ok(());
    }
    let command = spec["command"].as_str().unwrap_or_default();
    ensure!(
        !command.trim().is_empty() && clean(command),
        "Check the command of MCP '{name}'."
    );
    ensure!(
        spec["args"]
            .as_array()
            .is_some_and(|args| args.iter().all(|arg| arg.as_str().is_some_and(clean))),
        "Check the arguments of MCP '{name}'."
    );
    let env = text_map(&spec["env"]).unwrap_or_default();
    ensure!(
        env.iter().all(|(key, value)| {
            !key.trim().is_empty() && clean(key) && !key.contains('=') && clean(value)
        }),
        "Check the environment variables of MCP '{name}'."
    );
    Ok(())
}

/// 保存はできるが、turn では動かない内容の知らせ。ほかの設定の保存まで止めないよう、エラーにはしない。
pub fn warning(name: &str, spec: &Value) -> Option<String> {
    url_as_command(spec).then(|| {
        format!(
            "MCP '{name}' has a URL as its command, so it can't start. Open it and choose Use HTTP."
        )
    })
}

fn url_as_command(spec: &Value) -> bool {
    !remote(spec)
        && spec["command"].as_str().is_some_and(|command| {
            let command = command.trim().to_ascii_lowercase();
            command.starts_with("http://") || command.starts_with("https://")
        })
}

/// v2.7 までの Child は `command` と `args` の無い項目があると policy.json 全体を無効にする。
/// 版を戻しても動くように、URL の MCP にも形だけ入れておく (この版は読まない)。
pub fn keep_readable_by_old_versions(spec: &mut Value) {
    if remote(spec) {
        spec["command"] = spec["url"].clone();
        spec["args"] = json!([]);
    }
}

/// turn に渡す形。知っている項目だけを取り出す (`description` や手で足した項目は `McpServer` が拒む)。
pub fn server(name: &str, spec: &Value) -> Result<McpServer> {
    ensure!(
        !url_as_command(spec),
        "MCP '{name}' on this Child has a URL as its command. In the Child app, open it under MCP servers and choose Use HTTP."
    );
    let invalid = || {
        format!(
            "MCP '{name}' on this Child isn't set up correctly. Open it in the Child app and save it again."
        )
    };
    ensure!(readable(spec), invalid());
    let text = |key: &str| spec[key].as_str().map(str::to_owned).with_context(invalid);
    if remote(spec) {
        let url = text("url")?;
        let headers = text_map(&spec["headers"]).with_context(invalid)?;
        return Ok(if spec["type"] == "sse" {
            McpServer::Sse { url, headers }
        } else {
            McpServer::Http { url, headers }
        });
    }
    Ok(McpServer::Stdio {
        command: text("command")?,
        args: serde_json::from_value(spec["args"].clone()).with_context(invalid)?,
        env: text_map(&spec["env"]).with_context(invalid)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire(spec: Value) -> Value {
        serde_json::to_value(server("tool", &spec).unwrap()).unwrap()
    }

    /// v2.7 までの画面は `type` を書かず、空の説明を `null` で保存した。
    #[test]
    fn an_entry_saved_by_an_older_settings_page_becomes_a_stdio_server() {
        for description in [Value::Null, json!("Files")] {
            let spec =
                json!({"command":"node","description":description,"args":["a.js"],"env":{"A":"1"}});
            check("tool", &spec).unwrap();
            assert_eq!(
                wire(spec),
                json!({"type":"stdio","command":"node","args":["a.js"],"env":{"A":"1"}})
            );
        }
    }

    #[test]
    fn a_url_server_keeps_its_headers_and_drops_what_the_driver_does_not_take() {
        let mut spec = json!({"type":"http","url":"http://localhost:8000/mcp","description":null,"headers":{"Authorization":"Bearer x"}});
        check("ue", &spec).unwrap();
        keep_readable_by_old_versions(&mut spec);
        // 前の版の検査: `command` は空でない文字列、`args` は文字列の配列。
        assert_eq!(spec["command"], "http://localhost:8000/mcp");
        assert_eq!(spec["args"], json!([]));
        check("ue", &spec).unwrap();
        assert_eq!(warning("ue", &spec), None);
        assert_eq!(
            wire(spec),
            json!({"type":"http","url":"http://localhost:8000/mcp","headers":{"Authorization":"Bearer x"}})
        );
        assert_eq!(
            wire(json!({"type":"sse","url":"http://localhost/sse"}))["type"],
            "sse"
        );
    }

    #[test]
    fn a_url_typed_as_a_command_says_how_to_fix_it() {
        let spec = json!({"command":" HTTP://localhost:8000/mcp","args":[],"description":null});
        assert!(readable(&spec));
        check("ue", &spec).unwrap();
        assert!(warning("ue", &spec).unwrap().contains("Use HTTP"));
        let error = server("ue", &spec).map(|_| ()).unwrap_err().to_string();
        assert!(error.contains("choose Use HTTP"), "{error}");
    }

    #[test]
    fn bad_values_are_refused_without_repeating_them() {
        for spec in [
            json!({"type":"http","url":"localhost:8000/mcp"}),
            json!({"type":"http","url":"file:///hidden-value"}),
            json!({"type":"http","url":""}),
            json!({"type":"http","url":"http://localhost/","headers":{"a b":"hidden-value"}}),
            json!({"type":"http","url":"http://localhost/","headers":{"A":"hidden-value\n"}}),
            json!({"command":"  ","args":[]}),
            json!({"command":"x","args":["\0"]}),
            json!({"command":"x","args":[],"env":{"A=B":"hidden-value"}}),
            json!({"command":"x"}),
        ] {
            let error = check("tool", &spec).unwrap_err().to_string();
            assert!(!error.contains("hidden-value"), "{error}");
        }
    }
}
