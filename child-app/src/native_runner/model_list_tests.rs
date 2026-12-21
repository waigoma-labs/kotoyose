//! `model_list`: ポリシー外の adapter は `unsupported`、成功と失敗は決まった形の応答になる。
use super::run;
use crate::{
    frame::{Frame, Operation},
    runner::Event,
    state::Policy,
};
use serde_json::{Value, json};
use std::path::Path;
use tokio::sync::mpsc;

fn policy(adapters: &[&str]) -> Policy {
    Policy {
        adapters: adapters
            .iter()
            .map(|adapter| (*adapter).to_owned())
            .collect(),
        ..Policy::default()
    }
}

async fn ask(home: &Path, policy: &Policy, payload: Value) -> Frame {
    let (tx, mut rx) = mpsc::channel(4);
    run(&tx, 7, home, "fingerprint", policy, &payload)
        .await
        .unwrap();
    match rx.recv().await {
        Some(Event::Read(Ok(Some(frame)))) => frame,
        _ => panic!("no frame emitted"),
    }
}

fn assert_error(frame: &Frame, kind: &str) {
    assert_eq!(frame.envelope.kind, "model_list_error");
    assert_eq!(frame.payload().unwrap(), json!({ "kind": kind }));
}

#[tokio::test]
async fn an_unreadable_request_is_failed_without_touching_a_cli() {
    let home = tempfile::tempdir().unwrap();
    for payload in [
        json!({}),
        json!({"provider": "cursor-cli"}),
        json!("acp"),
        json!({"driver": 3}),
    ] {
        let frame = ask(home.path(), &policy(&["claude", "codex"]), payload).await;
        assert_error(&frame, "failed");
    }
}

#[test]
fn the_windows_listing_environment_matches_what_the_turn_wrapper_passes_on() {
    let parent = |key: &str| -> Option<std::ffi::OsString> {
        match key {
            "USERPROFILE" => Some("C:\\Users\\me".into()),
            "CODEX_HOME" => Some("C:\\codex".into()),
            "CURSOR_CONFIG_DIR" => Some("C:\\cursor".into()),
            "HOME" => Some("C:\\ignored".into()),
            _ => None,
        }
    };
    let env: std::collections::BTreeMap<_, _> = super::inherited_env(parent).into_iter().collect();
    // HOME は、親に何があっても USERPROFILE で上書きする (`acp_data_env` と同じ)。
    assert_eq!(env["HOME"], "C:\\Users\\me");
    assert_eq!(env["CODEX_HOME"], "C:\\codex");
    assert_eq!(env["CURSOR_CONFIG_DIR"], "C:\\cursor");
    // 親に無いものは足さない。
    assert!(!env.contains_key("GROK_HOME") && !env.contains_key("CLAUDE_CONFIG_DIR"));
    // USERPROFILE が無ければ HOME も足さない。
    let none: Vec<_> = super::inherited_env(|_| None);
    assert!(none.is_empty());
}

#[test]
fn features_include_model_list() {
    assert!(
        super::super::features("linux-x64", false).contains(&kotoyose_protocol::MODEL_LIST_FEATURE)
    );
    assert_eq!(kotoyose_protocol::MODEL_LIST_FEATURE, "model-list/1");
}

#[test]
fn model_list_terminal_kinds() {
    let op = Operation::ModelList;
    assert_eq!(Operation::start("model_list"), Some(op));
    assert_eq!(op.cancel(), "model_list_cancel");
    assert_eq!(op.output("model_list_result"), Some(true));
    assert_eq!(op.output("model_list_error"), Some(true));
    assert_eq!(op.output("result"), None);
}

#[tokio::test]
async fn adapters_outside_the_policy_are_unsupported() {
    let home = tempfile::tempdir().unwrap();
    // 何も有効でない / 別の adapter だけが有効なら、どの driver も受け付けない。
    for (adapters, driver, provider) in [
        (vec![], "claude", ""),
        (vec![], "codex.app-server", ""),
        (vec![], "acp", "cursor-cli"),
        (vec!["codex"], "claude.agent-sdk", ""),
        (vec!["claude"], "codex", ""),
        (vec!["claude"], "acp", "agy-cli"),
        (vec!["cursor-cli"], "acp", "agy-cli"),
        // 一覧の取れない driver / provider は、有効でも unsupported。
        (vec!["openai", "claude"], "openai", ""),
        (vec!["claude"], "acp", "claude-cli"),
        (vec!["claude"], "unknown", ""),
    ] {
        let frame = ask(
            home.path(),
            &policy(&adapters),
            json!({"driver": driver, "provider": provider}),
        )
        .await;
        assert_error(&frame, "unsupported");
    }
}

#[tokio::test]
async fn adapter_aliases_reach_the_cli() {
    let home = tempfile::tempdir().unwrap();
    // 存在しない CLI を指定して、起動できなければ unavailable (= ポリシーは通った)。
    std::fs::write(
        home.path().join("app.json"),
        json!({"provider_installs": {
            "claude-cli": {"source": "custom", "custom_path": "/nonexistent/claude"},
            "codex-cli": {"source": "custom", "custom_path": "/nonexistent/codex"},
        }})
        .to_string(),
    )
    .unwrap();
    for (adapter, driver) in [
        ("claude", "claude.agent-sdk"),
        ("claude.agent", "claude"),
        ("claude.agent-sdk", "claude.agent"),
        ("codex", "codex.app-server"),
        ("codex.app_server", "codex"),
        ("codex.app-server", "codex.app_server"),
    ] {
        let frame = ask(
            home.path(),
            &policy(&[adapter]),
            json!({"driver": driver, "provider": ""}),
        )
        .await;
        assert_error(&frame, "unavailable");
    }
}

#[cfg(unix)]
mod with_scripts {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(dir: &Path, name: &str, body: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn install(home: &Path, id: &str, path: &str) {
        std::fs::write(
            home.join("app.json"),
            json!({"provider_installs": {id: {"source": "custom", "custom_path": path}}})
                .to_string(),
        )
        .unwrap();
    }

    fn approve(home: &Path, id: &str, capability: &str) {
        let approved = home.join("provider-declarations/approved");
        std::fs::create_dir_all(&approved).unwrap();
        let row = kotoyose_protocol::bundled_declarations()
            .into_iter()
            .find(|row| row.id == id)
            .unwrap();
        std::fs::write(
            approved.join(format!("{id}.json")),
            json!({
                "document": row.document,
                "sha256": row.sha256,
                "host_fingerprint": "fingerprint",
                "platform": crate::declarations::platform_key(),
                "capability": capability,
            })
            .to_string(),
        )
        .unwrap();
    }

    /// 実行されたら印のファイルを書く CLI。
    fn marker_script(dir: &Path) -> (String, std::path::PathBuf) {
        let marker = dir.join("ran");
        let bin = script(
            dir,
            "marker",
            &format!("touch {}\nexit 1", marker.display()),
        );
        (bin, marker)
    }

    /// 初期化 → initialized → model/list の順に答える最小の codex app-server。
    const CODEX_BODY: &str = "[ \"$1\" = app-server ] || exit 3\nread l\necho '{\"id\":1,\"result\":{}}'\nread l\nread l\necho '{\"id\":2,\"result\":{\"data\":[{\"id\":\"gpt-6.3-astra\",\"displayName\":\"GPT-6.3-Astra\",\"hidden\":false},{\"id\":\"gpt-plain\",\"hidden\":false}],\"nextCursor\":null}}'\nsleep 1";

    #[tokio::test]
    async fn success_carries_ids_and_optional_labels() {
        let home = tempfile::tempdir().unwrap();
        let bin = script(home.path(), "codex", CODEX_BODY);
        install(home.path(), "codex-cli", &bin);
        let frame = ask(
            home.path(),
            &policy(&["codex.app-server"]),
            json!({"driver": "codex", "provider": "codex"}),
        )
        .await;
        assert_eq!(frame.envelope.kind, "model_list_result");
        assert_eq!(
            frame.payload().unwrap(),
            json!({"models": [
                {"id": "gpt-6.3-astra", "label": "GPT-6.3-Astra"},
                {"id": "gpt-plain"},
            ]})
        );
    }

    #[tokio::test]
    async fn a_failing_cli_is_reported_as_failed_without_its_output() {
        let home = tempfile::tempdir().unwrap();
        let bin = script(home.path(), "codex", "echo secret-token >&2\nexit 1");
        install(home.path(), "codex-cli", &bin);
        let frame = ask(
            home.path(),
            &policy(&["codex"]),
            json!({"driver": "codex", "provider": "codex"}),
        )
        .await;
        assert_error(&frame, "failed");
        assert!(!frame.body.contains("secret"));
    }

    #[tokio::test]
    async fn acp_providers_resolve_through_the_approved_declaration() {
        let home = tempfile::tempdir().unwrap();
        let approved = home.path().join("provider-declarations/approved");
        std::fs::create_dir_all(&approved).unwrap();
        let row = kotoyose_protocol::bundled_declarations()
            .into_iter()
            .find(|row| row.id == "agy-cli")
            .unwrap();
        std::fs::write(
            approved.join("agy-cli.json"),
            json!({
                "document": row.document,
                "sha256": row.sha256,
                "host_fingerprint": "fingerprint",
                "platform": crate::declarations::platform_key(),
                "capability": "read",
            })
            .to_string(),
        )
        .unwrap();
        let bin = script(
            home.path(),
            "agy",
            "[ \"$1\" = models ] || exit 3\nprintf 'gemini-4-hydrogen-high\\tGemini 4 Hydrogen (High)\\n'",
        );
        install(home.path(), "agy-cli", &bin);
        let expected = json!({"models": [
            {"id": "gemini-4-hydrogen-high", "label": "Gemini 4 Hydrogen (High)"},
        ]});
        // 宣言の id でも、旧来の短い名前でも、宣言の別名を許可していれば通る。
        for (adapter, provider) in [("agy-cli", "agy-cli"), ("agy-cli", "antigravity")] {
            let frame = ask(
                home.path(),
                &policy(&[adapter]),
                json!({"driver": "acp", "provider": provider}),
            )
            .await;
            assert_eq!(frame.envelope.kind, "model_list_result", "{provider}");
            assert_eq!(frame.payload().unwrap(), expected);
        }
        // 別の ACP の adapter しか有効でなければ unsupported。
        let frame = ask(
            home.path(),
            &policy(&["cursor-cli"]),
            json!({"driver": "acp", "provider": "agy-cli"}),
        )
        .await;
        assert_error(&frame, "unsupported");
    }

    #[tokio::test]
    async fn an_unapproved_acp_declaration_is_unavailable_and_never_runs_the_cli() {
        let home = tempfile::tempdir().unwrap();
        let (bin, marker) = marker_script(home.path());
        install(home.path(), "cursor-cli", &bin);
        // ポリシーは通るが、宣言の承認が無い。
        let frame = ask(
            home.path(),
            &policy(&["cursor-cli"]),
            json!({"driver": "acp", "provider": "cursor-cli"}),
        )
        .await;
        assert_error(&frame, "unavailable");
        assert!(!marker.exists(), "an unapproved CLI must not be executed");
    }

    #[tokio::test]
    async fn declarations_the_turn_rejects_for_isolation_are_unsupported_for_listing() {
        let home = tempfile::tempdir().unwrap();
        let grok = kotoyose_protocol::bundled_declarations()
            .into_iter()
            .find(|row| row.id == "grok-build")
            .unwrap();
        assert!(
            grok.isolation.is_some(),
            "the fixture needs an isolated declaration"
        );
        approve(home.path(), "grok-build", "read");
        let (bin, marker) = marker_script(home.path());
        install(home.path(), "grok-build", &bin);
        let frame = ask(
            home.path(),
            &policy(&["grok-build"]),
            json!({"driver": "acp", "provider": "grok-build"}),
        )
        .await;
        assert_error(&frame, "unsupported");
        assert!(!marker.exists());
    }

    const CLAUDE_BODY: &str = "[ \"$*\" = \"--output-format stream-json --input-format stream-json --verbose --setting-sources  --strict-mcp-config\" ] || exit 4\nread l\necho '{\"type\":\"system\"}'\necho '{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"init\",\"response\":{\"models\":[{\"value\":\"default\",\"resolvedModel\":\"claude-opus-5-5\"},{\"value\":\"opus\",\"resolvedModel\":\"claude-opus-5-5\",\"displayName\":\"Opus 5.5\"}]}}}'\nsleep 1";

    #[tokio::test]
    async fn claude_lists_through_the_resolved_binary() {
        let home = tempfile::tempdir().unwrap();
        let bin = script(home.path(), "claude", CLAUDE_BODY);
        install(home.path(), "claude-cli", &bin);
        let frame = ask(
            home.path(),
            &policy(&["claude.agent-sdk"]),
            json!({"driver": "claude", "provider": "claude"}),
        )
        .await;
        assert_eq!(frame.envelope.kind, "model_list_result");
        let payload = frame.payload().unwrap();
        assert_eq!(payload["models"].as_array().unwrap().len(), 1);
        assert_eq!(payload["models"][0]["id"], "claude-opus-5-5");
        // provider は省略してもよい。
        let frame = ask(
            home.path(),
            &policy(&["claude"]),
            json!({"driver": "claude.agent"}),
        )
        .await;
        assert_eq!(frame.envelope.kind, "model_list_result");
    }

    #[tokio::test]
    async fn an_oversized_listing_is_cut_to_the_protocol_bound() {
        // 長さの上限は `ModelListResult::bounded` が持つ (protocol のテスト)。
        // ここでは CLI の出力が上限を超える件数でも、返る件数が収まることを確かめる。
        use kotoyose_protocol::MAX_MODEL_LIST_ENTRIES;
        let home = tempfile::tempdir().unwrap();
        let body = "read l\necho '{\"id\":1,\"result\":{}}'\nread l\nread l\nprintf '{\"id\":2,\"result\":{\"data\":[{\"id\":\"m-first\",\"hidden\":false}'\ni=0\nwhile [ $i -lt 700 ]; do printf ',{\"id\":\"m%d\",\"hidden\":false}' $i; i=$((i+1)); done\nprintf '],\"nextCursor\":null}}\\n'\nsleep 1";
        let bin = script(home.path(), "codex", body);
        install(home.path(), "codex-cli", &bin);
        let frame = ask(
            home.path(),
            &policy(&["codex"]),
            json!({"driver": "codex", "provider": "codex"}),
        )
        .await;
        assert_eq!(frame.envelope.kind, "model_list_result");
        let models = frame.payload().unwrap()["models"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(models.len(), MAX_MODEL_LIST_ENTRIES);
        assert_eq!(models[0]["id"], "m-first");
        assert_eq!(models[1]["id"], "m0");
    }
}
