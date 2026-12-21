//! 委譲の子の承認の判断の記録 (`approval_decisions`)。
//!
//! 保存層は中身を解釈しない。`tool_title` と `reason` は呼び出し側が伏せた後の文字列で、ここでは長さの上限
//! (200 文字) と NUL の置き換えだけを行う。保持は 30 日・10,000 行で、書き込みのたびに古い順に消す。

use super::{Memory, SessionRepository};
use crate::error::{Result, StorageError};
use crate::nul::{reject_nul, scrub_nul_opt, scrub_nul_string};
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;

/// 保持する日数。
pub const DECISION_RETENTION_DAYS: i64 = 30;
/// 保持する行数。超えたら古い順に消す。
pub const DECISION_MAX_ROWS: usize = 10_000;
/// 道具の title と理由の最大文字数。
pub const DECISION_TEXT_MAX_CHARS: usize = 200;
/// 一覧の 1 回の上限。
pub const DECISION_LIST_MAX: usize = 500;

/// `approval_decisions` の 1 行。
#[derive(Clone, Debug, PartialEq, Serialize, sqlx::FromRow)]
pub struct ApprovalDecision {
    /// 書き込み時に割り当てる。
    #[serde(default)]
    pub id: i64,
    pub at: DateTime<Utc>,
    /// 承認を求めた子の会話。
    pub conversation_key: String,
    pub parent_conversation_key: Option<String>,
    pub task_id: Option<String>,
    /// 伏せ済みの道具の title (200 文字まで)。
    pub tool_title: String,
    pub kind: String,
    /// `read` / `edit` / `execute` / `other`。
    pub class: String,
    /// `rule` / `judge` / `parent` / `user`。
    pub stage: String,
    /// `allow` / `deny` / `pass`。runtime が上限などで直した後の、最後の結果。
    pub decision: String,
    /// 判断役が答えた元の結果 (`allow` / `deny` / `unsure`)。答えが無い (落ちた・呼ばなかった) ときは None。
    /// `decision` と食い違うとき (許したが team limit・入力の不備で `pass` に落とした) が分かる。
    pub judge_decision: Option<String>,
    /// 伏せ済みの理由 (200 文字まで)。
    pub reason: String,
    pub connection: Option<String>,
    pub model: Option<String>,
    pub latency_ms: Option<i64>,
}

/// 一覧の絞り込み。`conversation` は子・親のどちらの会話キーにも当てる。
#[derive(Clone, Debug, Default)]
pub struct DecisionFilter {
    pub conversation: Option<String>,
    pub task: Option<String>,
    pub limit: usize,
}

fn cap_chars(text: &mut String, max: usize) {
    if let Some((end, _)) = text.char_indices().nth(max) {
        text.truncate(end);
    }
}

impl ApprovalDecision {
    /// NUL を置き換え、長さの上限に収める (文字の途中では切らない)。
    fn bounded(mut self) -> Self {
        scrub_nul_string(&mut self.tool_title);
        scrub_nul_string(&mut self.reason);
        scrub_nul_string(&mut self.kind);
        scrub_nul_string(&mut self.class);
        scrub_nul_string(&mut self.stage);
        scrub_nul_string(&mut self.decision);
        scrub_nul_opt(&mut self.connection);
        scrub_nul_opt(&mut self.model);
        scrub_nul_opt(&mut self.judge_decision);
        cap_chars(&mut self.tool_title, DECISION_TEXT_MAX_CHARS);
        cap_chars(&mut self.reason, DECISION_TEXT_MAX_CHARS);
        cap_chars(&mut self.kind, DECISION_TEXT_MAX_CHARS);
        for text in [&mut self.connection, &mut self.model]
            .into_iter()
            .flatten()
        {
            cap_chars(text, DECISION_TEXT_MAX_CHARS);
        }
        self
    }
}

fn check(row: &ApprovalDecision) -> Result<()> {
    if row.conversation_key.is_empty() {
        return Err(StorageError::Invalid("a decision needs a conversation"));
    }
    // 引き当てに使うキーは置き換えずに拒否する。
    reject_nul(&row.conversation_key)?;
    if let Some(parent) = &row.parent_conversation_key {
        reject_nul(parent)?;
    }
    if let Some(task) = &row.task_id {
        reject_nul(task)?;
    }
    if !matches!(row.stage.as_str(), "rule" | "judge" | "parent" | "user") {
        return Err(StorageError::Invalid("unknown decision stage"));
    }
    if !matches!(row.decision.as_str(), "allow" | "deny" | "pass") {
        return Err(StorageError::Invalid("unknown decision"));
    }
    if let Some(judged) = &row.judge_decision
        && !matches!(judged.as_str(), "allow" | "deny" | "unsure")
    {
        return Err(StorageError::Invalid("unknown judge decision"));
    }
    Ok(())
}

impl Memory {
    pub(super) fn delete_decisions_of(&mut self, key: &str) {
        self.decisions.retain(|_, row| {
            row.conversation_key != key && row.parent_conversation_key.as_deref() != Some(key)
        });
    }
}

const COLUMNS: &str = "id,at,conversation_key,parent_conversation_key,task_id,tool_title,kind,class,\
    stage,decision,judge_decision,reason,connection,model,latency_ms";

impl SessionRepository {
    /// 判断を 1 行書き、保持の上限 (30 日・10,000 行) を超えた古い行を消す。書いた行の id を返す。
    /// 行数は「新しい id から 10,000 件より前 (`id <= 新しい id - 10,000`)」を消す形で、メモリも同じ。
    pub async fn insert_approval_decision(&self, row: &ApprovalDecision) -> Result<i64> {
        check(row)?;
        let row = row.clone().bounded();
        let cutoff = Utc::now() - Duration::days(DECISION_RETENTION_DAYS);
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO kotoyose.approval_decisions(at,conversation_key,parent_conversation_key,task_id,
                    tool_title,kind,class,stage,decision,judge_decision,reason,connection,model,latency_ms)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14) RETURNING id",
            )
            .bind(row.at)
            .bind(&row.conversation_key)
            .bind(&row.parent_conversation_key)
            .bind(&row.task_id)
            .bind(&row.tool_title)
            .bind(&row.kind)
            .bind(&row.class)
            .bind(&row.stage)
            .bind(&row.decision)
            .bind(&row.judge_decision)
            .bind(&row.reason)
            .bind(&row.connection)
            .bind(&row.model)
            .bind(row.latency_ms)
            .fetch_one(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM kotoyose.approval_decisions WHERE at < $1")
                .bind(cutoff)
                .execute(&mut *tx)
                .await?;
            // 行数の上限: 新しい id から数えて上限より前の行を消す (id は単調に増える)。
            sqlx::query("DELETE FROM kotoyose.approval_decisions WHERE id <= $1")
                .bind(id - i64::try_from(DECISION_MAX_ROWS).unwrap_or(i64::MAX))
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(id);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        memory.next_decision_id += 1;
        let id = memory.next_decision_id;
        memory.decisions.insert(id, ApprovalDecision { id, ..row });
        memory.decisions.retain(|_, stored| stored.at >= cutoff);
        let oldest_kept = id - i64::try_from(DECISION_MAX_ROWS).unwrap_or(i64::MAX);
        memory
            .decisions
            .retain(|stored_id, _| *stored_id > oldest_kept);
        Ok(id)
    }

    /// 新しい順の一覧。`limit` は 1〜`DECISION_LIST_MAX` に収める (0 は 100)。
    pub async fn list_approval_decisions(
        &self,
        filter: &DecisionFilter,
    ) -> Result<Vec<ApprovalDecision>> {
        let limit = match filter.limit {
            0 => 100,
            n => n.min(DECISION_LIST_MAX),
        };
        // 保持の期間より古い行は、まだ消えていなくても返さない。
        let cutoff = Utc::now() - Duration::days(DECISION_RETENTION_DAYS);
        if let Some(pool) = self.pool.postgres() {
            return Ok(sqlx::query_as(&format!(
                "SELECT {COLUMNS} FROM kotoyose.approval_decisions
                 WHERE ($1::text IS NULL OR conversation_key=$1 OR parent_conversation_key=$1)
                   AND ($2::text IS NULL OR task_id=$2) AND at >= $4
                 ORDER BY id DESC LIMIT $3"
            ))
            .bind(&filter.conversation)
            .bind(&filter.task)
            .bind(i64::try_from(limit).unwrap_or(100))
            .bind(cutoff)
            .fetch_all(pool)
            .await?);
        }
        Ok(self
            .memory
            .lock()
            .map_err(|_| StorageError::Lock)?
            .decisions
            .values()
            .rev()
            .filter(|row| {
                row.at >= cutoff
                    && filter.conversation.as_deref().is_none_or(|key| {
                        row.conversation_key == key
                            || row.parent_conversation_key.as_deref() == Some(key)
                    })
                    && filter
                        .task
                        .as_deref()
                        .is_none_or(|task| row.task_id.as_deref() == Some(task))
            })
            .take(limit)
            .cloned()
            .collect())
    }
}
