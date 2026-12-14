//! Cursor エディタの `state.vscdb` (globalStorage) を、composer (1 会話) 単位で読む。
//! ファイルは数 GB で Cursor が書き続けるので、コピーせず、必要な行だけを索引経由で読む。
use super::*;
use rusqlite::{Connection, OpenFlags, OptionalExtension, types::ValueRef};
use std::{collections::HashMap, path::PathBuf, time::Duration};

/// 取り込みのソース名。Imports の Source 選択と Host / child の方針で使う。
pub const SOURCE: &str = "cursor-editor";

const COMPOSER_PREFIX: &str = "composerData:";
/// 実在しないモデル名 (Cursor の自動選択の表示名)。
const PLACEHOLDER_MODELS: [&str; 2] = ["default", "premium"];

/// 実行 OS ごとの `state.vscdb` の置き場所を決めるための区別。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Linux,
    MacOs,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }
}

/// `globalStorage/state.vscdb` の場所。Windows は `APPDATA` (無ければ `home\AppData\Roaming`)。
pub fn editor_db_path(platform: Platform, home: &Path, appdata: Option<&Path>) -> PathBuf {
    let base = match platform {
        // APPDATA が使えるのは、対象のホームの下にあるときだけ (別ユーザーで動く常駐の環境変数を避ける)。
        Platform::Windows => appdata
            .filter(|a| a.starts_with(home))
            .map(Path::to_path_buf)
            .unwrap_or_else(|| home.join("AppData").join("Roaming")),
        Platform::Linux => home.join(".config"),
        Platform::MacOs => home.join("Library").join("Application Support"),
    };
    base.join("Cursor")
        .join("User")
        .join("globalStorage")
        .join("state.vscdb")
}

/// 取り込みの 1 単位 (composer 1 つ)。指紋は `(更新時刻 ns, bubble キー数)`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerUnit {
    pub id: String,
    pub created_ms: i64,
    pub updated_ms: i64,
    /// `bubbleId:<id>:` 配下のキー数 (索引だけで数える。composerData の JSON は読まない)。
    pub bubbles: u64,
    pub is_subagent: bool,
    /// ヘッダー (または composerData) の `status`。無ければ None。
    pub status: Option<String>,
}

/// 更新から、この時間が過ぎるまでは書き込み途中とみなす。
pub const SETTLE_MS: i64 = 120_000;

/// `status` が確定した値か。無い・completed・none・aborted は確定。それ以外 (生成中など) は未確定。
/// aborted は中断済みで二度と変わらないので確定として扱う (取り込めなくなるのを避ける)。
pub fn status_settled(status: Option<&str>) -> bool {
    matches!(status, None | Some("completed" | "none" | "aborted"))
}

impl ComposerUnit {
    /// 更新から `SETTLE_MS` 経っていて、status が確定しているか。未確定は読まず、指紋も記録しない。
    pub fn is_settled(&self, now_ms: i64) -> bool {
        self.stamp_ms() <= now_ms.saturating_sub(SETTLE_MS)
            && status_settled(self.status.as_deref())
    }

    /// 更新時刻 (無ければ作成時刻) の ms。
    pub fn stamp_ms(&self) -> i64 {
        if self.updated_ms > 0 {
            self.updated_ms
        } else {
            self.created_ms
        }
    }

    /// ファイルの指紋 `(mtime ns, size)` と同じ型。`since` との比較が同じ単位で行える。
    pub fn fingerprint(&self) -> (u128, u64) {
        (
            u128::try_from(self.stamp_ms()).unwrap_or(0) * 1_000_000,
            self.bubbles,
        )
    }

    /// 指紋の保管庫で使う名前 `<db>#<composerId>`。
    pub fn key_path(&self, db: &Path) -> PathBuf {
        let mut name = db.as_os_str().to_owned();
        name.push("#");
        name.push(&self.id);
        PathBuf::from(name)
    }
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn uri_escape(raw: &str) -> String {
    let mut out = String::new();
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// SQLite の `immutable=1` URI。Windows のドライブ文字は `file:/C:/...` にする。
fn immutable_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let lead = if raw.starts_with('/') { "" } else { "/" };
    format!("file:{lead}{}?immutable=1", uri_escape(&raw))
}

/// DB の開き方。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenMode {
    Plain,
    Immutable,
}

/// ヘッダーの 18-19 バイト目 (read/write version) が 2 なら WAL モード。
fn is_wal_mode(path: &Path) -> bool {
    use std::io::Read;
    let mut header = [0_u8; 20];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut header))
        .is_ok()
        && (header[18] == 2 || header[19] == 2)
}

/// 開き方の判断。ロールバック (journal) モードは常に通常の読み取り専用で、`-journal` が残っていれば
/// SQLite が拒否する (壊れた読み取りをしない)。WAL モードは `-wal` と `-shm` が揃うときだけ通常。
/// どちらかが無いときは immutable で開き、`-shm` を作らせない。この場合、書き込み中の
/// 最新の WAL は見えず、少し古い内容を読むことがある。
pub fn open_mode(wal_mode: bool, wal: bool, shm: bool) -> OpenMode {
    if wal_mode && !(wal && shm) {
        OpenMode::Immutable
    } else {
        OpenMode::Plain
    }
}

fn open(path: &Path) -> Result<Connection> {
    let mode = open_mode(
        is_wal_mode(path),
        sibling(path, "-wal").exists(),
        sibling(path, "-shm").exists(),
    );
    let conn = match mode {
        OpenMode::Plain => Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?,
        OpenMode::Immutable => Connection::open_with_flags(
            immutable_uri(path),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )?,
    };
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.pragma_update(None, "query_only", true)?;
    // 1 つの読み取りトランザクションで、composerData と bubble を同じ時点から読む。
    conn.execute_batch("BEGIN")?;
    Ok(conn)
}

fn number(value: ValueRef<'_>) -> Option<i64> {
    match value {
        ValueRef::Integer(n) => Some(n),
        ValueRef::Real(n) => Some(n as i64),
        ValueRef::Text(t) => std::str::from_utf8(t).ok()?.trim().parse().ok(),
        _ => None,
    }
}

fn bytes(value: ValueRef<'_>) -> Option<&[u8]> {
    match value {
        ValueRef::Text(b) | ValueRef::Blob(b) => Some(b),
        _ => None,
    }
}

fn table_exists(conn: &Connection, name: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
            [name],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// `lo..hi` は `<prefix>` の次に来る文字 (`:` の次の `;`) で閉じた、索引向きの範囲。
fn range(prefix: &str) -> (String, String) {
    let mut end = prefix.to_owned();
    end.pop();
    end.push(';');
    (prefix.to_owned(), end)
}

/// 書き込み中の composer や下書きは bubble が無いことが多い。1 つも無い composer は単位にしない。
fn with_bubble_counts(
    conn: &Connection,
    mut units: Vec<ComposerUnit>,
) -> Result<Vec<ComposerUnit>> {
    let mut count =
        conn.prepare("SELECT count(*) FROM cursorDiskKV WHERE key >= ?1 AND key < ?2")?;
    for unit in &mut units {
        let (lo, hi) = range(&format!("bubbleId:{}:", unit.id));
        unit.bubbles = count.query_row([lo, hi], |r| r.get::<_, i64>(0))?.max(0) as u64;
    }
    units.retain(|u| u.bubbles > 0 && u.stamp_ms() > 0);
    units.sort_by(|a, b| {
        (std::cmp::Reverse(a.stamp_ms()), &a.id).cmp(&(std::cmp::Reverse(b.stamp_ms()), &b.id))
    });
    Ok(units)
}

fn from_headers(conn: &Connection) -> Result<Option<Vec<ComposerUnit>>> {
    if !table_exists(conn, "composerHeaders")? {
        return Ok(None);
    }
    // 列が足りない版は composerData からの列挙に回す。
    let Ok(mut statement) = conn
        .prepare("SELECT composerId, createdAt, lastUpdatedAt, isSubagent FROM composerHeaders")
    else {
        return Ok(None);
    };
    let units = statement
        .query_map([], |row| {
            let id = bytes(row.get_ref(0)?).and_then(|b| std::str::from_utf8(b).ok());
            let created_ms = number(row.get_ref(1)?).unwrap_or(0);
            let updated_ms = number(row.get_ref(2)?).unwrap_or(0);
            let is_subagent = number(row.get_ref(3)?).is_some_and(|n| n != 0);
            Ok(id.map(|id| ComposerUnit {
                id: id.to_owned(),
                created_ms,
                updated_ms,
                bubbles: 0,
                is_subagent,
                status: None,
            }))
        })?
        .filter_map(|row| row.transpose())
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut units = units;
    // `value` (小さな JSON) の status。列が無い版では何もしない。
    if let Ok(mut statement) = conn.prepare(
        "SELECT composerId, CASE WHEN json_valid(CAST(value AS TEXT))
                THEN json_extract(CAST(value AS TEXT), '$.status') END FROM composerHeaders",
    ) {
        let statuses = statement
            .query_map([], |row| {
                let id = bytes(row.get_ref(0)?).and_then(|b| std::str::from_utf8(b).ok());
                let status = bytes(row.get_ref(1)?).and_then(|b| std::str::from_utf8(b).ok());
                Ok(id.zip(status).map(|(i, s)| (i.to_owned(), s.to_owned())))
            })?
            .filter_map(|row| row.transpose())
            .collect::<std::result::Result<HashMap<_, _>, _>>()?;
        for unit in &mut units {
            unit.status = statuses.get(&unit.id).cloned();
        }
    }
    add_unlisted(conn, &mut units)?;
    Ok(Some(units))
}

/// `composerHeaders` に無く `composerData` にだけある composer を足す。キーだけを索引で数え、
/// 足りない分の行だけを読む。
fn add_unlisted(conn: &Connection, units: &mut Vec<ComposerUnit>) -> Result<()> {
    let known: std::collections::HashSet<String> = units.iter().map(|u| u.id.clone()).collect();
    let (lo, hi) = range(COMPOSER_PREFIX);
    let mut keys = conn.prepare("SELECT key FROM cursorDiskKV WHERE key >= ?1 AND key < ?2")?;
    let ids = keys
        .query_map([lo, hi], |row| {
            Ok(bytes(row.get_ref(0)?)
                .and_then(|b| std::str::from_utf8(b).ok())
                .and_then(|k| k.strip_prefix(COMPOSER_PREFIX))
                .map(str::to_owned))
        })?
        .filter_map(|row| row.transpose())
        .collect::<std::result::Result<Vec<_>, _>>()?;
    for id in ids.into_iter().filter(|id| !known.contains(id)) {
        let row = conn
            .query_row(
                "SELECT json_extract(v, '$.createdAt'), json_extract(v, '$.lastUpdatedAt'),
                        json_extract(v, '$.isDraft'), json_type(v, '$.subagentInfo'),
                        json_extract(v, '$.status')
                 FROM (SELECT CAST(value AS TEXT) AS v FROM cursorDiskKV WHERE key=?1)
                 WHERE json_valid(v)",
                [format!("{COMPOSER_PREFIX}{id}")],
                |row| Ok(unit_from_row(&id, row, 0)),
            )
            .optional()?;
        units.extend(row.flatten());
    }
    Ok(())
}

/// `createdAt, lastUpdatedAt, isDraft, subagentInfo の型, status` の並びの行から単位を作る。下書きは None。
fn unit_from_row(id: &str, row: &rusqlite::Row<'_>, at: usize) -> Option<ComposerUnit> {
    let get = |i: usize| row.get_ref(at + i).ok();
    let draft = get(2).and_then(number).is_some_and(|n| n != 0);
    let status = get(4)
        .and_then(bytes)
        .and_then(|b| std::str::from_utf8(b).ok())
        .map(str::to_owned);
    (!draft).then(|| ComposerUnit {
        id: id.to_owned(),
        created_ms: get(0).and_then(number).unwrap_or(0),
        updated_ms: get(1).and_then(number).unwrap_or(0),
        bubbles: 0,
        is_subagent: matches!(get(3), Some(ValueRef::Text(t)) if t == b"object"),
        status,
    })
}

/// `composerData` の status (1 行だけ読む)。無ければ None。
pub fn composer_status(path: &Path, id: &str) -> Result<Option<String>> {
    let conn = open(path)?;
    Ok(conn
        .query_row(
            "SELECT CASE WHEN json_valid(v) THEN json_extract(v, '$.status') END
             FROM (SELECT CAST(value AS TEXT) AS v FROM cursorDiskKV WHERE key=?1)",
            [format!("{COMPOSER_PREFIX}{id}")],
            |row| {
                Ok(bytes(row.get_ref(0)?)
                    .and_then(|b| std::str::from_utf8(b).ok())
                    .map(str::to_owned))
            },
        )
        .optional()?
        .flatten())
}

fn from_composer_data(conn: &Connection) -> Result<Vec<ComposerUnit>> {
    let (lo, hi) = range(COMPOSER_PREFIX);
    let mut statement = conn.prepare(
        "SELECT substr(key, ?3), json_extract(v, '$.createdAt'), json_extract(v, '$.lastUpdatedAt'),
                json_extract(v, '$.isDraft'), json_type(v, '$.subagentInfo'), json_extract(v, '$.status')
         FROM (SELECT key, CAST(value AS TEXT) AS v FROM cursorDiskKV
               WHERE key >= ?1 AND key < ?2 AND json_valid(CAST(value AS TEXT)))",
    )?;
    let skip = i64::try_from(COMPOSER_PREFIX.len() + 1).unwrap_or(14);
    let units = statement
        .query_map(rusqlite::params![lo, hi, skip], |row| {
            let id = bytes(row.get_ref(0)?).and_then(|b| std::str::from_utf8(b).ok());
            Ok(id.and_then(|id| unit_from_row(id, row, 1)))
        })?
        .filter_map(|row| row.transpose())
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(units)
}

/// 取り込み対象の composer を新しい順に返す。`composerHeaders` があればそれを索引に使い、
/// 無ければ `composerData:*` を数える。bubble の本文は読まない。
pub fn list_composers(path: &Path) -> Result<Vec<ComposerUnit>> {
    let conn = open(path)?;
    if !table_exists(&conn, "cursorDiskKV")? {
        return Ok(vec![]);
    }
    let units = match from_headers(&conn)? {
        Some(units) => units,
        None => from_composer_data(&conn)?,
    };
    with_bubble_counts(&conn, units)
}

fn bubble_time(bubble: &Value) -> Option<DateTime<Utc>> {
    timestamp(&bubble["createdAt"])
}

fn real_model(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|name| !name.is_empty() && !PLACEHOLDER_MODELS.contains(name))
}

fn bubbles_of(conn: &Connection, unit: &ComposerUnit) -> Result<Vec<(String, Value)>> {
    let (lo, hi) = range(&format!("bubbleId:{}:", unit.id));
    let mut statement =
        conn.prepare("SELECT key, value FROM cursorDiskKV WHERE key >= ?1 AND key < ?2")?;
    let mut rows = statement.query([&lo, &hi])?;
    let mut out = vec![];
    while let Some(row) = rows.next()? {
        let Some(key) = bytes(row.get_ref(0)?).and_then(|b| std::str::from_utf8(b).ok()) else {
            continue;
        };
        // `/t:` `/s:N` のような tool・step の副レコードは本文を持たない。
        let Some(bubble_id) = key
            .strip_prefix(&lo)
            .filter(|b| !b.is_empty() && !b.contains('/'))
        else {
            continue;
        };
        let Some(value) = bytes(row.get_ref(1)?).and_then(|b| serde_json::from_slice(b).ok())
        else {
            continue;
        };
        out.push((bubble_id.to_owned(), value));
    }
    Ok(out)
}

/// composer 1 つのターンを作る。drafts と user 発話の無い composer は空。
pub fn parse_composer(path: &Path, unit: &ComposerUnit) -> Result<Vec<ImportedTurn>> {
    let conn = open(path)?;
    let data: Option<Vec<u8>> = conn
        .query_row(
            "SELECT value FROM cursorDiskKV WHERE key=?1",
            [format!("{COMPOSER_PREFIX}{}", unit.id)],
            |r| Ok(bytes(r.get_ref(0)?).map(<[u8]>::to_vec)),
        )
        .optional()?
        .flatten();
    let meta: Value = match data {
        Some(data) => serde_json::from_slice(&data)?,
        None => Value::Null,
    };
    if meta["isDraft"] == true {
        return Ok(vec![]);
    }
    let mut stored = bubbles_of(&conn, unit)?;
    let listed: Vec<&str> = meta["fullConversationHeadersOnly"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|h| h["bubbleId"].as_str())
        .collect();
    let ordered: Vec<Value> = if listed.is_empty() {
        stored.sort_by_cached_key(|(key, v)| (bubble_time(v), key.clone()));
        stored.into_iter().map(|(_, v)| v).collect()
    } else {
        let mut by_id: HashMap<String, Value> = stored.into_iter().collect();
        // headers にあって table に無い bubble は飛ばす。
        listed.iter().filter_map(|id| by_id.remove(*id)).collect()
    };
    let millis = |field: &Value| field.as_i64().filter(|n| *n > 0);
    let base = [unit.created_ms, unit.updated_ms]
        .into_iter()
        .chain(millis(&meta["createdAt"]))
        .chain(millis(&meta["lastUpdatedAt"]))
        .find(|n| *n > 0)
        .and_then(DateTime::from_timestamp_millis);
    let composer_model = real_model(&meta["modelConfig"]["modelName"]).map(str::to_owned);
    let subagent = unit.is_subagent || meta["subagentInfo"].is_object();
    let mut turns = vec![];
    let mut draft: Option<ImportedTurn> = None;
    for bubble in ordered {
        let body = bubble["text"].as_str().unwrap_or("");
        match bubble["type"].as_i64() {
            Some(1) if !body.trim().is_empty() => {
                finish(&mut turns, &mut draft);
                // 時刻が無い bubble は composer の作成時刻 + ターン番号 (秒) で、順序を保ち毎回同じ値にする。
                let stamp = bubble_time(&bubble)
                    .or_else(|| base.map(|t| t + chrono::Duration::seconds(turns.len() as i64)));
                draft = stamp.map(|stamp| {
                    let mut turn = new_turn("cursor", &unit.id, body.to_owned(), Some(stamp));
                    turn.is_subagent = subagent;
                    turn
                });
            }
            Some(2) => {
                let Some(turn) = &mut draft else { continue };
                append_response(turn, body.to_owned(), bubble_time(&bubble));
                if let Some(model) = real_model(&bubble["modelInfo"]["modelName"]) {
                    turn.model = model.to_owned();
                }
                for (field, total) in [
                    ("inputTokens", &mut turn.tokens_in),
                    ("outputTokens", &mut turn.tokens_out),
                ] {
                    if let Some(n) = bubble["tokenCount"][field].as_i64() {
                        *total = Some(total.unwrap_or(0) + n);
                    }
                }
            }
            _ => {}
        }
    }
    finish(&mut turns, &mut draft);
    let title = normalized_title(meta["name"].as_str());
    for turn in &mut turns {
        turn.session_title = title.clone();
        if turn.model == "unknown"
            && let Some(model) = &composer_model
        {
            turn.model = model.clone();
        }
        // 合計 0 は「分からない」と同じ扱い。
        turn.tokens_in = turn.tokens_in.filter(|n| *n > 0);
        turn.tokens_out = turn.tokens_out.filter(|n| *n > 0);
    }
    Ok(turns)
}

/// `path` が通常ファイルとして存在するか。symlink 自身、または祖先が symlink ならエラー
/// (セッションフォルダと同じ規則)。無ければ `false` でエラーにしない。
pub fn editor_db_present(path: &Path) -> Result<bool> {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return Ok(false);
    };
    for ancestor in path.ancestors() {
        if std::fs::symlink_metadata(ancestor)?
            .file_type()
            .is_symlink()
        {
            return Err(StorageError::Invalid("symlinked session root refused"));
        }
    }
    Ok(metadata.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_follow_each_platform() {
        let home = Path::new("/users/u");
        assert_eq!(
            editor_db_path(Platform::Linux, home, None),
            Path::new("/users/u/.config/Cursor/User/globalStorage/state.vscdb")
        );
        assert_eq!(
            editor_db_path(Platform::MacOs, home, None),
            Path::new("/users/u/Library/Application Support/Cursor/User/globalStorage/state.vscdb")
        );
        let appdata = Path::new("C:/Users/u/AppData/Roaming");
        let windows = editor_db_path(Platform::Windows, Path::new("C:/Users/u"), Some(appdata));
        assert_eq!(
            windows,
            appdata.join("Cursor/User/globalStorage/state.vscdb")
        );
        // 別ユーザーの APPDATA はホームの外なので使わない。
        assert_eq!(
            editor_db_path(Platform::Windows, home, Some(appdata)),
            home.join("AppData/Roaming/Cursor/User/globalStorage/state.vscdb")
        );
        // APPDATA が無い環境ではホーム配下の既定を使う。
        assert_eq!(
            editor_db_path(Platform::Windows, home, None),
            home.join("AppData/Roaming/Cursor/User/globalStorage/state.vscdb")
        );
    }

    #[test]
    fn immutable_uri_escapes_and_handles_windows_drives() {
        assert_eq!(
            immutable_uri(Path::new("/a b/c#d%.vscdb")),
            "file:/a%20b/c%23d%25.vscdb?immutable=1"
        );
        assert_eq!(
            immutable_uri(Path::new("C:\\Users\\u\\state.vscdb")),
            "file:/C:/Users/u/state.vscdb?immutable=1"
        );
    }

    #[test]
    fn unit_fingerprint_uses_nanoseconds_so_since_compares_like_a_file() {
        let unit = ComposerUnit {
            id: "c".into(),
            created_ms: 1_000,
            updated_ms: 0,
            bubbles: 7,
            is_subagent: false,
            status: None,
        };
        assert_eq!(unit.fingerprint(), (1_000_000_000, 7));
        let updated = ComposerUnit {
            updated_ms: 5_000,
            ..unit.clone()
        };
        assert_eq!(updated.fingerprint().0, 5_000_000_000);
        assert_eq!(
            updated.key_path(Path::new("/x/state.vscdb")),
            Path::new("/x/state.vscdb#c")
        );
    }
}
