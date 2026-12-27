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
    assert_eq!(preview["inspection_offer"], json!(null));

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

    // 取り込んだ後でも調べ直せる。モデルが無ければ規則だけの結果になる。
    let id = list["sources"][0]["id"].as_str().unwrap();
    let (status, body) = post_json(&app, &format!("/admin/sources/{id}/inspect"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["inspection"]["risk"], "danger");
    // 本文なしの頼み方 (2.7.3) も、続きの頼み方も受ける。知らない範囲は断る。
    let path = format!("/admin/sources/{id}/inspect");
    let (status, _) = call(&app, "POST", &path, None, true).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = post_json(&app, &path, json!({"scope": "rest", "calls": 4})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["inspection"]["next"], json!([]));
    let (status, _) = post_json(&app, &path, json!({"scope": "everything"})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = post_json(&app, "/admin/sources/missing/inspect", json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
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

    let put = async |body| call(&app, "PUT", path, Some(body), true).await;
    let (status, body) = put(json!({"language": "ja", "instructions": " Look for miners. "})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["language"], "ja");
    assert_eq!(body["prompt"]["instructions"], "Look for miners.");
    assert!(
        body["prompt"]["after"]
            .as_str()
            .unwrap()
            .contains("in Japanese")
    );
    // 空の指示は既定に戻る。言語はそのまま。
    let (_, body) = put(json!({"instructions": ""})).await;
    assert_eq!(
        body["prompt"]["instructions"],
        body["prompt"]["default_instructions"]
    );
    assert_eq!(body["language"], "ja");
    for bad in [
        json!({"language": "fr"}),
        json!({"instructions": "a".repeat(4001)}),
    ] {
        assert_eq!(put(bad).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    }
}
