//! Test-only builders shared with other crates (hidden from the docs).
use serde_json::json;

/// 参照 field 番号と中身の組から、Cursor の store.db を作る。blob は 1 つ 1 メッセージ。
pub fn cursor_store(
    dir: &std::path::Path,
    meta: serde_json::Value,
    refs: &[(u8, serde_json::Value)],
) -> std::path::PathBuf {
    let path = dir.join("store.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE meta(key TEXT,value TEXT);CREATE TABLE blobs(id TEXT,data BLOB);",
    )
    .unwrap();
    let root = "00".repeat(32);
    let mut meta = meta;
    if meta.get("agentId").is_none() {
        meta["agentId"] = json!("cursor-id");
    }
    meta["latestRootBlobId"] = json!(root);
    conn.execute(
        "INSERT INTO meta VALUES('0',?1)",
        [hex::encode(meta.to_string())],
    )
    .unwrap();
    let mut root_data = vec![];
    for (i, (field, message)) in refs.iter().enumerate() {
        let id = [u8::try_from(i + 1).unwrap(); 32];
        root_data.extend([(field << 3) | 2, 32]);
        root_data.extend(id);
        conn.execute(
            "INSERT INTO blobs VALUES(?1,?2)",
            rusqlite::params![hex::encode(id), message.to_string().into_bytes()],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO blobs VALUES(?1,?2)",
        rusqlite::params![root, root_data],
    )
    .unwrap();
    path
}
