//! 添付ファイル (`files`) と、会話との結び付き (`file_links`) の保存。中身の実体はここでは扱わない。
//!
//! 行の追加・結び付け・削除は、合計の上限の判定と「結び付きが 0 になったら消す」が競合しないよう、
//! PostgreSQL では 1 つの advisory lock の中で、メモリではメモリのロックの中で行う。

use super::{Memory, SessionRepository};
use crate::error::{Result, StorageError};
use crate::nul::reject_nul;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// ファイルの状態。`Receiving` → (`Delivering` →) `Ready` / `Failed`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileState {
    /// Host が受け取っている途中。
    Receiving,
    /// Host が受け取り終え、Child へ送っている途中。
    Delivering,
    /// 対象の機械に置けた。
    Ready,
    /// 対象の機械へ置けなかった。
    Failed,
}

impl FileState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Receiving => "receiving",
            Self::Delivering => "delivering",
            Self::Ready => "ready",
            Self::Failed => "failed",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "receiving" => Ok(Self::Receiving),
            "delivering" => Ok(Self::Delivering),
            "ready" => Ok(Self::Ready),
            "failed" => Ok(Self::Failed),
            _ => Err(StorageError::Invalid("unknown file state")),
        }
    }
}

/// Host を指す `machine` の値。Child は `child:<name>`。
pub const HOST_MACHINE: &str = "host";

/// `files` の 1 行。
#[derive(Clone, Debug, PartialEq)]
pub struct FileRecord {
    pub id: String,
    pub owner: String,
    /// 正規化済みの 1 要素の名前。
    pub name: String,
    pub size: i64,
    /// 受け取り終えた後の中身の hash (hex)。
    pub sha256: Option<String>,
    pub state: FileState,
    /// 置き先の機械。作るときに決まり、変わらない。
    pub machine: String,
    /// Child 宛ての行の、相手の証明書の fingerprint。名前は登録し直すと別の機械になるので、送る・使う・消す
    /// 前に照合する。Host 宛てと、身元を残す前の行は空 (Child 宛ての空の行は使わない)。
    pub identity: String,
    /// 置き先の機械上の絶対パス。`Ready` になるまで無い。直接渡しの行は、Child に確かめを頼んでから
    /// 受け取られるまで空の文字列 (path の無い `failed` を「失くした」と見分けるため)。
    pub path: Option<String>,
    /// Child が同じ機械のファイルを直接受け取る行。Host に実体は無く、送り直せない。
    pub direct: bool,
    pub created_at: DateTime<Utc>,
    pub last_used_at: DateTime<Utc>,
    /// 行を作った Host の受け取りフォルダの id。Child 宛ての行も、受け取った Host のもの。
    pub inbox: String,
}

impl FileRecord {
    /// Host に実体がある (または受け取る予定で予約している) か。Host の合計の上限に数える。
    /// Child 宛ては、Child が受け取り終えると Host の実体が無くなる。
    pub fn holds_host_copy(&self) -> bool {
        !self.direct
            && (self.machine == HOST_MACHINE || (self.state != FileState::Ready && !self.is_lost()))
    }

    /// Child が受け取った後で失くした行 (どこにも実体が無く、付け直すしかない)。失敗した送り出しは Host の
    /// path を持つので、path の無い `failed` はこれだけ。
    pub fn is_lost(&self) -> bool {
        self.state == FileState::Failed && self.path.is_none()
    }
}

/// `delete_file` の結果。
#[derive(Debug, PartialEq)]
// 返してすぐ使う値なので、大きい方を箱に入れない。
#[allow(clippy::large_enum_variant)]
pub enum DeleteFile {
    Deleted(FileRecord),
    /// 会話に結び付いているので消さない。
    Linked,
    NotFound,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    owner: String,
    name: String,
    size: i64,
    sha256: Option<String>,
    state: String,
    machine: String,
    identity: String,
    path: Option<String>,
    direct: bool,
    created_at: DateTime<Utc>,
    last_used_at: DateTime<Utc>,
    inbox: String,
}

impl TryFrom<Row> for FileRecord {
    type Error = StorageError;

    fn try_from(row: Row) -> Result<Self> {
        Ok(Self {
            state: FileState::parse(&row.state)?,
            id: row.id,
            owner: row.owner,
            name: row.name,
            size: row.size,
            sha256: row.sha256,
            machine: row.machine,
            identity: row.identity,
            path: row.path,
            direct: row.direct,
            created_at: row.created_at,
            last_used_at: row.last_used_at,
            inbox: row.inbox,
        })
    }
}

fn records(rows: Vec<Row>) -> Result<Vec<FileRecord>> {
    rows.into_iter().map(FileRecord::try_from).collect()
}

const COLUMNS: &str = "f.id,f.owner,f.name,f.size,f.sha256,f.state,f.machine,f.path,f.created_at,\
     f.last_used_at,f.inbox,f.identity,f.direct";

/// ファイルの表を書き換える間の錠。
pub(super) async fn lock_files(tx: &mut sqlx::PgConnection) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('kotoyose-files', 0))")
        .execute(tx)
        .await?;
    Ok(())
}

/// 呼び出し側の transaction の中で、`ids` (重複なし) を会話に結び付ける。1 つでも行が無ければ `false`
/// (呼び出し側は transaction を捨てる)。
pub(super) async fn link_files_in(
    tx: &mut sqlx::PgConnection,
    key: &str,
    ids: &[String],
    now: DateTime<Utc>,
) -> Result<bool> {
    lock_files(&mut *tx).await?;
    let found = sqlx::query("UPDATE kotoyose.files SET last_used_at=$2 WHERE id = ANY($1)")
        .bind(ids)
        .bind(now)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if found != ids.len() as u64 {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO kotoyose.file_links (conversation_key, file_id)
         SELECT $1, unnest($2::text[]) ON CONFLICT DO NOTHING",
    )
    .bind(key)
    .bind(ids)
    .execute(&mut *tx)
    .await?;
    Ok(true)
}

/// 会話 `key` の結び付きを外し、結び付きが無くなったファイルの行を消して返す。
pub(super) async fn unlink_conversation(
    tx: &mut sqlx::PgConnection,
    key: &str,
) -> Result<Vec<FileRecord>> {
    lock_files(&mut *tx).await?;
    let unlinked: Vec<String> = sqlx::query_scalar(
        "DELETE FROM kotoyose.file_links WHERE conversation_key=$1 RETURNING file_id",
    )
    .bind(key)
    .fetch_all(&mut *tx)
    .await?;
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "DELETE FROM kotoyose.files f WHERE f.id = ANY($1)
           AND NOT EXISTS (SELECT 1 FROM kotoyose.file_links l WHERE l.file_id=f.id)
         RETURNING {COLUMNS}"
    ))
    .bind(&unlinked)
    .fetch_all(&mut *tx)
    .await?;
    records(rows)
}

/// メモリ版の `files` と `file_links`。
#[derive(Default)]
pub(super) struct MemoryFiles {
    rows: std::collections::BTreeMap<String, FileRecord>,
    /// `(会話キー, file_id)` と、その会話の turn で実際に送ったか。
    links: BTreeMap<(String, String), bool>,
    inboxes: BTreeSet<String>,
}

impl MemoryFiles {
    fn is_linked(&self, id: &str) -> bool {
        self.links.keys().any(|(_, file)| file == id)
    }

    fn remove_where(&mut self, matches: impl Fn(&Self, &FileRecord) -> bool) -> Vec<FileRecord> {
        let ids: Vec<String> = self
            .rows
            .values()
            .filter(|row| matches(self, row))
            .map(|row| row.id.clone())
            .collect();
        self.links.retain(|(_, file), _| !ids.contains(file));
        ids.iter().filter_map(|id| self.rows.remove(id)).collect()
    }
}

impl Memory {
    /// `link_files_in` のメモリ版。1 つでも行が無ければ何も変えずに `false`。
    pub(super) fn link_files(&mut self, key: &str, ids: &[String], now: DateTime<Utc>) -> bool {
        if !ids.iter().all(|id| self.files.rows.contains_key(id)) {
            return false;
        }
        for id in ids {
            if let Some(row) = self.files.rows.get_mut(id) {
                row.last_used_at = now;
            }
            self.files
                .links
                .entry((key.to_owned(), id.clone()))
                .or_default();
        }
        true
    }

    pub(super) fn unlink_conversation_files(&mut self, key: &str) -> Vec<FileRecord> {
        let unlinked: Vec<String> = self
            .files
            .links
            .keys()
            .filter(|(conversation, _)| conversation == key)
            .map(|(_, file)| file.clone())
            .collect();
        self.files
            .links
            .retain(|(conversation, _), _| conversation != key);
        self.files
            .remove_where(|files, row| unlinked.contains(&row.id) && !files.is_linked(&row.id))
    }
}

impl SessionRepository {
    /// Host の受け取りフォルダを登録する。
    pub async fn register_file_inbox(&self, id: &str) -> Result<()> {
        reject_nul(id)?;
        if let Some(pool) = self.pool.postgres() {
            sqlx::query(
                "INSERT INTO kotoyose.file_inboxes (id) VALUES ($1) ON CONFLICT DO NOTHING",
            )
            .bind(id)
            .execute(pool)
            .await?;
            return Ok(());
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        memory.files.inboxes.insert(id.to_owned());
        Ok(())
    }

    /// 受け取りフォルダがこの保存先に登録されているか。
    pub async fn has_file_inbox(&self, id: &str) -> Result<bool> {
        reject_nul(id)?;
        if let Some(pool) = self.pool.postgres() {
            return Ok(sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM kotoyose.file_inboxes WHERE id=$1)",
            )
            .bind(id)
            .fetch_one(pool)
            .await?);
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory.files.inboxes.contains(id))
    }

    /// 行を足す。同じ置き場の、Host に実体を持つ行の `size` の合計が `host_total_limit` を超えるなら、
    /// 足さずに `false`。
    pub async fn insert_file(&self, row: &FileRecord, host_total_limit: u64) -> Result<bool> {
        for value in [&row.id, &row.owner, &row.name, &row.machine, &row.inbox] {
            reject_nul(value)?;
        }
        let limit = i64::try_from(host_total_limit).unwrap_or(i64::MAX);
        let fits = |used: i64| {
            !row.holds_host_copy() || used.checked_add(row.size).is_some_and(|sum| sum <= limit)
        };
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            lock_files(&mut tx).await?;
            let used: i64 = sqlx::query_scalar(
                "SELECT COALESCE(SUM(size), 0)::bigint FROM kotoyose.files
                 WHERE inbox=$2 AND NOT direct
                   AND (machine=$1 OR (state<>'ready' AND NOT (state='failed' AND path IS NULL)))",
            )
            .bind(HOST_MACHINE)
            .bind(&row.inbox)
            .fetch_one(&mut *tx)
            .await?;
            if !fits(used) {
                return Ok(false);
            }
            sqlx::query(
                "INSERT INTO kotoyose.files
                   (id,owner,name,size,sha256,state,machine,path,created_at,last_used_at,inbox,identity,
                    direct)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
            )
            .bind(&row.id)
            .bind(&row.owner)
            .bind(&row.name)
            .bind(row.size)
            .bind(&row.sha256)
            .bind(row.state.as_str())
            .bind(&row.machine)
            .bind(&row.path)
            .bind(row.created_at)
            .bind(row.last_used_at)
            .bind(&row.inbox)
            .bind(&row.identity)
            .bind(row.direct)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(true);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let used = memory
            .files
            .rows
            .values()
            .filter(|other| other.inbox == row.inbox && other.holds_host_copy())
            .map(|row| row.size)
            .sum();
        if !fits(used) {
            return Ok(false);
        }
        if memory.files.rows.contains_key(&row.id) {
            return Err(StorageError::Invalid("duplicate file id"));
        }
        memory.files.rows.insert(row.id.clone(), row.clone());
        Ok(true)
    }

    pub async fn get_file(&self, owner: &str, id: &str) -> Result<Option<FileRecord>> {
        reject_nul(id)?;
        if let Some(pool) = self.pool.postgres() {
            let row: Option<Row> = sqlx::query_as(&format!(
                "SELECT {COLUMNS} FROM kotoyose.files f WHERE f.id=$1 AND f.owner=$2"
            ))
            .bind(id)
            .bind(owner)
            .fetch_optional(pool)
            .await?;
            return row.map(FileRecord::try_from).transpose();
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory
            .files
            .rows
            .get(id)
            .filter(|row| row.owner == owner)
            .cloned())
    }

    /// 受け取り中の行を、Host 宛てなら `Ready`、Child 宛てなら `Delivering` にする。受け取り中の行が無ければ `false`。
    pub async fn complete_file(
        &self,
        id: &str,
        sha256: &str,
        path: &str,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        reject_nul(path)?;
        if let Some(pool) = self.pool.postgres() {
            let changed = sqlx::query(
                "UPDATE kotoyose.files
                 SET state=CASE WHEN machine=$5 THEN 'ready' ELSE 'delivering' END,
                     sha256=$2, path=$3, last_used_at=$4
                 WHERE id=$1 AND state='receiving'",
            )
            .bind(id)
            .bind(sha256)
            .bind(path)
            .bind(now)
            .bind(HOST_MACHINE)
            .execute(pool)
            .await?
            .rows_affected();
            return Ok(changed > 0);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let Some(row) = memory
            .files
            .rows
            .get_mut(id)
            .filter(|row| row.state == FileState::Receiving)
        else {
            return Ok(false);
        };
        row.state = if row.machine == HOST_MACHINE {
            FileState::Ready
        } else {
            FileState::Delivering
        };
        row.sha256 = Some(sha256.to_owned());
        row.path = Some(path.to_owned());
        row.last_used_at = now;
        Ok(true)
    }

    /// 受け取り中の直接渡しの行を、画面が数えた sha256 で `Delivering` にする。Child が確かめて受け取るまで
    /// `Ready` にはならない。受け取り中の直接渡しの行が無ければ `false`。
    pub async fn adopt_file(&self, id: &str, sha256: &str, now: DateTime<Utc>) -> Result<bool> {
        reject_nul(sha256)?;
        if let Some(pool) = self.pool.postgres() {
            let changed = sqlx::query(
                "UPDATE kotoyose.files SET state='delivering', sha256=$2, path='', last_used_at=$3
                 WHERE id=$1 AND state='receiving' AND direct",
            )
            .bind(id)
            .bind(sha256)
            .bind(now)
            .execute(pool)
            .await?
            .rows_affected();
            return Ok(changed > 0);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let Some(row) = memory
            .files
            .rows
            .get_mut(id)
            .filter(|row| row.direct && row.state == FileState::Receiving)
        else {
            return Ok(false);
        };
        row.state = FileState::Delivering;
        row.sha256 = Some(sha256.to_owned());
        row.path = Some(String::new());
        row.last_used_at = now;
        Ok(true)
    }

    /// どの会話にも結び付いていないファイルの行を消す。`inbox` の行でなければ `NotFound`。
    pub async fn delete_file(&self, owner: &str, id: &str, inbox: &str) -> Result<DeleteFile> {
        reject_nul(id)?;
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            lock_files(&mut tx).await?;
            let linked: Option<bool> = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM kotoyose.file_links l WHERE l.file_id=f.id)
                 FROM kotoyose.files f WHERE f.id=$1 AND f.owner=$2 AND f.inbox=$3",
            )
            .bind(id)
            .bind(owner)
            .bind(inbox)
            .fetch_optional(&mut *tx)
            .await?;
            match linked {
                None => return Ok(DeleteFile::NotFound),
                Some(true) => return Ok(DeleteFile::Linked),
                Some(false) => {}
            }
            let row: Row = sqlx::query_as(&format!(
                "DELETE FROM kotoyose.files f WHERE f.id=$1 RETURNING {COLUMNS}"
            ))
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(DeleteFile::Deleted(row.try_into()?));
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        if memory
            .files
            .rows
            .get(id)
            .is_none_or(|row| row.owner != owner || row.inbox != inbox)
        {
            return Ok(DeleteFile::NotFound);
        }
        if memory.files.is_linked(id) {
            return Ok(DeleteFile::Linked);
        }
        Ok(memory
            .files
            .rows
            .remove(id)
            .map_or(DeleteFile::NotFound, DeleteFile::Deleted))
    }

    /// 会話にファイルを結び付け、最後に使った時刻を進める。ファイルが無ければ `false`。
    pub async fn link_file(
        &self,
        conversation_key: &str,
        id: &str,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        reject_nul(conversation_key)?;
        reject_nul(id)?;
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            lock_files(&mut tx).await?;
            let found = sqlx::query("UPDATE kotoyose.files SET last_used_at=$2 WHERE id=$1")
                .bind(id)
                .bind(now)
                .execute(&mut *tx)
                .await?
                .rows_affected();
            if found == 0 {
                return Ok(false);
            }
            sqlx::query(
                "INSERT INTO kotoyose.file_links (conversation_key, file_id) VALUES ($1,$2)
                 ON CONFLICT DO NOTHING",
            )
            .bind(conversation_key)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(true);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let Some(row) = memory.files.rows.get_mut(id) else {
            return Ok(false);
        };
        row.last_used_at = now;
        memory
            .files
            .links
            .entry((conversation_key.to_owned(), id.to_owned()))
            .or_default();
        Ok(true)
    }

    /// 会話がまだ無ければ (未削除の interaction が 1 件も無ければ)、`ids` との結び付きを外す。始まらなかった
    /// 送信が、実在しない会話に結び付きを残さないため。ファイルは消さない (送り直せる)。
    pub async fn unlink_absent_conversation(
        &self,
        conversation_key: &str,
        ids: &[String],
    ) -> Result<()> {
        reject_nul(conversation_key)?;
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            lock_files(&mut tx).await?;
            sqlx::query(
                "DELETE FROM kotoyose.file_links WHERE conversation_key=$1 AND file_id = ANY($2)
                   AND NOT EXISTS (SELECT 1 FROM kotoyose.interactions
                                   WHERE conversation_key=$1 AND deleted_at IS NULL)",
            )
            .bind(conversation_key)
            .bind(ids)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(());
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        if !memory.has_live_interaction(conversation_key) {
            memory.files.links.retain(|(conversation, file), _| {
                conversation != conversation_key || !ids.contains(file)
            });
        }
        Ok(())
    }

    /// `from` の会話の結び付きを `to` へ写す (Fork・Carry・続きから)。
    pub async fn copy_file_links(&self, from: &str, to: &str) -> Result<()> {
        reject_nul(from)?;
        reject_nul(to)?;
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            lock_files(&mut tx).await?;
            sqlx::query(
                "INSERT INTO kotoyose.file_links (conversation_key, file_id, sent)
                 SELECT $2, file_id, true FROM kotoyose.file_links
                 WHERE conversation_key=$1 AND sent
                 ON CONFLICT (conversation_key, file_id) DO UPDATE SET sent=true",
            )
            .bind(from)
            .bind(to)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(());
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let copies: Vec<_> = memory
            .files
            .links
            .iter()
            .filter(|((conversation, _), sent)| conversation == from && **sent)
            .map(|((_, file), _)| ((to.to_owned(), file.clone()), true))
            .collect();
        memory.files.links.extend(copies);
        Ok(())
    }

    /// 会話に結び付いたファイルを、新しい順に返す。
    pub async fn conversation_files(&self, conversation_key: &str) -> Result<Vec<FileRecord>> {
        self.linked_files(conversation_key, false).await
    }

    /// `conversation_files` のうち、その会話の turn で実際に送ったもの。agent に見せてよいのはこれだけ。
    pub async fn sent_files(&self, conversation_key: &str) -> Result<Vec<FileRecord>> {
        self.linked_files(conversation_key, true).await
    }

    async fn linked_files(
        &self,
        conversation_key: &str,
        sent_only: bool,
    ) -> Result<Vec<FileRecord>> {
        reject_nul(conversation_key)?;
        if let Some(pool) = self.pool.postgres() {
            let rows: Vec<Row> = sqlx::query_as(&format!(
                "SELECT {COLUMNS} FROM kotoyose.files f
                 JOIN kotoyose.file_links l ON l.file_id=f.id
                 WHERE l.conversation_key=$1 AND (l.sent OR NOT $2)
                 ORDER BY f.created_at DESC, f.id DESC"
            ))
            .bind(conversation_key)
            .bind(sent_only)
            .fetch_all(pool)
            .await?;
            return records(rows);
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let mut rows: Vec<FileRecord> = memory
            .files
            .links
            .iter()
            .filter(|((conversation, _), sent)| {
                conversation == conversation_key && (**sent || !sent_only)
            })
            .filter_map(|((_, file), _)| memory.files.rows.get(file).cloned())
            .collect();
        rows.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
        Ok(rows)
    }

    /// `ids` との結び付きを、実際に送ったものにする。添付を記録した turn を保存するときに呼ぶ。
    pub(super) async fn mark_files_sent(
        &self,
        conversation_key: &str,
        ids: &[String],
    ) -> Result<()> {
        if let Some(pool) = self.pool.postgres() {
            sqlx::query(
                "UPDATE kotoyose.file_links SET sent=true
                 WHERE conversation_key=$1 AND file_id = ANY($2)",
            )
            .bind(conversation_key)
            .bind(ids)
            .execute(pool)
            .await?;
            return Ok(());
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        for id in ids {
            if let Some(sent) = memory
                .files
                .links
                .get_mut(&(conversation_key.to_owned(), id.clone()))
            {
                *sent = true;
            }
        }
        Ok(())
    }

    /// Child 宛てを受け取り終えた行は `Delivering` になる。`Child` が受け取ったら、Child の上のパスにして
    /// `Ready` にする。送っている行が無ければ `false`。
    pub async fn file_delivered(&self, id: &str, path: &str, now: DateTime<Utc>) -> Result<bool> {
        reject_nul(path)?;
        if let Some(pool) = self.pool.postgres() {
            let changed = sqlx::query(
                "UPDATE kotoyose.files SET state='ready', path=$2, last_used_at=$3
                 WHERE id=$1 AND state='delivering'",
            )
            .bind(id)
            .bind(path)
            .bind(now)
            .execute(pool)
            .await?
            .rows_affected();
            return Ok(changed > 0);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let Some(row) = memory
            .files
            .rows
            .get_mut(id)
            .filter(|row| row.state == FileState::Delivering)
        else {
            return Ok(false);
        };
        row.state = FileState::Ready;
        row.path = Some(path.to_owned());
        row.last_used_at = now;
        Ok(true)
    }

    /// Child が失くした `Ready` の行を、実体の無い `Failed` にする。
    pub async fn file_lost(&self, id: &str) -> Result<()> {
        if let Some(pool) = self.pool.postgres() {
            sqlx::query(
                "UPDATE kotoyose.files SET state='failed', path=NULL
                 WHERE id=$1 AND state='ready' AND machine<>$2",
            )
            .bind(id)
            .bind(HOST_MACHINE)
            .execute(pool)
            .await?;
            return Ok(());
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        if let Some(row) = memory
            .files
            .rows
            .get_mut(id)
            .filter(|row| row.state == FileState::Ready && row.machine != HOST_MACHINE)
        {
            row.state = FileState::Failed;
            row.path = None;
        }
        Ok(())
    }

    /// `from` の状態の行だけを `to` にする。書き換えたら `true`。
    pub async fn set_file_state(&self, id: &str, from: FileState, to: FileState) -> Result<bool> {
        if let Some(pool) = self.pool.postgres() {
            let changed =
                sqlx::query("UPDATE kotoyose.files SET state=$3 WHERE id=$1 AND state=$2")
                    .bind(id)
                    .bind(from.as_str())
                    .bind(to.as_str())
                    .execute(pool)
                    .await?
                    .rows_affected();
            return Ok(changed > 0);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let Some(row) = memory
            .files
            .rows
            .get_mut(id)
            .filter(|row| row.state == from)
        else {
            return Ok(false);
        };
        row.state = to;
        Ok(true)
    }

    /// `inbox` の送っている途中の行を `Failed` にする (送り出しは再起動をまたいで続かない)。`keep` は今も
    /// 送っている id。
    pub async fn fail_delivering_files(&self, inbox: &str, keep: &[String]) -> Result<()> {
        if let Some(pool) = self.pool.postgres() {
            sqlx::query(
                "UPDATE kotoyose.files SET state='failed'
                 WHERE inbox=$1 AND state='delivering' AND NOT (id = ANY($2))",
            )
            .bind(inbox)
            .bind(keep)
            .execute(pool)
            .await?;
            return Ok(());
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        for row in memory.files.rows.values_mut() {
            if row.inbox == inbox && row.state == FileState::Delivering && !keep.contains(&row.id) {
                row.state = FileState::Failed;
            }
        }
        Ok(())
    }

    /// `inbox` の行のうち、Host の実体が要らなくなったもの (Child が受け取り終えた)。
    pub async fn delivered_file_ids(&self, inbox: &str) -> Result<HashSet<String>> {
        if let Some(pool) = self.pool.postgres() {
            let ids: Vec<String> = sqlx::query_scalar(
                "SELECT id FROM kotoyose.files WHERE inbox=$1 AND state='ready' AND machine<>$2",
            )
            .bind(inbox)
            .bind(HOST_MACHINE)
            .fetch_all(pool)
            .await?;
            return Ok(ids.into_iter().collect());
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory
            .files
            .rows
            .values()
            .filter(|row| row.inbox == inbox && !row.holds_host_copy())
            .map(|row| row.id.clone())
            .collect())
    }

    /// turn で見せたファイルの、最後に使った時刻を進める。
    pub async fn touch_files(&self, ids: &[String], now: DateTime<Utc>) -> Result<()> {
        if let Some(pool) = self.pool.postgres() {
            sqlx::query("UPDATE kotoyose.files SET last_used_at=$2 WHERE id=ANY($1)")
                .bind(ids)
                .bind(now)
                .execute(pool)
                .await?;
            return Ok(());
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        for id in ids {
            if let Some(row) = memory.files.rows.get_mut(id) {
                row.last_used_at = now;
            }
        }
        Ok(())
    }

    /// `inbox` の期限切れの行を消して返す。
    /// - どの会話にも結び付かず、`unlinked_before` より前から使われていない。
    /// - `unused_before` より前から使われていない。ただし、未送信のキューがある会話のファイルは残す。
    ///
    /// `keep` の id は消さない (受け取り中のもの)。
    pub async fn expire_files(
        &self,
        inbox: &str,
        unused_before: DateTime<Utc>,
        unlinked_before: DateTime<Utc>,
        keep: &[String],
    ) -> Result<Vec<FileRecord>> {
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            lock_files(&mut tx).await?;
            let rows: Vec<Row> = sqlx::query_as(&format!(
                "DELETE FROM kotoyose.files f WHERE f.inbox=$4 AND NOT (f.id = ANY($3)) AND (
                    (f.last_used_at < $2 AND NOT EXISTS (
                        SELECT 1 FROM kotoyose.file_links l WHERE l.file_id=f.id))
                    OR (f.last_used_at < $1 AND NOT EXISTS (
                        SELECT 1 FROM kotoyose.file_links l
                        JOIN kotoyose.session_queued_messages q
                          ON q.conversation_key=l.conversation_key
                        WHERE l.file_id=f.id)))
                 RETURNING {COLUMNS}"
            ))
            .bind(unused_before)
            .bind(unlinked_before)
            .bind(keep)
            .bind(inbox)
            .fetch_all(&mut *tx)
            .await?;
            tx.commit().await?;
            return records(rows);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let queued: HashSet<String> = memory
            .queue
            .iter()
            .filter(|(_, queue)| queue.has_items())
            .map(|(conversation, _)| conversation.clone())
            .collect();
        Ok(memory.files.remove_where(|files, row| {
            if row.inbox != inbox || keep.contains(&row.id) {
                return false;
            }
            let unlinked = row.last_used_at < unlinked_before && !files.is_linked(&row.id);
            let waiting = files
                .links
                .keys()
                .any(|(conversation, file)| file == &row.id && queued.contains(conversation));
            unlinked || (row.last_used_at < unused_before && !waiting)
        }))
    }

    /// `inbox` の受け取り途中の行を消して返す (受け取りは再起動をまたいで続かない)。`keep` は今も受け取り中の id。
    pub async fn remove_receiving_files(
        &self,
        inbox: &str,
        keep: &[String],
    ) -> Result<Vec<FileRecord>> {
        if let Some(pool) = self.pool.postgres() {
            let rows: Vec<Row> = sqlx::query_as(&format!(
                "DELETE FROM kotoyose.files f
                 WHERE f.inbox=$1 AND f.state='receiving' AND NOT (f.id = ANY($2))
                 RETURNING {COLUMNS}"
            ))
            .bind(inbox)
            .bind(keep)
            .fetch_all(pool)
            .await?;
            return records(rows);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory.files.remove_where(|_, row| {
            row.inbox == inbox && row.state == FileState::Receiving && !keep.contains(&row.id)
        }))
    }

    /// すべての行の id。置き場の、行の無いフォルダを見分けるのに使う。
    pub async fn file_ids(&self) -> Result<HashSet<String>> {
        if let Some(pool) = self.pool.postgres() {
            let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM kotoyose.files")
                .fetch_all(pool)
                .await?;
            return Ok(ids.into_iter().collect());
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory.files.rows.keys().cloned().collect())
    }

    /// 保存先が再起動をまたいで残るか (メモリ版は残らない)。
    pub fn is_persistent(&self) -> bool {
        self.pool.postgres().is_some()
    }
}
