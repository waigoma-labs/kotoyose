use super::session_metrics::{LIGHT_COLUMNS, light_from_row};
use super::{HandoffRecord, InteractionRecord, SessionDetail, SessionRepository, SessionSummary};
use crate::error::{Result, StorageError};
use chrono::Utc;
use sqlx::types::Json;
use std::collections::{BTreeMap, BTreeSet};

/// 一覧と同じデータ可視性で会話を絞り込む。
#[derive(Clone, Copy)]
pub enum SessionScope<'a> {
    All,
    Owner(Option<&'a str>),
}

/// サブエージェントの行を会話の選択に含めるかを指定する。
#[derive(Clone, Copy)]
pub enum SessionSubagents {
    Include,
    Exclude,
}

impl SessionSubagents {
    pub(super) fn includes(self, row: &InteractionRecord) -> bool {
        match self {
            Self::Include => true,
            Self::Exclude => {
                row.metadata["is_subagent"] != true && row.metadata["agent_origin"] != "subagent"
            }
        }
    }
}

/// runtime と provider が未指定の場合、その条件で絞り込まない。
pub struct SessionSelection<'a> {
    pub runtime: Option<&'a str>,
    pub provider: Option<&'a str>,
    pub scope: SessionScope<'a>,
    pub subagents: SessionSubagents,
}

type RouteKey<'a> = (&'a str, Option<&'a str>, Option<&'a str>);
pub(super) type RouteGroups<'a> = BTreeMap<RouteKey<'a>, Vec<&'a InteractionRecord>>;

/// 本文は借用したまま、会話内の最後の provider・その provider の最後の runtime で欠損を補う。
pub(super) fn group_sessions<'a>(
    rows: impl IntoIterator<Item = &'a InteractionRecord>,
) -> RouteGroups<'a> {
    let mut conversations: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for row in rows {
        if let Some(key) = row.conversation_key.as_deref() {
            conversations.entry(key).or_default().push(row);
        }
    }
    let mut groups = RouteGroups::new();
    for (key, mut rows) in conversations {
        rows.sort_unstable_by_key(|row| (row.received_at, row.id));
        let latest_provider = rows.iter().rev().find_map(|row| row.provider.as_deref());
        let mut latest_runtime = BTreeMap::new();
        for row in &rows {
            if let Some(runtime) = row.runtime() {
                latest_runtime.insert(row.provider.as_deref().or(latest_provider), runtime);
            }
        }
        for row in rows {
            let provider = row.provider.as_deref().or(latest_provider);
            let runtime = row
                .runtime()
                .or_else(|| latest_runtime.get(&provider).copied());
            groups
                .entry((key, provider, runtime))
                .or_default()
                .push(row);
        }
    }
    groups
}

pub(super) fn select_rows<T: std::borrow::Borrow<InteractionRecord>>(
    rows: impl IntoIterator<Item = T>,
    key: &str,
    selection: &SessionSelection<'_>,
) -> Vec<T> {
    let mut rows: Vec<_> = rows
        .into_iter()
        .filter(|item| {
            let row = item.borrow();
            row.conversation_key.as_deref() == Some(key)
                && row.deleted_at.is_none()
                && selection.subagents.includes(row)
                && match selection.scope {
                    SessionScope::All => true,
                    SessionScope::Owner(owner) => row.api_key_name.as_deref() == owner,
                }
        })
        .collect();
    if selection.provider.is_some() || selection.runtime.is_some() {
        let ids: BTreeSet<_> = group_sessions(rows.iter().map(|row| row.borrow()))
            .into_iter()
            .filter(|((_, provider, runtime), _)| {
                selection.provider.is_none_or(|id| *provider == Some(id))
                    && selection.runtime.is_none_or(|id| *runtime == Some(id))
            })
            .flat_map(|(_, rows)| rows.into_iter().map(|row| row.id))
            .collect();
        rows.retain(|row| ids.contains(&row.borrow().id));
    }
    rows.sort_unstable_by_key(|item| {
        let row = item.borrow();
        (row.received_at, row.id)
    });
    rows
}

pub(super) const READ_ROWS: &str =
    "SELECT i.* FROM kotoyose.interactions i WHERE conversation_key=$1 AND deleted_at IS NULL";
const LOCK_ROWS: &str = "SELECT i.* FROM kotoyose.interactions i WHERE conversation_key=$1 AND deleted_at IS NULL ORDER BY id FOR UPDATE";

/// 会話詳細の選択と合計に要る列だけを読む。選択 (`select_rows`) は全列の行と同じ関数を通す。
pub(super) async fn read_light_rows(
    executor: impl sqlx::PgExecutor<'_>,
    key: &str,
) -> Result<Vec<InteractionRecord>> {
    let query = format!(
        "SELECT {LIGHT_COLUMNS} FROM kotoyose.interactions WHERE conversation_key=$1 AND deleted_at IS NULL"
    );
    sqlx::query(&query)
        .bind(key)
        .fetch_all(executor)
        .await?
        .iter()
        .map(|row| light_from_row(row).map_err(Into::into))
        .collect()
}

pub(super) async fn read_rows(
    executor: impl sqlx::PgExecutor<'_>,
    query: &str,
    key: &str,
) -> Result<Vec<InteractionRecord>> {
    Ok(sqlx::query_as(query).bind(key).fetch_all(executor).await?)
}

impl SessionRepository {
    /// 引き継ぎや再開に使う履歴。許可された owner の行だけをまとめて読み、
    /// provider と runtime の補完は owner ごとに行う。None は匿名行だけを指す。
    pub async fn session_history(
        &self,
        key: &str,
        runtime: Option<&str>,
        provider: Option<&str>,
        owners: &[Option<&str>],
    ) -> Result<Vec<InteractionRecord>> {
        if owners.is_empty() {
            return Ok(Vec::new());
        }
        let mut rows: Vec<InteractionRecord> = if let Some(pool) = self.pool.postgres() {
            let names: Vec<_> = owners.iter().flatten().copied().collect();
            sqlx::query_as(
                "SELECT i.* FROM kotoyose.interactions i
                 WHERE conversation_key=$1 AND deleted_at IS NULL
                   AND (api_key_name=ANY($2) OR ($3 AND api_key_name IS NULL))",
            )
            .bind(key)
            .bind(names)
            .bind(owners.contains(&None))
            .fetch_all(pool)
            .await?
        } else {
            let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
            memory
                .interactions
                .iter()
                .filter(|row| {
                    row.conversation_key.as_deref() == Some(key)
                        && row.deleted_at.is_none()
                        && owners.contains(&row.api_key_name.as_deref())
                })
                .cloned()
                .collect()
        };
        if runtime.is_some() || provider.is_some() {
            let mut by_owner: BTreeMap<_, Vec<_>> = BTreeMap::new();
            for row in rows.drain(..) {
                by_owner
                    .entry(row.api_key_name.clone())
                    .or_default()
                    .push(row);
            }
            for (owner, group) in by_owner {
                rows.extend(select_rows(
                    group,
                    key,
                    &SessionSelection {
                        runtime,
                        provider,
                        scope: SessionScope::Owner(owner.as_deref()),
                        subagents: SessionSubagents::Include,
                    },
                ));
            }
        }
        rows.sort_unstable_by_key(|row| (row.received_at, row.id));
        Ok(rows)
    }

    /// 一覧と同じグループ選択で、受信時刻順に interaction を取得する。
    pub async fn session_detail(
        &self,
        key: &str,
        selection: SessionSelection<'_>,
    ) -> Result<Option<SessionDetail>> {
        let rows = self.selected_rows(key, &selection).await?;
        if rows.is_empty() {
            return Ok(None);
        }
        let summary = self.selection_summary(&rows, &selection).await?;
        Ok(Some(SessionDetail {
            summary,
            interactions: rows,
        }))
    }

    /// 選択条件に合う行を受信時刻順に読む。ページ・合計・全件取得が同じ関数を通る。
    pub(super) async fn selected_rows(
        &self,
        key: &str,
        selection: &SessionSelection<'_>,
    ) -> Result<Vec<InteractionRecord>> {
        Ok(if let Some(pool) = self.pool.postgres() {
            select_rows(read_rows(pool, READ_ROWS, key).await?, key, selection)
        } else {
            let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
            select_rows(&memory.interactions, key, selection)
                .into_iter()
                .cloned()
                .collect()
        })
    }

    /// `rows` は空でないこと。指定された provider・runtime を要約へ反映する。
    pub(super) async fn selection_summary(
        &self,
        rows: &[InteractionRecord],
        selection: &SessionSelection<'_>,
    ) -> Result<SessionSummary> {
        let mut summary = self.summarize(rows).await?;
        if let Some(provider) = selection.provider {
            summary.provider = Some(provider.into());
        }
        if let Some(runtime) = selection.runtime {
            summary.runtime_session_id = Some(runtime.into());
        }
        Ok(summary)
    }

    /// 選択グループの interaction を論理削除し、削除した行数を返す。
    pub async fn delete_session_selection(
        &self,
        key: &str,
        selection: SessionSelection<'_>,
    ) -> Result<u64> {
        Ok(self
            .delete_session_selection_with_handoffs(key, selection)
            .await?
            .0)
    }

    pub async fn delete_session_selection_with_handoffs(
        &self,
        key: &str,
        selection: SessionSelection<'_>,
    ) -> Result<(u64, Vec<HandoffRecord>)> {
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            // キューの追加・取り出しと同じ錠を取る。会話が空になる削除の後に、キューの行を残さないため。
            super::session_queue::lock_queue(&mut tx, key).await?;
            let rows = read_rows(&mut *tx, LOCK_ROWS, key).await?;
            let ids: Vec<_> = select_rows(rows, key, &selection)
                .into_iter()
                .map(|row| row.id)
                .collect();
            let deleted =
                sqlx::query("UPDATE kotoyose.interactions SET deleted_at=now() WHERE id=ANY($1)")
                    .bind(&ids)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected();
            let handoffs: Vec<Json<HandoffRecord>> = if deleted > 0 {
                sqlx::query_scalar(
                    "DELETE FROM kotoyose.handoffs h WHERE h.conversation_key=$1
                    AND NOT EXISTS (SELECT 1 FROM kotoyose.interactions i
                        WHERE i.conversation_key=h.conversation_key AND i.api_key_name=h.owner
                          AND i.deleted_at IS NULL) RETURNING h.record",
                )
                .bind(key)
                .fetch_all(&mut *tx)
                .await?
            } else {
                Vec::new()
            };
            if deleted > 0 {
                // 未削除の interaction が 1 件も無くなったら、会話は無い。積んだ分とメモも一緒に消す。
                for table in [
                    "session_queued_messages",
                    "session_queue_state",
                    "session_memo_items",
                ] {
                    sqlx::query(&format!(
                        "DELETE FROM kotoyose.{table} WHERE conversation_key=$1
                         AND NOT EXISTS (SELECT 1 FROM kotoyose.interactions
                                         WHERE conversation_key=$1 AND deleted_at IS NULL)"
                    ))
                    .bind(key)
                    .execute(&mut *tx)
                    .await?;
                }
            }
            tx.commit().await?;
            return Ok((
                deleted,
                handoffs.into_iter().map(|record| record.0).collect(),
            ));
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let ids: BTreeSet<_> = select_rows(&memory.interactions, key, &selection)
            .into_iter()
            .map(|row| row.id)
            .collect();
        let now = Utc::now();
        for row in memory
            .interactions
            .iter_mut()
            .filter(|row| ids.contains(&row.id))
        {
            row.deleted_at = Some(now);
        }
        let mut handoffs = Vec::new();
        if !ids.is_empty() {
            if !memory.has_live_interaction(key) {
                memory.queue.remove(key);
                memory.memo.remove(key);
            }
            let owners: BTreeSet<_> = memory
                .interactions
                .iter()
                .filter(|row| {
                    row.conversation_key.as_deref() == Some(key) && row.deleted_at.is_none()
                })
                .filter_map(|row| row.api_key_name.clone())
                .collect();
            memory.handoffs.retain(|(conversation, owner), record| {
                if conversation == key && !owners.contains(owner) {
                    handoffs.push(record.clone());
                    return false;
                }
                true
            });
        }
        Ok((ids.len() as u64, handoffs))
    }
}
