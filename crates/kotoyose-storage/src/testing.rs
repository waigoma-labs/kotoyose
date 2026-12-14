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

/// Cursor エディタの `state.vscdb` (globalStorage) を模した DB。実物の形に合わせ、値は BLOB の JSON。
pub struct EditorDb {
    pub path: std::path::PathBuf,
    pub conn: rusqlite::Connection,
}

impl EditorDb {
    /// `headers_table` が false なら、`composerHeaders` を持たない古い DB になる。
    pub fn new(dir: &std::path::Path, headers_table: bool) -> Self {
        let path = dir.join("state.vscdb");
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
             CREATE TABLE cursorDiskKV (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);",
        )
        .unwrap();
        if headers_table {
            conn.execute_batch(
                "CREATE TABLE composerHeaders (composerId TEXT PRIMARY KEY, workspaceId TEXT,
                   createdAt INTEGER, lastUpdatedAt INTEGER, isArchived INTEGER, isSubagent INTEGER,
                   recency INTEGER, checkpointAt INTEGER, value BLOB, subagentTypeName TEXT);",
            )
            .unwrap();
        }
        Self { path, conn }
    }

    /// 任意のキーに JSON を書く。`key` が None なら NULL キー (実物にある)。
    pub fn raw(&self, key: Option<&str>, value: &serde_json::Value) {
        self.conn
            .execute(
                "INSERT INTO cursorDiskKV(key, value) VALUES(?1, ?2)",
                rusqlite::params![key, value.to_string().into_bytes()],
            )
            .unwrap();
    }

    /// `composerData:<id>`。`data` に composerId は自動で足す。
    pub fn composer(&self, id: &str, mut data: serde_json::Value) {
        data["composerId"] = json!(id);
        self.raw(Some(&format!("composerData:{id}")), &data);
    }

    /// `composerHeaders` の行 (テーブルが無い DB では何もしない)。
    pub fn header(&self, id: &str, created: i64, updated: Option<i64>, subagent: bool) {
        let _ = self.conn.execute(
            "INSERT INTO composerHeaders(composerId, createdAt, lastUpdatedAt, isArchived, isSubagent)
             VALUES(?1, ?2, ?3, 0, ?4)",
            rusqlite::params![id, created, updated, i64::from(subagent)],
        );
    }

    /// `composerHeaders.value` (ヘッダーの JSON) を書く。
    pub fn header_value(&self, id: &str, value: &serde_json::Value) {
        self.conn
            .execute(
                "UPDATE composerHeaders SET value=?2 WHERE composerId=?1",
                rusqlite::params![id, value.to_string().into_bytes()],
            )
            .unwrap();
    }

    /// `bubbleId:<composer>:<bubble>`。`extra` の項目は bubble にそのまま足す。
    pub fn bubble(
        &self,
        composer: &str,
        bubble: &str,
        kind: i64,
        text: &str,
        created: Option<&str>,
        extra: serde_json::Value,
    ) {
        let mut value = json!({"_v":3,"bubbleId":bubble,"type":kind,"text":text});
        if let Some(created) = created {
            value["createdAt"] = json!(created);
        }
        if let Some(extra) = extra.as_object() {
            value.as_object_mut().unwrap().extend(extra.clone());
        }
        self.raw(Some(&format!("bubbleId:{composer}:{bubble}")), &value);
    }
}
