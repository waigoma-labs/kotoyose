//! 添付ファイル (`files`) と、会話との結び付き (`file_links`) の保存。中身の実体はここでは扱わない。
//!
//! 行の追加・結び付け・削除は、合計の上限の判定と「結び付きが 0 になったら消す」が競合しないよう、
//! 1 つの錠 (`lock_files`) の中で行う。

use super::SessionRepository;
use crate::StorageKind;
use crate::error::{Result, StorageError};
use crate::nul::reject_nul;
use crate::sql::{Tx, scalar, sql};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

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

const COLUMNS: &str = "id,owner,name,size,sha256,state,machine,path,created_at,last_used_at,\
     inbox,identity,direct";

/// ファイルの表を書き換える間の錠。
pub(super) async fn lock_files(tx: &mut Tx) -> Result<()> {
    tx.lock("kotoyose-files").await
}

/// 呼び出し側の transaction の中で、`ids` (重複なし) を会話に結び付ける。1 つでも行が無ければ `false`
/// (呼び出し側は transaction を捨てる)。
pub(super) async fn link_files_in(
    tx: &mut Tx,
    key: &str,
    ids: &[String],
    now: DateTime<Utc>,
) -> Result<bool> {
    lock_files(&mut *tx).await?;
    let found = sql("UPDATE kotoyose.files SET last_used_at=$2 WHERE id = ANY($1)")
        .bind(ids)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    if found != ids.len() as u64 {
        return Ok(false);
    }
    sql("INSERT INTO kotoyose.file_links (conversation_key, file_id)
         SELECT $1, id FROM kotoyose.files WHERE id = ANY($2) ON CONFLICT DO NOTHING")
    .bind(key)
    .bind(ids)
    .execute(&mut *tx)
    .await?;
    Ok(true)
}

/// 会話 `key` の結び付きを外し、結び付きが無くなったファイルの行を消して返す。
pub(super) async fn unlink_conversation(tx: &mut Tx, key: &str) -> Result<Vec<FileRecord>> {
    lock_files(&mut *tx).await?;
    let unlinked: Vec<String> =
        scalar("DELETE FROM kotoyose.file_links WHERE conversation_key=$1 RETURNING file_id")
            .bind(key)
            .all(&mut *tx)
            .await?;
    let rows: Vec<Row> = sql(format!(
        "DELETE FROM kotoyose.files AS f WHERE f.id = ANY($1)
           AND NOT EXISTS (SELECT 1 FROM kotoyose.file_links l WHERE l.file_id=f.id)
         RETURNING {COLUMNS}"
    ))
    .bind(&unlinked)
    .all(&mut *tx)
    .await?;
    records(rows)
}

impl SessionRepository {
    /// Host の受け取りフォルダを登録する。
    pub async fn register_file_inbox(&self, id: &str) -> Result<()> {
        reject_nul(id)?;

        sql("INSERT INTO kotoyose.file_inboxes (id) VALUES ($1) ON CONFLICT DO NOTHING")
            .bind(id)
            .execute(self.pool.db())
            .await?;
        Ok(())
    }

    /// 受け取りフォルダがこの保存先に登録されているか。
    pub async fn has_file_inbox(&self, id: &str) -> Result<bool> {
        reject_nul(id)?;

        return scalar("SELECT EXISTS (SELECT 1 FROM kotoyose.file_inboxes WHERE id=$1)")
            .bind(id)
            .one(self.pool.db())
            .await;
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

        let mut tx = self.pool.begin().await?;
        lock_files(&mut tx).await?;
        let used: i64 = scalar(
            "SELECT COALESCE(SUM(size), 0)::bigint FROM kotoyose.files
                 WHERE inbox=$2 AND NOT direct
                   AND (machine=$1 OR (state<>'ready' AND NOT (state='failed' AND path IS NULL)))",
        )
        .bind(HOST_MACHINE)
        .bind(&row.inbox)
        .one(&mut tx)
        .await?;
        if !fits(used) {
            return Ok(false);
        }
        sql(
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
            .execute(&mut tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    pub async fn get_file(&self, owner: &str, id: &str) -> Result<Option<FileRecord>> {
        reject_nul(id)?;

        let row: Option<Row> = sql(format!(
            "SELECT {COLUMNS} FROM kotoyose.files f WHERE f.id=$1 AND f.owner=$2"
        ))
        .bind(id)
        .bind(owner)
        .optional(self.pool.db())
        .await?;
        row.map(FileRecord::try_from).transpose()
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

        let changed = sql("UPDATE kotoyose.files
                 SET state=CASE WHEN machine=$5 THEN 'ready' ELSE 'delivering' END,
                     sha256=$2, path=$3, last_used_at=$4
                 WHERE id=$1 AND state='receiving'")
        .bind(id)
        .bind(sha256)
        .bind(path)
        .bind(now)
        .bind(HOST_MACHINE)
        .execute(self.pool.db())
        .await?;
        Ok(changed > 0)
    }

    /// 受け取り中の直接渡しの行を、画面が数えた sha256 で `Delivering` にする。Child が確かめて受け取るまで
    /// `Ready` にはならない。受け取り中の直接渡しの行が無ければ `false`。
    pub async fn adopt_file(&self, id: &str, sha256: &str, now: DateTime<Utc>) -> Result<bool> {
        reject_nul(sha256)?;

        let changed = sql(
            "UPDATE kotoyose.files SET state='delivering', sha256=$2, path='', last_used_at=$3
                 WHERE id=$1 AND state='receiving' AND direct",
        )
        .bind(id)
        .bind(sha256)
        .bind(now)
        .execute(self.pool.db())
        .await?;
        Ok(changed > 0)
    }

    /// どの会話にも結び付いていないファイルの行を消す。`inbox` の行でなければ `NotFound`。
    pub async fn delete_file(&self, owner: &str, id: &str, inbox: &str) -> Result<DeleteFile> {
        reject_nul(id)?;

        let mut tx = self.pool.begin().await?;
        lock_files(&mut tx).await?;
        let linked: Option<bool> = scalar(
            "SELECT EXISTS (SELECT 1 FROM kotoyose.file_links l WHERE l.file_id=f.id)
                 FROM kotoyose.files f WHERE f.id=$1 AND f.owner=$2 AND f.inbox=$3",
        )
        .bind(id)
        .bind(owner)
        .bind(inbox)
        .optional(&mut tx)
        .await?;
        match linked {
            None => return Ok(DeleteFile::NotFound),
            Some(true) => return Ok(DeleteFile::Linked),
            Some(false) => {}
        }
        let row: Row = sql(format!(
            "DELETE FROM kotoyose.files AS f WHERE f.id=$1 RETURNING {COLUMNS}"
        ))
        .bind(id)
        .one(&mut tx)
        .await?;
        tx.commit().await?;
        Ok(DeleteFile::Deleted(row.try_into()?))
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

        let mut tx = self.pool.begin().await?;
        lock_files(&mut tx).await?;
        let found = sql("UPDATE kotoyose.files SET last_used_at=$2 WHERE id=$1")
            .bind(id)
            .bind(now)
            .execute(&mut tx)
            .await?;
        if found == 0 {
            return Ok(false);
        }
        sql(
            "INSERT INTO kotoyose.file_links (conversation_key, file_id) VALUES ($1,$2)
                 ON CONFLICT DO NOTHING",
        )
        .bind(conversation_key)
        .bind(id)
        .execute(&mut tx)
        .await?;
        tx.commit().await?;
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

        let mut tx = self.pool.begin().await?;
        lock_files(&mut tx).await?;
        sql(
            "DELETE FROM kotoyose.file_links WHERE conversation_key=$1 AND file_id = ANY($2)
                   AND NOT EXISTS (SELECT 1 FROM kotoyose.interactions
                                   WHERE conversation_key=$1 AND deleted_at IS NULL)",
        )
        .bind(conversation_key)
        .bind(ids)
        .execute(&mut tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// `from` の会話の結び付きを `to` へ写す (Fork・Carry・続きから)。
    pub async fn copy_file_links(&self, from: &str, to: &str) -> Result<()> {
        reject_nul(from)?;
        reject_nul(to)?;

        let mut tx = self.pool.begin().await?;
        lock_files(&mut tx).await?;
        sql(
            "INSERT INTO kotoyose.file_links (conversation_key, file_id, sent)
                 SELECT $2, file_id, true FROM kotoyose.file_links
                 WHERE conversation_key=$1 AND sent
                 ON CONFLICT (conversation_key, file_id) DO UPDATE SET sent=true",
        )
        .bind(from)
        .bind(to)
        .execute(&mut tx)
        .await?;
        tx.commit().await?;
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

        let rows: Vec<Row> = sql(format!(
            "SELECT {COLUMNS} FROM kotoyose.files f
                 JOIN kotoyose.file_links l ON l.file_id=f.id
                 WHERE l.conversation_key=$1 AND (l.sent OR NOT $2)
                 ORDER BY f.created_at DESC, f.id DESC"
        ))
        .bind(conversation_key)
        .bind(sent_only)
        .all(self.pool.db())
        .await?;
        records(rows)
    }

    /// `ids` との結び付きを、実際に送ったものにする。添付を記録した turn を保存するときに呼ぶ。
    pub(super) async fn mark_files_sent(
        &self,
        conversation_key: &str,
        ids: &[String],
    ) -> Result<()> {
        sql("UPDATE kotoyose.file_links SET sent=true
                 WHERE conversation_key=$1 AND file_id = ANY($2)")
        .bind(conversation_key)
        .bind(ids)
        .execute(self.pool.db())
        .await?;
        Ok(())
    }

    /// Child 宛てを受け取り終えた行は `Delivering` になる。`Child` が受け取ったら、Child の上のパスにして
    /// `Ready` にする。送っている行が無ければ `false`。
    pub async fn file_delivered(&self, id: &str, path: &str, now: DateTime<Utc>) -> Result<bool> {
        reject_nul(path)?;

        let changed = sql(
            "UPDATE kotoyose.files SET state='ready', path=$2, last_used_at=$3
                 WHERE id=$1 AND state='delivering'",
        )
        .bind(id)
        .bind(path)
        .bind(now)
        .execute(self.pool.db())
        .await?;
        Ok(changed > 0)
    }

    /// Child が失くした `Ready` の行を、実体の無い `Failed` にする。
    pub async fn file_lost(&self, id: &str) -> Result<()> {
        sql("UPDATE kotoyose.files SET state='failed', path=NULL
                 WHERE id=$1 AND state='ready' AND machine<>$2")
        .bind(id)
        .bind(HOST_MACHINE)
        .execute(self.pool.db())
        .await?;
        Ok(())
    }

    /// `from` の状態の行だけを `to` にする。書き換えたら `true`。
    pub async fn set_file_state(&self, id: &str, from: FileState, to: FileState) -> Result<bool> {
        let changed = sql("UPDATE kotoyose.files SET state=$3 WHERE id=$1 AND state=$2")
            .bind(id)
            .bind(from.as_str())
            .bind(to.as_str())
            .execute(self.pool.db())
            .await?;
        Ok(changed > 0)
    }

    /// `inbox` の送っている途中の行を `Failed` にする (送り出しは再起動をまたいで続かない)。`keep` は今も
    /// 送っている id。
    pub async fn fail_delivering_files(&self, inbox: &str, keep: &[String]) -> Result<()> {
        sql("UPDATE kotoyose.files SET state='failed'
                 WHERE inbox=$1 AND state='delivering' AND NOT (id = ANY($2))")
        .bind(inbox)
        .bind(keep)
        .execute(self.pool.db())
        .await?;
        Ok(())
    }

    /// `inbox` の行のうち、Host の実体が要らなくなったもの (Child が受け取り終えた)。
    pub async fn delivered_file_ids(&self, inbox: &str) -> Result<HashSet<String>> {
        let ids: Vec<String> = scalar(
            "SELECT id FROM kotoyose.files WHERE inbox=$1 AND state='ready' AND machine<>$2",
        )
        .bind(inbox)
        .bind(HOST_MACHINE)
        .all(self.pool.db())
        .await?;
        Ok(ids.into_iter().collect())
    }

    /// turn で見せたファイルの、最後に使った時刻を進める。
    pub async fn touch_files(&self, ids: &[String], now: DateTime<Utc>) -> Result<()> {
        sql("UPDATE kotoyose.files SET last_used_at=$2 WHERE id=ANY($1)")
            .bind(ids)
            .bind(now)
            .execute(self.pool.db())
            .await?;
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
        let mut tx = self.pool.begin().await?;
        lock_files(&mut tx).await?;
        let rows: Vec<Row> = sql(format!(
            "DELETE FROM kotoyose.files AS f WHERE f.inbox=$4 AND NOT (f.id = ANY($3)) AND (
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
        .all(&mut tx)
        .await?;
        tx.commit().await?;
        records(rows)
    }

    /// `inbox` の受け取り途中の行を消して返す (受け取りは再起動をまたいで続かない)。`keep` は今も受け取り中の id。
    pub async fn remove_receiving_files(
        &self,
        inbox: &str,
        keep: &[String],
    ) -> Result<Vec<FileRecord>> {
        let rows: Vec<Row> = sql(format!(
            "DELETE FROM kotoyose.files AS f
                 WHERE f.inbox=$1 AND f.state='receiving' AND NOT (f.id = ANY($2))
                 RETURNING {COLUMNS}"
        ))
        .bind(inbox)
        .bind(keep)
        .all(self.pool.db())
        .await?;
        records(rows)
    }

    /// すべての行の id。置き場の、行の無いフォルダを見分けるのに使う。
    pub async fn file_ids(&self) -> Result<HashSet<String>> {
        let ids: Vec<String> = scalar("SELECT id FROM kotoyose.files")
            .all(self.pool.db())
            .await?;
        Ok(ids.into_iter().collect())
    }

    /// 保存先が再起動をまたいで残るか (メモリ版は残らない)。
    pub fn is_persistent(&self) -> bool {
        self.storage_kind() != StorageKind::Memory
    }

    pub fn storage_kind(&self) -> StorageKind {
        self.pool.kind()
    }

    /// 動かしたまま、今の内容を `to` へ書き出す (SQLite だけ)。
    pub async fn backup(&self, to: &std::path::Path) -> Result<()> {
        self.pool.backup(to).await
    }
}
