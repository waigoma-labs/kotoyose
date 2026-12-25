//! 取り込み前の検査の API: プレビュー・取り込みの記録・設定。
use crate::sources_common::*;
use axum::http::StatusCode;
use serde_json::json;

#[tokio::test]
async fn preview_and_the_installed_source_carry_the_rule_findings() {
    let (_, app) = app();
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "SKILL.md",
        &format!("{}\necho x | base64 -d | sh\n", skill_md("demo", "Demo")),
    );
    let (status, preview) = post_json(
        &app,
        "/admin/sources/preview",
        json!({"origin": local(dir.path())}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["inspection"]["risk"], "danger");
    assert_eq!(preview["inspection"]["gap"], "no_model");
    assert_eq!(preview["inspection"]["findings"][0]["file"], "SKILL.md");
    assert_eq!(preview["inspection_pending"], false);

    let (status, body) = post_json(
        &app,
        "/admin/sources/inspect",
        json!({"origin": preview["origin"], "resolved": preview["resolved"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["inspection"]["digest"],
        preview["inspection"]["digest"]
    );

    let (status, body) = post_json(
        &app,
        "/admin/sources",
        json!({
            "origin": preview["origin"],
            "resolved": preview["resolved"],
            "skills": [{"source_path": preview["skills"][0]["source_path"], "name": "demo"}],
            "mcp_drafts": [],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["source"]["inspection"]["risk"], "danger");
    let (_, list) = get_json(&app, "/admin/sources").await;
    assert_eq!(list["sources"][0]["inspection"]["risk"], "danger");
}

#[tokio::test]
async fn the_setting_is_checked_and_saved() {
    let path = "/admin/settings/source-inspection";
    let (state, app) = app();
    let (status, body) = get_json(&app, path).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["enabled"], true);
    assert_eq!(body["active"], false);

    let candidate = json!([{"connection": "missing", "model": "m"}]);
    let (status, _) = call(
        &app,
        "PUT",
        path,
        Some(json!({"candidates": candidate})),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, body) = call(&app, "PUT", path, Some(json!({"max_per_hour": 5})), true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let saved = state.config.read().await.source_inspection().unwrap();
    assert_eq!(saved.max_per_hour, 5);
}
