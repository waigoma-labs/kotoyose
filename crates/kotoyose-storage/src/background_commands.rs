//! バックグラウンドのコマンド (`background_commands`) の保存。
//!
//! 保存層は中身を解釈しない。`command`・`label`・`output_tail` は呼び出し側が伏せた後の文字列で、ここでは長さの
//! 上限だけ守る。書き込みは何度呼んでも同じ結果になる (開始の挿入は既にあれば何もせず、終わりの更新は
//! `running` の行にだけ効く)。開始と終わりの書き込みが前後しても、終わった行が残る。

use super::{Memory, SessionRepository};
use crate::error::{Result, StorageError};
use crate::nul::{reject_nul, scrub_nul_opt, scrub_nul_string};
use chrono::{DateTime, Utc};
use serde::Serialize;

/// 保存する出力の末尾の上限 (バイト)。
pub const TAIL_STORED_MAX_BYTES: usize = 32 * 1024;
const COMMAND_MAX_CHARS: usize = 32 * 1024;
const LABEL_MAX_CHARS: usize = 200;

/// `background_commands` の 1 行。
#[derive(Clone, Debug, PartialEq, Serialize, sqlx::FromRow)]
pub struct BackgroundCommand {
    pub id: String,
    pub owner: String,
    pub conversation_key: String,
    pub label: Option<String>,
    /// 伏せ済みの命令。
    pub command: String,
    /// `local` / `isolated`。
    pub place: String,
    pub cwd: String,
    /// `running` / `exited` / `killed` / `timeout` / `lost`。
    pub status: String,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    /// 親の会話が結果を受け取った (または読んだ) 時刻。
    pub delivered_at: Option<DateTime<Utc>>,
    /// 伏せ済みの出力の末尾。
    pub output_tail: Option<String>,
    pub output_bytes: i64,
    pub truncated: bool,
    /// プロセスグループの先頭。Host の再起動後に残りを止めるときだけ使う。
    pub pgid: Option<i32>,
    /// 起動時刻などから作る、そのプロセスを見分ける印。pgid の使い回しと取り違えないため。
    pub proc_token: Option<String>,
    /// 起動した Host の置き場の名前 (`host_<hex>`)。再起動後の回復で、別の Host の行に触らないために使う。
    pub host: Option<String>,
    /// 取り消した主体 (`user` = 利用者が Console から止めた)。agent の `cancel_command` や自然な終わりでは `None`。
    pub stopped_by: Option<String>,
}

impl BackgroundCommand {
    pub fn is_running(&self) -> bool {
        self.status == "running"
    }

    /// 道具の出力や命令に混ざった NUL を置き換える (PostgreSQL は NUL を持てない)。1 文字は 1 文字のまま。
    fn scrub_nul(&mut self) {
        scrub_nul_opt(&mut self.label);
        scrub_nul_string(&mut self.command);
        scrub_nul_string(&mut self.place);
        scrub_nul_string(&mut self.cwd);
        scrub_nul_string(&mut self.status);
        scrub_nul_opt(&mut self.output_tail);
        scrub_nul_opt(&mut self.proc_token);
        scrub_nul_opt(&mut self.host);
        scrub_nul_opt(&mut self.stopped_by);
    }

    /// 長さの上限に収める (文字の途中では切らない)。
    fn bounded(mut self) -> Self {
        self.scrub_nul();
        cap_chars(&mut self.command, COMMAND_MAX_CHARS);
        if let Some(label) = &mut self.label {
            cap_chars(label, LABEL_MAX_CHARS);
        }
        if let Some(tail) = &mut self.output_tail
            && tail.len() > TAIL_STORED_MAX_BYTES
        {
            let cut = tail.ceil_char_boundary(tail.len() - TAIL_STORED_MAX_BYTES);
            tail.drain(..cut);
        }
        self
    }
}

fn cap_chars(text: &mut String, max: usize) {
    if let Some((end, _)) = text.char_indices().nth(max) {
        text.truncate(end);
    }
}

fn is_finished(status: &str) -> bool {
    matches!(status, "exited" | "killed" | "timeout" | "lost")
}

fn check(row: &BackgroundCommand) -> Result<()> {
    if row.id.is_empty() || row.owner.is_empty() || row.conversation_key.is_empty() {
        return Err(StorageError::Invalid(
            "a command needs an id, an owner and a conversation",
        ));
    }
    // id・owner・会話キーは引き当てに使うので、置き換えずに拒否する。
    reject_nul(&row.id)?;
    reject_nul(&row.owner)?;
    reject_nul(&row.conversation_key)?;
    if row.status != "running" && !is_finished(&row.status) {
        return Err(StorageError::Invalid("unknown command status"));
    }
    Ok(())
}

impl Memory {
    pub(super) fn delete_commands_of(&mut self, key: &str) {
        self.commands.retain(|_, row| row.conversation_key != key);
    }
}

const COLUMNS: &str = "id,owner,conversation_key,label,command,place,cwd,status,exit_code,signal,\
    started_at,ended_at,delivered_at,output_tail,output_bytes,truncated,pgid,proc_token,host,stopped_by";

impl SessionRepository {
    /// 開始した行を入れる。すでにあれば (終わりの書き込みが先に着いたとき) 何もしない。
    pub async fn insert_command(&self, row: &BackgroundCommand) -> Result<()> {
        check(row)?;
        let row = row.clone().bounded();
        if let Some(pool) = self.pool.postgres() {
            sqlx::query(&format!(
                "INSERT INTO kotoyose.background_commands({COLUMNS})
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20)
                 ON CONFLICT (id) DO NOTHING"
            ))
            .bind(&row.id)
            .bind(&row.owner)
            .bind(&row.conversation_key)
            .bind(&row.label)
            .bind(&row.command)
            .bind(&row.place)
            .bind(&row.cwd)
            .bind(&row.status)
            .bind(row.exit_code)
            .bind(row.signal)
            .bind(row.started_at)
            .bind(row.ended_at)
            .bind(row.delivered_at)
            .bind(&row.output_tail)
            .bind(row.output_bytes)
            .bind(row.truncated)
            .bind(row.pgid)
            .bind(&row.proc_token)
            .bind(&row.host)
            .bind(&row.stopped_by)
            .execute(pool)
            .await?;
            return Ok(());
        }
        self.memory
            .lock()
            .map_err(|_| StorageError::Lock)?
            .commands
            .entry(row.id.clone())
            .or_insert(row);
        Ok(())
    }

    /// 終わった状態を書く。行がまだ無ければ入れる。すでに終わった行は変えず、`delivered_at` も触らない。
    pub async fn finish_command(&self, row: &BackgroundCommand) -> Result<()> {
        check(row)?;
        if !is_finished(&row.status) {
            return Err(StorageError::Invalid(
                "a finished command has a final status",
            ));
        }
        let row = row.clone().bounded();
        if let Some(pool) = self.pool.postgres() {
            sqlx::query(&format!(
                "INSERT INTO kotoyose.background_commands({COLUMNS})
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20)
                 ON CONFLICT (id) DO UPDATE SET
                    status=EXCLUDED.status, exit_code=EXCLUDED.exit_code, signal=EXCLUDED.signal,
                    ended_at=EXCLUDED.ended_at, output_tail=EXCLUDED.output_tail,
                    output_bytes=EXCLUDED.output_bytes, truncated=EXCLUDED.truncated,
                    stopped_by=EXCLUDED.stopped_by
                 WHERE kotoyose.background_commands.status='running'"
            ))
            .bind(&row.id)
            .bind(&row.owner)
            .bind(&row.conversation_key)
            .bind(&row.label)
            .bind(&row.command)
            .bind(&row.place)
            .bind(&row.cwd)
            .bind(&row.status)
            .bind(row.exit_code)
            .bind(row.signal)
            .bind(row.started_at)
            .bind(row.ended_at)
            .bind(row.delivered_at)
            .bind(&row.output_tail)
            .bind(row.output_bytes)
            .bind(row.truncated)
            .bind(row.pgid)
            .bind(&row.proc_token)
            .bind(&row.host)
            .bind(&row.stopped_by)
            .execute(pool)
            .await?;
            return Ok(());
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        match memory.commands.get_mut(&row.id) {
            Some(stored) if stored.is_running() => {
                stored.status = row.status;
                stored.exit_code = row.exit_code;
                stored.signal = row.signal;
                stored.ended_at = row.ended_at;
                stored.output_tail = row.output_tail;
                stored.output_bytes = row.output_bytes;
                stored.truncated = row.truncated;
                stored.stopped_by = row.stopped_by;
            }
            Some(_) => {}
            None => {
                memory.commands.insert(row.id.clone(), row);
            }
        }
        Ok(())
    }

    /// 持ち主の会話のコマンド 1 本。
    pub async fn get_command(
        &self,
        owner: &str,
        key: &str,
        id: &str,
    ) -> Result<Option<BackgroundCommand>> {
        if let Some(pool) = self.pool.postgres() {
            return Ok(sqlx::query_as(&format!(
                "SELECT {COLUMNS} FROM kotoyose.background_commands
                 WHERE id=$1 AND owner=$2 AND conversation_key=$3"
            ))
            .bind(id)
            .bind(owner)
            .bind(key)
            .fetch_optional(pool)
            .await?);
        }
        Ok(self
            .memory
            .lock()
            .map_err(|_| StorageError::Lock)?
            .commands
            .get(id)
            .filter(|row| row.owner == owner && row.conversation_key == key)
            .cloned())
    }

    /// 会話のコマンド (始めた順)。
    pub async fn list_commands(&self, owner: &str, key: &str) -> Result<Vec<BackgroundCommand>> {
        if let Some(pool) = self.pool.postgres() {
            return Ok(sqlx::query_as(&format!(
                "SELECT {COLUMNS} FROM kotoyose.background_commands
                 WHERE owner=$1 AND conversation_key=$2 ORDER BY started_at, id"
            ))
            .bind(owner)
            .bind(key)
            .fetch_all(pool)
            .await?);
        }
        let mut rows: Vec<_> = self
            .memory
            .lock()
            .map_err(|_| StorageError::Lock)?
            .commands
            .values()
            .filter(|row| row.owner == owner && row.conversation_key == key)
            .cloned()
            .collect();
        rows.sort_by(|a, b| (a.started_at, &a.id).cmp(&(b.started_at, &b.id)));
        Ok(rows)
    }

    /// 会話の「今見せるべき」コマンドの数: 実行中のものと、`since` 以降に終わったもの。`known` の ID (呼び出し側が
    /// すでに数えたもの) は数えない。行は読まず、数だけを返す。
    pub async fn count_recent_commands(
        &self,
        owner: &str,
        key: &str,
        since: DateTime<Utc>,
        known: &[String],
    ) -> Result<usize> {
        if let Some(pool) = self.pool.postgres() {
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM kotoyose.background_commands
                 WHERE owner=$1 AND conversation_key=$2
                   AND (status='running' OR ended_at >= $3) AND NOT (id = ANY($4))",
            )
            .bind(owner)
            .bind(key)
            .bind(since)
            .bind(known)
            .fetch_one(pool)
            .await?;
            return Ok(usize::try_from(count).unwrap_or(0));
        }
        Ok(self
            .memory
            .lock()
            .map_err(|_| StorageError::Lock)?
            .commands
            .values()
            .filter(|row| {
                row.owner == owner
                    && row.conversation_key == key
                    && (row.is_running() || row.ended_at.is_some_and(|end| end >= since))
                    && !known.contains(&row.id)
            })
            .count())
    }

    /// `running` の行がある Host の名前 (重複なし)。`host` が無い行は含めない。
    pub async fn running_command_hosts(&self) -> Result<Vec<String>> {
        if let Some(pool) = self.pool.postgres() {
            return Ok(sqlx::query_scalar(
                "SELECT DISTINCT host FROM kotoyose.background_commands
                 WHERE status='running' AND host IS NOT NULL ORDER BY host",
            )
            .fetch_all(pool)
            .await?);
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let mut hosts: Vec<_> = memory
            .commands
            .values()
            .filter(|row| row.is_running())
            .filter_map(|row| row.host.clone())
            .collect();
        hosts.sort();
        hosts.dedup();
        Ok(hosts)
    }

    /// 起動時に、`running` のまま残った行のうち、持ち主の Host がいないもの (`dead_hosts` にある Host の行と、Host の
    /// 分からない行) を `lost` にして返す (返す行は更新前の pgid と印を持つ)。ほかの Host の行には触らない。
    /// 1 回の更新で済ませるので、同時に呼んでも同じ行を二重に返さない。
    pub async fn lose_running_commands(
        &self,
        now: DateTime<Utc>,
        dead_hosts: &[String],
    ) -> Result<Vec<BackgroundCommand>> {
        if let Some(pool) = self.pool.postgres() {
            return Ok(sqlx::query_as(&format!(
                "UPDATE kotoyose.background_commands SET status='lost', ended_at=$1
                 WHERE status='running' AND (host IS NULL OR host = ANY($2)) RETURNING {COLUMNS}"
            ))
            .bind(now)
            .bind(dead_hosts)
            .fetch_all(pool)
            .await?);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let mut lost = Vec::new();
        for row in memory.commands.values_mut().filter(|row| {
            row.is_running()
                && row
                    .host
                    .as_ref()
                    .is_none_or(|host| dead_hosts.contains(host))
        }) {
            row.status = "lost".into();
            row.ended_at = Some(now);
            lost.push(row.clone());
        }
        Ok(lost)
    }

    /// 終わって `since` 以降で、まだ親へ届いていない (読まれていない) コマンド。
    pub async fn undelivered_commands(
        &self,
        owner: &str,
        since: DateTime<Utc>,
    ) -> Result<Vec<BackgroundCommand>> {
        if let Some(pool) = self.pool.postgres() {
            return Ok(sqlx::query_as(&format!(
                "SELECT {COLUMNS} FROM kotoyose.background_commands
                 WHERE owner=$1 AND ended_at IS NOT NULL AND ended_at >= $2 AND delivered_at IS NULL
                 ORDER BY ended_at, id"
            ))
            .bind(owner)
            .bind(since)
            .fetch_all(pool)
            .await?);
        }
        let mut rows: Vec<_> = self
            .memory
            .lock()
            .map_err(|_| StorageError::Lock)?
            .commands
            .values()
            .filter(|row| {
                row.owner == owner
                    && row.delivered_at.is_none()
                    && row.ended_at.is_some_and(|end| end >= since)
            })
            .cloned()
            .collect();
        rows.sort_by(|a, b| (a.ended_at, &a.id).cmp(&(b.ended_at, &b.id)));
        Ok(rows)
    }

    /// 親へ届いた (読まれた) 印を付ける。すでに付いていれば最初の時刻を残す。
    pub async fn mark_commands_delivered(&self, ids: &[String], at: DateTime<Utc>) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        if let Some(pool) = self.pool.postgres() {
            sqlx::query(
                "UPDATE kotoyose.background_commands SET delivered_at=COALESCE(delivered_at,$2)
                 WHERE id=ANY($1)",
            )
            .bind(ids)
            .bind(at)
            .execute(pool)
            .await?;
            return Ok(());
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        for id in ids {
            if let Some(row) = memory.commands.get_mut(id) {
                row.delivered_at.get_or_insert(at);
            }
        }
        Ok(())
    }

    /// 行を消す (メモリの台帳から外れたもの)。消した数を返す。
    pub async fn delete_commands(&self, ids: &[String]) -> Result<u64> {
        if ids.is_empty() {
            return Ok(0);
        }
        if let Some(pool) = self.pool.postgres() {
            return Ok(
                sqlx::query("DELETE FROM kotoyose.background_commands WHERE id=ANY($1)")
                    .bind(ids)
                    .execute(pool)
                    .await?
                    .rows_affected(),
            );
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        Ok(ids
            .iter()
            .filter(|id| memory.commands.remove(*id).is_some())
            .count() as u64)
    }

    /// `cutoff` より前に終わった行を消す (保持の時間を過ぎたもの)。消した数を返す。
    pub async fn purge_commands_ended_before(&self, cutoff: DateTime<Utc>) -> Result<u64> {
        if let Some(pool) = self.pool.postgres() {
            return Ok(sqlx::query(
                "DELETE FROM kotoyose.background_commands WHERE ended_at IS NOT NULL AND ended_at < $1",
            )
            .bind(cutoff)
            .execute(pool)
            .await?
            .rows_affected());
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let before = memory.commands.len();
        memory
            .commands
            .retain(|_, row| row.ended_at.is_none_or(|end| end >= cutoff));
        Ok((before - memory.commands.len()) as u64)
    }
}
