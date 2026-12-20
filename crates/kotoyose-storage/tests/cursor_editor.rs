use kotoyose_storage::importer::cursor_editor::{
    ComposerUnit, OpenMode, SETTLE_MS, composer_status, list_composers, open_mode, parse_composer,
    status_settled,
};
use kotoyose_storage::testing::EditorDb;
use serde_json::json;
use std::path::Path;

const BASE: i64 = 1_796_021_315_000;

fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap()
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

fn at(db: &EditorDb, composer: &str, bubble: &str, kind: i64, text: &str, ms: i64) {
    db.bubble(composer, bubble, kind, text, Some(&iso(ms)), json!({}));
}

/// 実物の形を縮めた DB。headers の順は key の順と違い、tool の副レコードと NULL キーを含む。
fn scenario(dir: &Path, headers_table: bool) -> EditorDb {
    let db = EditorDb::new(dir, headers_table);
    db.conn.execute_batch("BEGIN").unwrap();
    // ca: headers の順で並べる。key 順 (a1 a2 a3 u1 u2) とは違う。
    db.composer(
        "ca",
        json!({"_v":13,"name":"  Alpha   chat ","createdAt":BASE,"lastUpdatedAt":BASE+60_000,
            "modelConfig":{"modelName":"default"},
            "fullConversationHeadersOnly":[
                {"bubbleId":"u1","type":1},{"bubbleId":"a1","type":2},{"bubbleId":"ghost","type":2},
                {"bubbleId":"u2","type":1},{"bubbleId":"a2","type":2},{"bubbleId":"a3","type":2}]}),
    );
    db.header("ca", BASE, Some(BASE + 60_000), false);
    at(&db, "ca", "u1", 1, "first q", BASE + 1_000);
    db.bubble(
        "ca",
        "a1",
        2,
        "first a",
        Some(&iso(BASE + 2_000)),
        json!({"modelInfo":{"modelName":"claude-4.5-sonnet-thinking"},"tokenCount":{"inputTokens":10,"outputTokens":5}}),
    );
    at(
        &db,
        "ca",
        "u2",
        1,
        "second q with sk-abcdef123456",
        BASE + 3_000,
    );
    db.bubble(
        "ca",
        "a2",
        2,
        "",
        Some(&iso(BASE + 4_000)),
        json!({"toolFormerData":{"name":"read"},"tokenCount":{"inputTokens":0,"outputTokens":0}}),
    );
    at(&db, "ca", "a3", 2, "second a", BASE + 5_000);
    // 本文を持たない副レコードと別種のキー。
    db.raw(
        Some("bubbleId:ca:a1/t:0"),
        &json!({"type":2,"text":"TOOL SUB-RECORD"}),
    );
    db.raw(
        Some("bubbleId:ca:a2/s:1"),
        &json!({"type":2,"text":"STEP SUB-RECORD"}),
    );
    db.raw(Some("bubbleId:task9:x"), &json!({"type":1,"text":"TASK"}));
    db.raw(None, &json!({"stray":true}));
    db.raw(Some("agentKv:blob:1"), &json!({"ignored":true}));

    // cb: headers が空。bubble の createdAt 順 (key 順 aa bb yy zz とは違う)。
    db.composer(
        "cb",
        json!({"_v":16,"createdAt":BASE+10_000,"modelConfig":{"modelName":"gpt-5.2"},
            "fullConversationHeadersOnly":[]}),
    );
    db.header("cb", BASE + 10_000, None, false);
    at(&db, "cb", "zz", 1, "cb first", BASE + 11_000);
    at(&db, "cb", "aa", 2, "cb answer", BASE + 12_000);
    at(&db, "cb", "yy", 1, "cb second", BASE + 13_000);
    at(&db, "cb", "bb", 2, "cb second answer", BASE + 14_000);
    // cg: bubble に時刻が無い。composer の createdAt + ターン番号 (秒) を使う。
    db.composer(
        "cg",
        json!({"createdAt":BASE+80_000,"fullConversationHeadersOnly":[]}),
    );
    db.header("cg", BASE + 80_000, None, false);
    for (i, kind) in [1, 2, 1, 2].into_iter().enumerate() {
        db.bubble(
            "cg",
            &format!("k{i}"),
            kind,
            &format!("cg {i}"),
            None,
            json!({}),
        );
    }

    // cs: composerData の subagentInfo。cs2: composerHeaders.isSubagent だけ。
    db.composer(
        "cs",
        json!({"createdAt":BASE+20_000,"subagentInfo":{"parentComposerId":"ca","subagentTypeName":"explore"},
            "modelConfig":{"modelName":"premium"}}),
    );
    db.header("cs", BASE + 20_000, Some(BASE + 21_000), false);
    at(&db, "cs", "u", 1, "sub q", BASE + 20_500);
    at(&db, "cs", "a", 2, "sub a", BASE + 21_000);
    db.composer("cs2", json!({"createdAt":BASE+30_000}));
    db.header("cs2", BASE + 30_000, None, true);
    at(&db, "cs2", "u", 1, "sub2 q", BASE + 30_500);

    // cd: 下書き。ce: user の発話が無い。
    db.composer("cd", json!({"createdAt":BASE+40_000,"isDraft":true}));
    db.header("cd", BASE + 40_000, None, false);
    at(&db, "cd", "u", 1, "draft text", BASE + 40_500);
    db.composer("ce", json!({"createdAt":BASE+50_000}));
    db.header("ce", BASE + 50_000, None, false);
    at(&db, "ce", "a", 2, "answer without question", BASE + 50_500);
    // 本文の空の user bubble だけの composer。
    db.composer("cf", json!({"createdAt":BASE+60_000}));
    db.header("cf", BASE + 60_000, None, false);
    at(&db, "cf", "u", 1, "   ", BASE + 60_500);
    // bubble の無い composer は単位にならない。
    db.composer("cz", json!({"createdAt":BASE+70_000}));
    db.header("cz", BASE + 70_000, None, false);
    db.conn.execute_batch("COMMIT").unwrap();
    db
}

fn unit(units: &[ComposerUnit], id: &str) -> ComposerUnit {
    units.iter().find(|u| u.id == id).cloned().unwrap()
}

#[test]
fn composers_are_listed_newest_first_with_cheap_fields_only() {
    let dir = tempfile::tempdir().unwrap();
    let db = scenario(dir.path(), true);
    let units = list_composers(&db.path).unwrap();
    let ids: Vec<_> = units.iter().map(|u| u.id.as_str()).collect();
    // cz は bubble が無いので無い。ca は更新時刻 (BASE+60s) で並び、cf と同時刻なので id 順。
    assert_eq!(ids, ["cg", "ca", "cf", "ce", "cd", "cs2", "cs", "cb"]);
    let ca = unit(&units, "ca");
    assert_eq!((ca.created_ms, ca.updated_ms), (BASE, BASE + 60_000));
    // bubble キーの数。副レコードも数える (変化の検知だけに使う)。
    assert_eq!(ca.bubbles, 7);
    assert_eq!(
        ca.fingerprint(),
        (u128::try_from(BASE + 60_000).unwrap() * 1_000_000, 7)
    );
    assert!(unit(&units, "cs2").is_subagent);
    assert!(!ca.is_subagent);
}

#[test]
fn a_db_without_composer_headers_lists_composer_data_and_leaves_drafts_out() {
    let dir = tempfile::tempdir().unwrap();
    let db = scenario(dir.path(), false);
    let units = list_composers(&db.path).unwrap();
    let ids: Vec<_> = units.iter().map(|u| u.id.as_str()).collect();
    assert_eq!(ids, ["cg", "ca", "cf", "ce", "cs2", "cs", "cb"]);
    let ca = unit(&units, "ca");
    assert_eq!(
        (ca.created_ms, ca.updated_ms, ca.bubbles),
        (BASE, BASE + 60_000, 7)
    );
    // composerHeaders が無いので、subagent は subagentInfo だけで決まる。
    assert!(unit(&units, "cs").is_subagent);
    assert!(!unit(&units, "cs2").is_subagent);
    let turns = parse_composer(&db.path, &ca).unwrap();
    assert_eq!(turns.len(), 2);
}

#[test]
fn headers_decide_the_order_and_tool_records_never_become_text() {
    let dir = tempfile::tempdir().unwrap();
    let db = scenario(dir.path(), true);
    let ca = unit(&list_composers(&db.path).unwrap(), "ca");
    let turns = parse_composer(&db.path, &ca).unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].prompt, "first q");
    assert_eq!(turns[0].response, "first a");
    assert_eq!(turns[0].model, "claude-4.5-sonnet-thinking");
    assert_eq!(
        (turns[0].tokens_in, turns[0].tokens_out),
        (Some(10), Some(5))
    );
    // 空の assistant (tool だけ) は飛ばし、残りの本文を足す。redaction も効く。
    assert_eq!(turns[1].prompt, "second q with [REDACTED]");
    assert_eq!(turns[1].response, "second a");
    // default は実在のモデルではない。トークン合計 0 は None。
    assert_eq!(turns[1].model, "unknown");
    assert_eq!((turns[1].tokens_in, turns[1].tokens_out), (None, None));
    assert_eq!((turns[0].turn_index, turns[1].turn_index), (0, 1));
    for turn in &turns {
        assert_eq!(turn.source_kind, "cursor");
        assert_eq!(turn.session_id, "ca");
        assert_eq!(turn.session_title.as_deref(), Some("Alpha chat"));
        assert!(!turn.is_subagent);
        assert_eq!(turn.launcher, None);
        assert!(!turn.response.contains("SUB-RECORD") && !turn.response.contains("TASK"));
    }
    assert_eq!(turns[0].received_at.timestamp_millis(), BASE + 1_000);
    // completed_at は最後の assistant bubble (本文が空でも) の時刻。
    assert_eq!(turns[0].completed_at.timestamp_millis(), BASE + 2_000);
    assert_eq!(turns[1].completed_at.timestamp_millis(), BASE + 5_000);
}

#[test]
fn without_headers_bubbles_follow_created_at_not_key_order() {
    let dir = tempfile::tempdir().unwrap();
    let db = scenario(dir.path(), true);
    let cb = unit(&list_composers(&db.path).unwrap(), "cb");
    let turns = parse_composer(&db.path, &cb).unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(
        (turns[0].prompt.as_str(), turns[0].response.as_str()),
        ("cb first", "cb answer")
    );
    assert_eq!(
        (turns[1].prompt.as_str(), turns[1].response.as_str()),
        ("cb second", "cb second answer")
    );
    assert_eq!(turns[0].model, "gpt-5.2");
    assert_eq!(turns[0].session_title, None);
    assert_eq!(turns[0].received_at.timestamp_millis(), BASE + 11_000);
    assert_eq!(turns[1].completed_at.timestamp_millis(), BASE + 14_000);
}

#[test]
fn missing_stamps_fall_back_to_the_composer_time_plus_turn_number_every_time() {
    let dir = tempfile::tempdir().unwrap();
    let db = scenario(dir.path(), true);
    let cg = unit(&list_composers(&db.path).unwrap(), "cg");
    let turns = parse_composer(&db.path, &cg).unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].received_at.timestamp_millis(), BASE + 80_000);
    assert_eq!(turns[1].received_at.timestamp_millis(), BASE + 81_000);
    assert_eq!(turns[0].completed_at, turns[0].received_at);
    assert_eq!(turns[0].response, "cg 1");
    let again = parse_composer(&db.path, &cg).unwrap();
    let stamps = |t: &[kotoyose_storage::ImportedTurn]| -> Vec<_> {
        t.iter()
            .map(|t| (t.received_at, t.completed_at, t.prompt.clone()))
            .collect()
    };
    assert_eq!(stamps(&turns), stamps(&again));
}

#[test]
fn subagents_drafts_and_empty_composers_are_filed_correctly() {
    let dir = tempfile::tempdir().unwrap();
    let db = scenario(dir.path(), true);
    let units = list_composers(&db.path).unwrap();
    let parse = |id: &str| parse_composer(&db.path, &unit(&units, id)).unwrap();
    let cs = parse("cs");
    assert_eq!(cs.len(), 1);
    assert!(cs[0].is_subagent);
    // premium も実在のモデルではない。
    assert_eq!(cs[0].model, "unknown");
    // composerHeaders.isSubagent だけでも subagent。assistant が無ければ completed は received。
    let cs2 = parse("cs2");
    assert!(cs2[0].is_subagent);
    assert_eq!(cs2[0].response, "");
    assert_eq!(cs2[0].completed_at, cs2[0].received_at);
    assert!(parse("cd").is_empty());
    assert!(parse("ce").is_empty());
    assert!(parse("cf").is_empty());
}

#[test]
fn a_changed_composer_changes_its_fingerprint_and_only_that_one() {
    let dir = tempfile::tempdir().unwrap();
    let db = scenario(dir.path(), true);
    let before = list_composers(&db.path).unwrap();
    at(&db, "ca", "u3", 1, "third q", BASE + 70_000);
    db.conn
        .execute(
            "UPDATE composerHeaders SET lastUpdatedAt=?1 WHERE composerId='ca'",
            [BASE + 70_000],
        )
        .unwrap();
    let after = list_composers(&db.path).unwrap();
    for id in ["cb", "cs", "cs2"] {
        assert_eq!(
            unit(&before, id).fingerprint(),
            unit(&after, id).fingerprint()
        );
    }
    assert_ne!(
        unit(&before, "ca").fingerprint(),
        unit(&after, "ca").fingerprint()
    );
    // headers には無い bubble は table にあっても読まない。
    assert_eq!(
        parse_composer(&db.path, &unit(&after, "ca")).unwrap().len(),
        2
    );
}

fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn reading_never_creates_wal_or_shm_files_next_to_the_database() {
    let dir = tempfile::tempdir().unwrap();
    let db = scenario(dir.path(), true);
    let path = db.path.clone();
    drop(db);
    // WAL モードの DB も、閉じたあとは -wal と -shm が無い。
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    drop(conn);
    assert_eq!(files(dir.path()), ["state.vscdb"]);
    let units = list_composers(&path).unwrap();
    for u in &units {
        parse_composer(&path, u).unwrap();
    }
    assert_eq!(files(dir.path()), ["state.vscdb"]);
}

#[test]
fn rows_still_in_the_wal_are_visible_while_cursor_is_running() {
    let dir = tempfile::tempdir().unwrap();
    let db = scenario(dir.path(), true);
    db.conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    // 自動 checkpoint を止め、新しい bubble を WAL にだけ置く。
    db.conn
        .pragma_update(None, "wal_autocheckpoint", 0)
        .unwrap();
    at(&db, "ca", "u3", 1, "in the wal", BASE + 80_000);
    db.conn
        .execute(
            "UPDATE cursorDiskKV SET value=?1 WHERE key='composerData:ca'",
            [
                json!({"createdAt":BASE,"fullConversationHeadersOnly":[{"bubbleId":"u3"}]})
                    .to_string()
                    .into_bytes(),
            ],
        )
        .unwrap();
    assert!(dir.path().join("state.vscdb-wal").exists());
    let ca = unit(&list_composers(&db.path).unwrap(), "ca");
    let turns = parse_composer(&db.path, &ca).unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].prompt, "in the wal");
}

#[test]
fn a_file_that_is_not_a_cursor_db_or_has_no_kv_table_is_an_error_or_empty() {
    let dir = tempfile::tempdir().unwrap();
    let empty = dir.path().join("empty.vscdb");
    rusqlite::Connection::open(&empty)
        .unwrap()
        .execute_batch("CREATE TABLE ItemTable(key TEXT, value BLOB);")
        .unwrap();
    assert!(list_composers(&empty).unwrap().is_empty());
    let junk = dir.path().join("junk.vscdb");
    std::fs::write(
        &junk,
        b"not sqlite at all, just text that is long enough to be a header",
    )
    .unwrap();
    assert!(list_composers(&junk).is_err());
}

#[test]
fn the_open_mode_never_uses_immutable_for_rollback_and_only_for_incomplete_wal_sets() {
    use OpenMode::{Immutable, Plain};
    // (wal_mode, -wal, -shm)。ロールバックは -journal の有無に関わらず通常。
    for (wal_mode, wal, shm, expected) in [
        (false, false, false, Plain),
        (false, true, true, Plain),
        (false, true, false, Plain),
        (true, true, true, Plain),
        (true, true, false, Immutable),
        (true, false, true, Immutable),
        (true, false, false, Immutable),
    ] {
        assert_eq!(
            open_mode(wal_mode, wal, shm),
            expected,
            "{wal_mode} {wal} {shm}"
        );
    }
}

#[test]
fn a_rollback_journal_database_is_read_without_side_files() {
    let dir = tempfile::tempdir().unwrap();
    let db = scenario(dir.path(), true);
    let mode: String = db
        .conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
    let path = db.path.clone();
    drop(db);
    for u in &list_composers(&path).unwrap() {
        parse_composer(&path, u).unwrap();
    }
    assert_eq!(files(dir.path()), ["state.vscdb"]);
}

#[test]
fn composers_only_in_composer_data_are_listed_next_to_the_headers_and_status_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let db = scenario(dir.path(), true);
    // ヘッダーの無い composer (古い会話) と、下書き。
    db.composer(
        "old1",
        json!({"createdAt":BASE-5_000,"lastUpdatedAt":BASE-4_000,"status":"generating",
        "subagentInfo":{"parentComposerId":"ca"}}),
    );
    at(&db, "old1", "u", 1, "legacy q", BASE - 4_500);
    db.composer("old2", json!({"createdAt":BASE-9_000,"isDraft":true}));
    at(&db, "old2", "u", 1, "draft", BASE - 9_000);
    db.header_value("cb", &json!({"status":"completed"}));
    db.header_value("cg", &json!({"status":"generating"}));
    let units = list_composers(&db.path).unwrap();
    let ids: Vec<_> = units.iter().map(|u| u.id.as_str()).collect();
    assert!(ids.contains(&"old1") && !ids.contains(&"old2"), "{ids:?}");
    let old1 = unit(&units, "old1");
    assert!(old1.is_subagent);
    assert_eq!(old1.status.as_deref(), Some("generating"));
    assert_eq!(unit(&units, "cb").status.as_deref(), Some("completed"));
    assert_eq!(
        composer_status(&db.path, "old1").unwrap().as_deref(),
        Some("generating")
    );
    assert_eq!(composer_status(&db.path, "ca").unwrap(), None);
    assert_eq!(parse_composer(&db.path, &old1).unwrap().len(), 1);
}

#[test]
fn a_composer_is_settled_after_the_window_and_only_with_a_final_status() {
    let dir = tempfile::tempdir().unwrap();
    let db = scenario(dir.path(), true);
    db.header_value("cg", &json!({"status":"generating"}));
    let units = list_composers(&db.path).unwrap();
    let ca = unit(&units, "ca");
    let stamp = ca.stamp_ms();
    assert!(!ca.is_settled(stamp + SETTLE_MS - 1));
    assert!(ca.is_settled(stamp + SETTLE_MS));
    // 古くても status が生成中なら未確定。
    assert!(!unit(&units, "cg").is_settled(i64::MAX / 2));
    assert!(status_settled(None) && status_settled(Some("completed")));
    assert!(status_settled(Some("none")) && status_settled(Some("aborted")));
    assert!(!status_settled(Some("generating")));
}

/// 2,000 composer / 50,000 bubble の DB で、初回と変更なしの再実行にかかる時間を測る。
/// `cargo test -p kotoyose-storage --test cursor_editor -- --ignored --nocapture`
#[test]
#[ignore = "performance sanity: builds a 50k-bubble database"]
fn performance_with_two_thousand_composers_and_fifty_thousand_bubbles() {
    let dir = tempfile::tempdir().unwrap();
    let db = EditorDb::new(dir.path(), true);
    db.conn.execute_batch("BEGIN").unwrap();
    for c in 0..2_000_i64 {
        let id = format!("c{c:04}");
        let created = BASE + c * 60_000;
        db.composer(
            &id,
            json!({"createdAt":created,"lastUpdatedAt":created+5_000,"name":format!("chat {c}")}),
        );
        db.header(&id, created, Some(created + 5_000), false);
        for b in 0..25_i64 {
            let kind = if b % 2 == 0 { 1 } else { 2 };
            at(
                &db,
                &id,
                &format!("b{b:02}"),
                kind,
                &format!("message {c}-{b} {}", "x".repeat(200)),
                created + b * 100,
            );
        }
    }
    db.conn.execute_batch("COMMIT").unwrap();
    let started = std::time::Instant::now();
    let units = list_composers(&db.path).unwrap();
    let listing = started.elapsed();
    let mut turns = 0;
    for u in &units {
        turns += parse_composer(&db.path, u).unwrap().len();
    }
    let first = started.elapsed();
    // 変更なしの再実行は、一覧を作って指紋を比べるだけ (本文は読まない)。
    let again = std::time::Instant::now();
    let second = list_composers(&db.path).unwrap();
    let unchanged = again.elapsed();
    assert_eq!(units, second);
    println!(
        "units={} turns={turns} listing={listing:?} first full parse={first:?} unchanged re-run={unchanged:?}",
        units.len()
    );
}
