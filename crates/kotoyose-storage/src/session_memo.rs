//! 会話ごとのやることメモ (`session_memo_items`)。agent と利用者が同じ 1 枚を書き換える。
//!
//! 1 回の変更は、会話の今の全項目に当ててから差分を書く。上限と保護の判定を競合の下でも保ち、一部だけが
//! 残らないように、会話ごとの advisory lock (PG) かメモリのロックの中で行う。

use super::{Memory, SessionRepository};
use crate::error::{Result, StorageError};
use crate::nul::reject_nul;
use chrono::{DateTime, SubsecRound, Utc};
use serde::{Deserialize, Serialize};

pub const MEMO_TEXT_MAX_CHARS: usize = 500;
/// 1 会話の未完了の項目の上限。
pub const MEMO_OPEN_MAX: usize = 100;
/// 残す完了の項目の数。超えた分は完了の古いものから消す。
pub const MEMO_DONE_MAX: usize = 50;
/// 1 回の変更に含められる操作 (追加・更新・削除の合計) の上限。
pub const MEMO_CHANGES_MAX: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum MemoKind {
    Todo,
    Decision,
    Note,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum MemoStatus {
    Open,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum MemoAuthor {
    User,
    Agent,
}

#[derive(Clone, Debug, PartialEq, Serialize, sqlx::FromRow)]
pub struct MemoItem {
    pub id: String,
    /// 呼び出し側は会話を指定して読むので、応答には載せない。
    #[serde(skip)]
    pub conversation_key: String,
    pub kind: MemoKind,
    pub status: MemoStatus,
    pub text: String,
    pub author: MemoAuthor,
    /// 項目を足した turn。agent が足した項目だけが持つ。
    pub turn_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub done_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct MemoAdd {
    pub kind: MemoKind,
    pub text: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct MemoUpdate {
    pub id: String,
    pub kind: Option<MemoKind>,
    pub text: Option<String>,
    pub status: Option<MemoStatus>,
}

/// 1 回で行う変更。更新、削除、追加の順に当てる。
#[derive(Clone, Debug, Default)]
pub struct MemoChange {
    pub add: Vec<MemoAdd>,
    pub update: Vec<MemoUpdate>,
    pub remove: Vec<String>,
    /// 完了の項目をまとめて消す。
    pub clear_done: bool,
}

/// 変更する人。agent は利用者が書いた項目の状態だけを変えられる。
#[derive(Clone, Copy, Debug)]
pub enum MemoWriter<'a> {
    User,
    Agent { turn_id: Option<&'a str> },
}

/// 変更を断った理由。断った変更は何も書かない。文面は API と道具の応答にそのまま出す。
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MemoRejection {
    /// 会話が (未削除の interaction が 1 件も) 無い。
    #[error("This conversation does not exist")]
    ConversationGone,
    #[error("No memo item with id {0}")]
    NotFound(String),
    /// agent が、利用者の書いた項目の本文・種類を変えようとしたか、消そうとした。
    #[error(
        "Item {0} was written by the user: you can change only its status, not its text or kind, and you cannot remove it"
    )]
    Protected(String),
    #[error("text must be 1 to {MEMO_TEXT_MAX_CHARS} characters")]
    InvalidText,
    #[error(
        "The memo can hold at most {MEMO_OPEN_MAX} open items: mark finished ones done or remove some first"
    )]
    TooManyOpen,
    #[error("At most {MEMO_CHANGES_MAX} changes (add, update and remove together) per call")]
    TooManyChanges,
}

/// 変更後の全項目か、断った理由。
pub type MemoOutcome = std::result::Result<Vec<MemoItem>, MemoRejection>;

const COLUMNS: &str =
    "id,conversation_key,kind,status,text,author,turn_id,created_at,updated_at,done_at";

fn normalize(text: &str) -> std::result::Result<String, MemoRejection> {
    let text = text
        .replace('\0', "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if text.is_empty() || text.chars().count() > MEMO_TEXT_MAX_CHARS {
        return Err(MemoRejection::InvalidText);
    }
    Ok(text)
}

fn open_count(items: &[MemoItem]) -> usize {
    items
        .iter()
        .filter(|item| item.status == MemoStatus::Open)
        .count()
}

/// `items` (作成順) に変更を当てる。失敗したときの `items` は途中の状態なので、呼び出し側は捨てる。
fn apply(
    items: &mut Vec<MemoItem>,
    key: &str,
    writer: MemoWriter<'_>,
    change: &MemoChange,
) -> std::result::Result<(), MemoRejection> {
    // PostgreSQL の timestamptz の精度に揃え、書いた直後の応答と読み直した値を一致させる。
    let now = Utc::now().trunc_subsecs(6);
    let agent = matches!(writer, MemoWriter::Agent { .. });
    let open_before = open_count(items);
    for update in &change.update {
        let item = items
            .iter_mut()
            .find(|item| item.id == update.id)
            .ok_or_else(|| MemoRejection::NotFound(update.id.clone()))?;
        let kind = update.kind.unwrap_or(item.kind);
        let status = update.status.unwrap_or(item.status);
        let text = match &update.text {
            Some(text) => normalize(text)?,
            None => item.text.clone(),
        };
        let rewritten = kind != item.kind || text != item.text;
        if agent && item.author == MemoAuthor::User && rewritten {
            return Err(MemoRejection::Protected(item.id.clone()));
        }
        if !rewritten && status == item.status {
            continue;
        }
        if status != item.status {
            item.done_at = (status == MemoStatus::Done).then_some(now);
        }
        item.kind = kind;
        item.status = status;
        item.text = text;
        item.updated_at = now;
    }
    for id in &change.remove {
        let index = items
            .iter()
            .position(|item| &item.id == id)
            .ok_or_else(|| MemoRejection::NotFound(id.clone()))?;
        if agent && items[index].author == MemoAuthor::User {
            return Err(MemoRejection::Protected(id.clone()));
        }
        items.remove(index);
    }
    if change.clear_done {
        items.retain(|item| item.status != MemoStatus::Done);
    }
    for add in &change.add {
        let (author, turn_id) = match writer {
            MemoWriter::User => (MemoAuthor::User, None),
            MemoWriter::Agent { turn_id } => (MemoAuthor::Agent, turn_id),
        };
        items.push(MemoItem {
            id: format!("memo_{}", uuid::Uuid::new_v4().simple()),
            conversation_key: key.to_owned(),
            kind: add.kind,
            status: MemoStatus::Open,
            text: normalize(&add.text)?,
            author,
            turn_id: turn_id.map(str::to_owned),
            created_at: now,
            updated_at: now,
            done_at: None,
        });
    }
    let open = open_count(items);
    if open > MEMO_OPEN_MAX && open > open_before {
        return Err(MemoRejection::TooManyOpen);
    }
    prune_done(items);
    Ok(())
}

fn prune_done(items: &mut Vec<MemoItem>) {
    let mut done: Vec<_> = items
        .iter()
        .filter(|item| item.status == MemoStatus::Done)
        .map(|item| (item.done_at, item.id.clone()))
        .collect();
    let Some(excess) = done.len().checked_sub(MEMO_DONE_MAX) else {
        return;
    };
    // 同じ時刻なら作成順 (安定ソート) で古い方から消す。
    done.sort_by_key(|(done_at, _)| *done_at);
    items.retain(|item| !done[..excess].iter().any(|(_, id)| *id == item.id));
}

/// 会話の削除と同じ錠の中で確かめるので、削除の後に行は残らない。
async fn live_conversation(conn: &mut sqlx::PgConnection, key: &str) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM kotoyose.interactions
                        WHERE conversation_key=$1 AND deleted_at IS NULL)",
    )
    .bind(key)
    .fetch_one(conn)
    .await?)
}

async fn read_items(conn: &mut sqlx::PgConnection, key: &str) -> Result<Vec<MemoItem>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM kotoyose.session_memo_items WHERE conversation_key=$1 ORDER BY seq"
    ))
    .bind(key)
    .fetch_all(conn)
    .await?)
}

async fn write_difference(
    conn: &mut sqlx::PgConnection,
    key: &str,
    before: &[MemoItem],
    after: &[MemoItem],
) -> Result<()> {
    let removed: Vec<&str> = before
        .iter()
        .filter(|old| !after.iter().any(|item| item.id == old.id))
        .map(|old| old.id.as_str())
        .collect();
    if !removed.is_empty() {
        sqlx::query(
            "DELETE FROM kotoyose.session_memo_items WHERE conversation_key=$1 AND id=ANY($2)",
        )
        .bind(key)
        .bind(removed)
        .execute(&mut *conn)
        .await?;
    }
    for item in after {
        let statement = match before.iter().find(|old| old.id == item.id) {
            Some(old) if old == item => continue,
            Some(_) => {
                "UPDATE kotoyose.session_memo_items
                 SET kind=$3, status=$4, text=$5, author=$6, turn_id=$7, created_at=$8,
                     updated_at=$9, done_at=$10
                 WHERE id=$1 AND conversation_key=$2"
            }
            None => {
                "INSERT INTO kotoyose.session_memo_items
                     (id,conversation_key,kind,status,text,author,turn_id,created_at,updated_at,done_at)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)"
            }
        };
        sqlx::query(statement)
            .bind(&item.id)
            .bind(key)
            .bind(item.kind)
            .bind(item.status)
            .bind(&item.text)
            .bind(item.author)
            .bind(&item.turn_id)
            .bind(item.created_at)
            .bind(item.updated_at)
            .bind(item.done_at)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

impl Memory {
    fn memo_of(&self, key: &str) -> Vec<MemoItem> {
        self.memo.get(key).cloned().unwrap_or_default()
    }
}

impl SessionRepository {
    /// 会話のメモの全項目 (作成順)。会話が無ければ None。
    pub async fn memo_items(&self, key: &str) -> Result<Option<Vec<MemoItem>>> {
        reject_nul(key)?;
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            if !live_conversation(&mut tx, key).await? {
                return Ok(None);
            }
            let items = read_items(&mut tx, key).await?;
            tx.commit().await?;
            return Ok(Some(items));
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory
            .has_live_interaction(key)
            .then(|| memory.memo_of(key)))
    }

    /// メモを変更する。全部成功するか、何も書かないかのどちらか。
    pub async fn change_memo(
        &self,
        key: &str,
        writer: MemoWriter<'_>,
        change: MemoChange,
    ) -> Result<MemoOutcome> {
        reject_nul(key)?;
        if change.add.len() + change.update.len() + change.remove.len() > MEMO_CHANGES_MAX {
            return Ok(Err(MemoRejection::TooManyChanges));
        }
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            super::session_queue::lock_queue(&mut tx, key).await?;
            if !live_conversation(&mut tx, key).await? {
                return Ok(Err(MemoRejection::ConversationGone));
            }
            let before = read_items(&mut tx, key).await?;
            let mut items = before.clone();
            if let Err(rejection) = apply(&mut items, key, writer, &change) {
                return Ok(Err(rejection));
            }
            write_difference(&mut tx, key, &before, &items).await?;
            tx.commit().await?;
            return Ok(Ok(items));
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        if !memory.has_live_interaction(key) {
            return Ok(Err(MemoRejection::ConversationGone));
        }
        let mut items = memory.memo_of(key);
        if let Err(rejection) = apply(&mut items, key, writer, &change) {
            return Ok(Err(rejection));
        }
        memory.memo.insert(key.to_owned(), items.clone());
        Ok(Ok(items))
    }
}
