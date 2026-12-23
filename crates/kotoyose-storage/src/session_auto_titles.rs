//! 自動生成した会話タイトルの保存と、生成の対象になる turn の検索。
//!
//! 手動タイトル (`session_titles`) とは別の表に持つので、手動が常に勝ち、手動を消せば自動が見える。
//! 書き込みは「会話が残っているときだけ」の条件付き挿入で、削除と競合しても行は復活しない。

use super::{InteractionRecord, Memory, SessionRepository, meta, session_list};
use crate::error::{Result, StorageError};
use crate::nul::{reject_nul, scrub_nul_opt};
use chrono::{DateTime, Utc};
use serde::Serialize;

/// 手動タイトルと同じ長さの上限。
const TITLE_MAX_CHARS: usize = 160;
/// 理由コードの最大長。
const ERROR_CODE_MAX_CHARS: usize = 40;

/// 行の状態。`Done` だけが表示に使われる。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoTitleStatus {
    Done,
    Failed,
}

impl AutoTitleStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

/// `session_auto_titles` の 1 行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoTitle {
    /// `Done` のときだけ Some。
    pub title: Option<String>,
    pub state: AutoTitleStatus,
    /// `Failed` の理由コード (`timeout` など)。HTTP の本文や例外の文字列は入れない。
    pub error: Option<String>,
    pub connection: Option<String>,
    pub model: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct AutoTitleRow {
    title: Option<String>,
    state: String,
    error: Option<String>,
    connection: Option<String>,
    model: Option<String>,
    updated_at: DateTime<Utc>,
}

impl AutoTitleRow {
    fn into_auto_title(self) -> Option<AutoTitle> {
        let state = match self.state.as_str() {
            "done" => AutoTitleStatus::Done,
            "failed" => AutoTitleStatus::Failed,
            _ => return None,
        };
        Some(AutoTitle {
            title: self.title,
            state,
            error: self.error,
            connection: self.connection,
            model: self.model,
            updated_at: self.updated_at,
        })
    }
}

impl Memory {
    /// 表示に使える (`done` の) 自動タイトル。
    pub(super) fn done_auto_title(&self, key: &str) -> Option<String> {
        self.auto_titles
            .get(key)
            .filter(|row| row.state == AutoTitleStatus::Done)
            .and_then(|row| row.title.clone())
    }

    /// 削除されていない interaction が 1 件でもあるか。
    pub(super) fn has_live_interaction(&self, key: &str) -> bool {
        self.interactions
            .iter()
            .any(|row| row.conversation_key.as_deref() == Some(key) && row.deleted_at.is_none())
    }
}

/// 状態を問わない対象 turn か (削除されていない・admin 所有・子でない・wake でない)。
fn own_turn(row: &InteractionRecord, owner: &str) -> bool {
    row.deleted_at.is_none()
        && row.api_key_name.as_deref() == Some(owner)
        && row.metadata["is_subagent"] != true
        && row.metadata["agent_origin"] != "subagent"
        && row.metadata[meta::TURN_ORIGIN].is_null()
}

/// 自動タイトルの対象 turn か (`own_turn` のうち、完了・応答が空でない)。
fn eligible(row: &InteractionRecord, owner: &str) -> bool {
    own_turn(row, owner)
        && row.status == "completed"
        && row.response.as_deref().is_some_and(session_list::non_blank)
}

fn normalize_title(title: &str) -> Result<String> {
    let title: String = title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(TITLE_MAX_CHARS)
        .collect();
    if title.is_empty() {
        return Err(StorageError::Invalid("auto title must not be empty"));
    }
    Ok(title)
}

/// 理由コードは小文字・数字・`_` だけ。自由な文字列 (HTTP の本文など) を保存させない。
fn check_error_code(code: &str) -> Result<()> {
    let ok = !code.is_empty()
        && code.chars().count() <= ERROR_CODE_MAX_CHARS
        && code
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if ok {
        Ok(())
    } else {
        Err(StorageError::Invalid(
            "auto title error must be a reason code",
        ))
    }
}

impl SessionRepository {
    /// 生成した題を保存する。会話が残っていて、まだ行が無いときだけ入れて true を返す。
    /// 会話が削除済み・削除中、または行がすでにあれば何もせず false。
    pub async fn insert_auto_title_done(
        &self,
        key: &str,
        title: &str,
        connection: Option<&str>,
        model: Option<&str>,
    ) -> Result<bool> {
        let title = normalize_title(title)?;
        self.insert_auto_title(
            key,
            AutoTitle {
                title: Some(title),
                state: AutoTitleStatus::Done,
                error: None,
                connection: connection.map(str::to_owned),
                model: model.map(str::to_owned),
                updated_at: Utc::now(),
            },
        )
        .await
    }

    /// 最終的な失敗 (理由コードだけ) を保存する。条件は `insert_auto_title_done` と同じ。
    pub async fn insert_auto_title_failed(
        &self,
        key: &str,
        error: &str,
        connection: Option<&str>,
        model: Option<&str>,
    ) -> Result<bool> {
        check_error_code(error)?;
        self.insert_auto_title(
            key,
            AutoTitle {
                title: None,
                state: AutoTitleStatus::Failed,
                error: Some(error.to_owned()),
                connection: connection.map(str::to_owned),
                model: model.map(str::to_owned),
                updated_at: Utc::now(),
            },
        )
        .await
    }

    async fn insert_auto_title(&self, key: &str, mut row: AutoTitle) -> Result<bool> {
        reject_nul(key)?;
        scrub_nul_opt(&mut row.title);
        scrub_nul_opt(&mut row.error);
        scrub_nul_opt(&mut row.connection);
        scrub_nul_opt(&mut row.model);
        if let Some(pool) = self.pool.postgres() {
            // FOR SHARE で、会話の削除 (interactions の DELETE / UPDATE deleted_at) が
            // この挿入の完了まで待つ。削除は続けて session_auto_titles の行も消す。
            let inserted = sqlx::query(
                "INSERT INTO kotoyose.session_auto_titles(conversation_key,title,state,error,connection,model)
                 SELECT $1::text,$2::text,$3::text,$4::text,$5::text,$6::text
                 WHERE EXISTS (SELECT 1 FROM kotoyose.interactions
                               WHERE conversation_key=$1 AND deleted_at IS NULL FOR SHARE)
                 ON CONFLICT (conversation_key) DO NOTHING",
            )
            .bind(key)
            .bind(&row.title)
            .bind(row.state.as_str())
            .bind(&row.error)
            .bind(&row.connection)
            .bind(&row.model)
            .execute(pool)
            .await?;
            return Ok(inserted.rows_affected() > 0);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        if !memory.has_live_interaction(key) || memory.auto_titles.contains_key(key) {
            return Ok(false);
        }
        memory.auto_titles.insert(key.to_owned(), row);
        Ok(true)
    }

    /// 自動タイトルの行 (`done` も `failed` も)。
    pub async fn get_auto_title(&self, key: &str) -> Result<Option<AutoTitle>> {
        if let Some(pool) = self.pool.postgres() {
            let row: Option<AutoTitleRow> = sqlx::query_as(
                "SELECT title,state,error,connection,model,updated_at
                 FROM kotoyose.session_auto_titles WHERE conversation_key=$1",
            )
            .bind(key)
            .fetch_optional(pool)
            .await?;
            return Ok(row.and_then(AutoTitleRow::into_auto_title));
        }
        Ok(self
            .memory
            .lock()
            .map_err(|_| StorageError::Lock)?
            .auto_titles
            .get(key)
            .cloned())
    }

    /// 自動タイトルの対象になる、その会話の最初の turn。
    ///
    /// 削除されていない、`owner` 所有 (Console は admin)・委譲の子でない・wake でない・完了・
    /// 応答が空でない行のうち、`received_at`、同じ時刻なら `id` が最小のもの。
    /// Fork / Rewind で写した turn は `handoffs.kept` にあり、interactions に無いので数えない。
    pub async fn first_eligible_turn(
        &self,
        key: &str,
        owner: &str,
    ) -> Result<Option<InteractionRecord>> {
        if let Some(pool) = self.pool.postgres() {
            let sql = format!(
                "SELECT i.* FROM kotoyose.interactions i
                 WHERE i.conversation_key=$1 AND i.deleted_at IS NULL AND i.api_key_name=$2
                   AND COALESCE(i.metadata->>'is_subagent','false')<>'true'
                   AND COALESCE(i.metadata->>'agent_origin','')<>'subagent'
                   AND i.metadata->>'{}' IS NULL
                   AND i.status='completed' AND i.response ~ {}
                 ORDER BY i.received_at ASC, i.id ASC LIMIT 1",
                meta::TURN_ORIGIN,
                session_list::NON_BLANK
            );
            return Ok(sqlx::query_as(&sql)
                .bind(key)
                .bind(owner)
                .fetch_optional(pool)
                .await?);
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory
            .interactions
            .iter()
            .filter(|row| row.conversation_key.as_deref() == Some(key) && eligible(row, owner))
            .min_by_key(|row| (row.received_at, row.id))
            .cloned())
    }

    /// `before` より前にある、停止・失敗した対象 turn のうち最も古いもの。
    /// 対象と順序は `first_eligible_turn` と同じで、状態が `failed` の行を見る。
    pub async fn first_failed_turn_before(
        &self,
        key: &str,
        owner: &str,
        before: &InteractionRecord,
    ) -> Result<Option<InteractionRecord>> {
        if let Some(pool) = self.pool.postgres() {
            let sql = format!(
                "SELECT i.* FROM kotoyose.interactions i
                 WHERE i.conversation_key=$1 AND i.deleted_at IS NULL AND i.api_key_name=$2
                   AND COALESCE(i.metadata->>'is_subagent','false')<>'true'
                   AND COALESCE(i.metadata->>'agent_origin','')<>'subagent'
                   AND i.metadata->>'{}' IS NULL
                   AND i.status='failed' AND (i.received_at, i.id) < ($3, $4)
                 ORDER BY i.received_at ASC, i.id ASC LIMIT 1",
                meta::TURN_ORIGIN
            );
            return Ok(sqlx::query_as(&sql)
                .bind(key)
                .bind(owner)
                .bind(before.received_at)
                .bind(before.id)
                .fetch_optional(pool)
                .await?);
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(memory
            .interactions
            .iter()
            .filter(|row| {
                row.conversation_key.as_deref() == Some(key)
                    && own_turn(row, owner)
                    && row.status == "failed"
                    && (row.received_at, row.id) < (before.received_at, before.id)
            })
            .min_by_key(|row| (row.received_at, row.id))
            .cloned())
    }
}
