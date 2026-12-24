#[path = "delegation_records.rs"]
mod delegation_records;
pub use delegation_records::{HOST_RESTART_CAUSE, auto_resume, meta};
mod events;
mod export;
mod imports;
mod side;
pub use export::InteractionExportPage;
pub use imports::SessionImport;
mod stats;
pub use stats::{HourlyBucket, StatsSummary};
mod handoff;
use crate::nul::{
    reject_nul, scrub_nul, scrub_nul_json, scrub_nul_json_mut, scrub_nul_opt, scrub_nul_string,
};
use crate::{
    StoragePool,
    error::{Result, StorageError},
};
use chrono::{DateTime, Utc};
pub use handoff::{ForkKind, ForkMode, HandoffRecord, KeptTurn};
use kotoyose_domain::{turn_metrics::TurnMetrics, turn_summary::TurnSummary};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::{Arc, Mutex},
};
#[path = "session_completion.rs"]
mod session_completion;
pub use session_completion::{CANCELLED_REASON, RESTART_REASON, RuntimeCompletion};
#[path = "session_groups.rs"]
mod session_groups;
#[path = "session_list.rs"]
mod session_list;
pub use session_list::{
    FacetCount, HistoryKind, HistorySource, SessionFacets, SessionListFilter, SessionListQuery,
    SessionPage,
};
#[path = "session_backfill.rs"]
mod session_backfill;
#[path = "session_metrics.rs"]
mod session_metrics;
pub use session_backfill::counts_in_totals;
#[path = "session_summary.rs"]
mod session_summary;
pub use session_groups::{SessionScope, SessionSelection, SessionSubagents};
pub use session_summary::{DetailPage, DetailPageRequest, SessionDetailPage};
#[path = "resume_key.rs"]
mod resume_key;
pub use resume_key::ResumeKey;
#[path = "session_auto_titles.rs"]
mod session_auto_titles;
pub use session_auto_titles::{AutoTitle, AutoTitleStatus};
#[path = "background_commands.rs"]
mod background_commands;
pub use background_commands::{BackgroundCommand, TAIL_STORED_MAX_BYTES};
#[path = "approval_decisions.rs"]
mod approval_decisions;
pub use approval_decisions::{
    ApprovalDecision, DECISION_LIST_MAX, DECISION_MAX_ROWS, DECISION_RETENTION_DAYS,
    DECISION_TEXT_MAX_CHARS, DecisionFilter,
};
#[path = "files.rs"]
mod files;
pub use files::{DeleteFile, FileRecord, FileState, HOST_MACHINE};
#[path = "session_delete.rs"]
mod session_delete;
pub use session_delete::DeletedSession;
#[path = "session_memo.rs"]
mod session_memo;
#[path = "session_queue.rs"]
mod session_queue;
pub use session_memo::{
    MEMO_CHANGES_MAX, MEMO_DONE_MAX, MEMO_OPEN_MAX, MEMO_TEXT_MAX_CHARS, MemoAdd, MemoAuthor,
    MemoChange, MemoItem, MemoKind, MemoOutcome, MemoRejection, MemoStatus, MemoUpdate, MemoWriter,
};
#[path = "session_reads.rs"]
mod session_reads;
pub use session_queue::{
    EnqueueOutcome, QueueHold, QueueLimits, QueueSnapshot, QueuedMessage, TakeOutcome,
    UpdateOutcome,
};
pub use session_reads::{UNREAD_RECENT_TURNS, UnreadConversation};
#[path = "session_settings.rs"]
mod session_settings;
pub use session_settings::{RecentFolder, SessionSettings, SessionSettingsPatch};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
/// v1 の interactions 列に対応するレコード。既存の NULL と追加メタデータを保持する。
pub struct InteractionRecord {
    pub id: i64,
    pub request_id: String,
    pub conversation_key: Option<String>,
    pub claude_session_id: Option<String>,
    pub runtime_session_id: Option<String>,
    /// CLI が返したターン位置。過去の行やステートレスな接続では None。
    #[serde(default)]
    pub runtime_turn_ref: Option<String>,
    pub provider: Option<String>,
    pub model: String,
    pub source: Option<String>,
    pub api_key_name: Option<String>,
    pub received_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub deleted_at: Option<DateTime<Utc>>,
    pub duration_ms: Option<i32>,
    pub metrics: Option<TurnMetrics>,
    /// 終了時に 1 回だけ計算した要約。未計算の行 (古い行・計算に失敗した行) は None で、読み出し時に埋め戻す。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_summary: Option<TurnSummary>,
    pub prompt: String,
    pub response: Option<String>,
    pub prompt_chars: i32,
    pub response_chars: Option<i32>,
    pub tokens_in: Option<i32>,
    pub tokens_out: Option<i32>,
    pub tokens_source: Option<String>,
    pub streamed: bool,
    pub session_event: Option<String>,
    pub status: String,
    pub error_message: Option<String>,
    #[serde(serialize_with = "serialize_metadata")]
    pub metadata: Value,
}

/// 行の直列化 (管理画面・API の応答) では、内部用の `ran_on_policy` を出さない。
fn serialize_metadata<S: serde::Serializer>(
    metadata: &Value,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    match metadata.as_object() {
        Some(fields) if fields.contains_key(meta::RAN_ON_POLICY) => serializer.collect_map(
            fields
                .iter()
                .filter(|(key, _)| key.as_str() != meta::RAN_ON_POLICY),
        ),
        _ => metadata.serialize(serializer),
    }
}
impl Default for InteractionRecord {
    fn default() -> Self {
        Self {
            id: 0,
            request_id: uuid::Uuid::new_v4().to_string(),
            conversation_key: None,
            claude_session_id: None,
            runtime_session_id: None,
            runtime_turn_ref: None,
            provider: Some("claude".into()),
            model: String::new(),
            source: None,
            api_key_name: None,
            received_at: Utc::now(),
            completed_at: None,
            deleted_at: None,
            duration_ms: None,
            metrics: None,
            turn_summary: None,
            prompt: String::new(),
            response: None,
            prompt_chars: 0,
            response_chars: None,
            tokens_in: None,
            tokens_out: None,
            tokens_source: None,
            streamed: false,
            session_event: None,
            status: "in_progress".into(),
            error_message: None,
            metadata: json!({}),
        }
    }
}
impl InteractionRecord {
    /// 書く前に NUL を始末する (PostgreSQL は NUL を持てない)。
    /// 識別子 (`request_id`・`conversation_key`・`api_key_name`) は拒否し、そのほかは置き換える。
    pub(crate) fn scrub_nul(&mut self) -> Result<()> {
        use crate::nul::{
            reject_nul, reject_nul_opt, scrub_nul_json_mut, scrub_nul_opt, scrub_nul_string,
        };
        reject_nul(&self.request_id)?;
        reject_nul_opt(self.conversation_key.as_deref())?;
        reject_nul_opt(self.api_key_name.as_deref())?;
        scrub_nul_opt(&mut self.claude_session_id);
        scrub_nul_opt(&mut self.runtime_session_id);
        scrub_nul_opt(&mut self.runtime_turn_ref);
        scrub_nul_opt(&mut self.provider);
        scrub_nul_string(&mut self.model);
        scrub_nul_opt(&mut self.source);
        scrub_nul_string(&mut self.prompt);
        scrub_nul_opt(&mut self.response);
        scrub_nul_opt(&mut self.tokens_source);
        scrub_nul_opt(&mut self.session_event);
        scrub_nul_opt(&mut self.error_message);
        scrub_nul_json_mut(&mut self.metadata);
        Ok(())
    }

    pub fn runtime(&self) -> Option<&str> {
        self.runtime_session_id
            .as_deref()
            .or(self.claude_session_id.as_deref())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionDelegation {
    pub parent_conversation_key: Option<String>,
    pub parent_turn_id: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionSummary {
    pub conversation_key: String,
    pub runtime_session_id: Option<String>,
    pub provider: Option<String>,
    pub model: String,
    pub title: Option<String>,
    pub custom_title: Option<String>,
    /// 自動生成したタイトル (`state = 'done'` だけ)。`title` の優先は 手動 > 自動 > ネイティブ > 先頭の文。
    /// client の JSON を変えないため出力しない。admin は自前のフィールドで明示的に出す。
    #[serde(default, skip_serializing)]
    pub auto_title: Option<String>,
    pub turn_count: usize,
    pub first_seen_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    pub total_tokens_in: i64,
    pub total_tokens_out: i64,
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation: Option<SessionDelegation>,
    /// 管理用一覧だけに出す。会話を始めた 1 件から owner と source を組で取る。
    #[serde(default, skip_serializing)]
    pub origin_owner: Option<String>,
    #[serde(default, skip_serializing)]
    pub origin_source: Option<String>,
    /// 取り込みで、ツールが始めたと分類された会話か。取り込み行以外・分類前は None。
    #[serde(default, skip_serializing)]
    pub origin_by_tool: Option<bool>,
    /// 会話に関わった api_key_name の重複なし・昇順の一覧。None は含めない。
    #[serde(default, skip_serializing)]
    pub owners: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionDetail {
    pub summary: SessionSummary,
    pub interactions: Vec<InteractionRecord>,
}
#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct InteractionEventRow {
    pub id: i64,
    pub interaction_id: i64,
    pub seq: i32,
    pub ts: DateTime<Utc>,
    pub kind: String,
    pub tool_name: Option<String>,
    pub summary: Option<String>,
    pub payload: Option<Value>,
}
#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct SessionRecord {
    pub conversation_key: String,
    pub claude_session_id: String,
    pub runtime_session_id: Option<String>,
    pub provider: String,
    pub model: String,
    pub metadata: Value,
}
#[derive(Default)]
struct Memory {
    handoffs: BTreeMap<(String, String), HandoffRecord>,
    settings: BTreeMap<String, SessionSettings>,
    /// 会話ごとの cwd が最後に変わった時刻 (メモリ版の recent_folders 用)。PostgreSQL の cwd_used_at に相当し、設定行と同時に削除する。
    cwd_changed_at: BTreeMap<String, DateTime<Utc>>,
    interactions: Vec<InteractionRecord>,
    request_ids: HashSet<String>,
    /// 取り込みの比較対象は匿名行だけ。本文は索引に複製せず、候補行で照合する。
    anonymous_by_time: BTreeSet<(DateTime<Utc>, i64)>,
    titles: BTreeMap<String, String>,
    auto_titles: BTreeMap<String, AutoTitle>,
    /// 会話ごとの追加メッセージのキューと保留 (PostgreSQL の `session_queued_messages` / `session_queue_state`)。
    queue: BTreeMap<String, session_queue::MemoryQueue>,
    next_queue_id: i64,
    /// 会話ごとのやることメモ (PostgreSQL の `session_memo_items`)。作成順。
    memo: BTreeMap<String, Vec<MemoItem>>,
    /// バックグラウンドのコマンド (PostgreSQL の `background_commands`)。
    commands: BTreeMap<String, BackgroundCommand>,
    /// 委譲の子の承認の判断の記録 (PostgreSQL の `approval_decisions`)。id の昇順 = 古い順。
    decisions: BTreeMap<i64, ApprovalDecision>,
    next_decision_id: i64,
    /// 会話ごとの既読の位置 `(持ち主, 会話キー)` (PostgreSQL の `session_reads`)。
    reads: BTreeMap<(String, String), i64>,
    /// 持ち主ごとの未読の基準 (PostgreSQL の `session_read_baselines`)。
    read_baselines: BTreeMap<String, i64>,
    /// 添付ファイルと会話との結び付き (PostgreSQL の `files` / `file_links`)。
    files: files::MemoryFiles,
    sessions: BTreeMap<String, SessionRecord>,
    events: BTreeMap<(i64, i32), InteractionEventRow>,
    next_id: i64,
    next_event: i64,
}

impl Memory {
    fn insert_interaction(&mut self, mut record: InteractionRecord) -> Result<i64> {
        if !self.request_ids.insert(record.request_id.clone()) {
            return Err(StorageError::Invalid("duplicate request"));
        }
        self.next_id += 1;
        record.id = self.next_id;
        if record.api_key_name.is_none() {
            self.anonymous_by_time
                .insert((record.received_at, record.id));
        }
        self.interactions.push(record);
        Ok(self.next_id)
    }

    /// 行、索引、付随イベントを同じロックの中で取り除く。
    fn delete_interactions(&mut self, matches: impl Fn(&InteractionRecord) -> bool) -> u64 {
        let mut deleted = HashSet::new();
        self.interactions.retain(|row| {
            if !matches(row) {
                return true;
            }
            self.request_ids.remove(&row.request_id);
            self.anonymous_by_time.remove(&(row.received_at, row.id));
            deleted.insert(row.id);
            false
        });
        if !deleted.is_empty() {
            self.events.retain(|(id, _), _| !deleted.contains(id));
        }
        deleted.len() as u64
    }

    // insert_interaction は採番順に末尾へ追加し、物理削除は retain で順序を保つ。
    fn interaction_index(&self, id: i64) -> Option<usize> {
        self.interactions
            .binary_search_by_key(&id, |row| row.id)
            .ok()
    }

    fn interaction(&self, id: i64) -> Option<&InteractionRecord> {
        self.interaction_index(id)
            .map(|index| &self.interactions[index])
    }

    fn interaction_mut(&mut self, id: i64) -> Option<&mut InteractionRecord> {
        let index = self.interaction_index(id)?;
        Some(&mut self.interactions[index])
    }
}

/// 管理用一覧の絞り込み。owners は参照可能な API キー名で、匿名行も含む。
#[derive(Default)]
pub struct InteractionListFilter {
    pub owners: Vec<String>,
    pub model: Option<String>,
    pub source: Option<String>,
    pub status: Option<String>,
    pub conversation_key: Option<String>,
    pub include_subagents: bool,
}

#[derive(Clone, Default)]
/// clone 間でメモリ状態を共有する。Postgres のエラー時にメモリへ暗黙退避しない。
pub struct SessionRepository {
    pool: StoragePool,
    memory: Arc<Mutex<Memory>>,
    /// 要約の埋め戻しを会話ごとに 1 本へまとめる。clone 間で共有する。
    backfill_gates: session_backfill::Gates,
}
impl SessionRepository {
    pub fn new(pool: impl Into<StoragePool>) -> Self {
        Self {
            pool: pool.into(),
            ..Self::default()
        }
    }
    /// 同じ接続先を共有する他のリポジトリ (projects・tags) が使う。
    pub(crate) fn storage(&self) -> &StoragePool {
        &self.pool
    }
    /// 削除されていない interaction を ID で取得する。未存在・削除済みなら None。
    pub async fn find_by_id(&self, id: i64) -> Result<Option<InteractionRecord>> {
        if let Some(pool) = self.pool.postgres() {
            Ok(sqlx::query_as(
                "SELECT i.* FROM kotoyose.interactions i WHERE id=$1 AND deleted_at IS NULL",
            )
            .bind(id)
            .fetch_optional(pool)
            .await?)
        } else {
            Ok(self
                .memory
                .lock()
                .map_err(|_| StorageError::Lock)?
                .interaction(id)
                .filter(|r| r.deleted_at.is_none())
                .cloned())
        }
    }
    /// 削除されていない完了行を受信日時の降順でページ取得し、絞り込み後の総件数も返す。
    /// limit は最大 500 行。進行中の行は含めない。
    pub async fn list_paginated(
        &self,
        filter: &InteractionListFilter,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<InteractionRecord>, usize)> {
        let limit = limit.min(500);
        if let Some(pool) = self.pool.postgres() {
            const CONDITION: &str = " FROM kotoyose.interactions i WHERE deleted_at IS NULL AND completed_at IS NOT NULL AND (api_key_name IS NULL OR api_key_name=ANY($1)) AND ($2::text IS NULL OR model=$2) AND ($3::text IS NULL OR source=$3) AND ($4::text IS NULL OR status=$4) AND ($5::text IS NULL OR conversation_key=$5) AND ($6 OR (COALESCE(metadata->>'is_subagent','false')!='true' AND COALESCE(metadata->>'agent_origin','')!='subagent'))";
            let count_sql = format!("SELECT COUNT(*){CONDITION}");
            let total: i64 = sqlx::query_scalar(&count_sql)
                .bind(&filter.owners)
                .bind(&filter.model)
                .bind(&filter.source)
                .bind(&filter.status)
                .bind(&filter.conversation_key)
                .bind(filter.include_subagents)
                .fetch_one(pool)
                .await?;
            let sql = format!(
                "SELECT i.*{CONDITION} ORDER BY received_at DESC,id DESC LIMIT $7 OFFSET $8"
            );
            let rows = sqlx::query_as(&sql)
                .bind(&filter.owners)
                .bind(&filter.model)
                .bind(&filter.source)
                .bind(&filter.status)
                .bind(&filter.conversation_key)
                .bind(filter.include_subagents)
                .bind(limit as i64)
                .bind(i64::try_from(offset).unwrap_or(i64::MAX))
                .fetch_all(pool)
                .await?;
            return Ok((rows, total as usize));
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let mut rows: Vec<_> = memory
            .interactions
            .iter()
            .filter(|r| {
                r.deleted_at.is_none()
                    && r.completed_at.is_some()
                    && r.api_key_name
                        .as_ref()
                        .is_none_or(|name| filter.owners.contains(name))
                    && filter.model.as_ref().is_none_or(|v| &r.model == v)
                    && filter
                        .source
                        .as_deref()
                        .is_none_or(|v| r.source.as_deref() == Some(v))
                    && filter.status.as_ref().is_none_or(|v| &r.status == v)
                    && filter
                        .conversation_key
                        .as_deref()
                        .is_none_or(|v| r.conversation_key.as_deref() == Some(v))
                    && (filter.include_subagents
                        || (r.metadata["is_subagent"] != true
                            && r.metadata["agent_origin"] != "subagent"))
            })
            .collect();
        rows.sort_by_key(|r| std::cmp::Reverse((r.received_at, r.id)));
        let total = rows.len();
        Ok((
            rows.into_iter().skip(offset).take(limit).cloned().collect(),
            total,
        ))
    }
    /// 新規リクエストを in_progress として記録する。request_id の重複はエラー。
    pub async fn record_received(&self, mut record: InteractionRecord) -> Result<i64> {
        record.status = "in_progress".into();
        record.scrub_nul()?;
        record.prompt_chars = record
            .prompt
            .chars()
            .count()
            .try_into()
            .map_err(|_| StorageError::Invalid("prompt too long"))?;
        // 添付を記録した turn は「実際に送った」印を付ける。
        let sent: Vec<String> = record.metadata[crate::meta::ATTACHED_FILES]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|file| file["id"].as_str().map(str::to_owned))
            .collect();
        let conversation = record.conversation_key.clone().filter(|_| !sent.is_empty());
        let id: i64 = if let Some(pool) = self.pool.postgres() {
            sqlx::query_scalar("INSERT INTO kotoyose.interactions(request_id,conversation_key,claude_session_id,runtime_session_id,provider,model,source,api_key_name,received_at,prompt,prompt_chars,streamed,status,metadata,runtime_turn_ref) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,'in_progress',$13,$14) RETURNING id")
            .bind(&record.request_id).bind(&record.conversation_key).bind(&record.claude_session_id).bind(&record.runtime_session_id).bind(&record.provider).bind(&record.model).bind(&record.source).bind(&record.api_key_name).bind(record.received_at).bind(&record.prompt).bind(record.prompt_chars).bind(record.streamed).bind(&record.metadata).bind(&record.runtime_turn_ref).fetch_one(pool).await?
        } else {
            self.memory
                .lock()
                .map_err(|_| StorageError::Lock)?
                .insert_interaction(record)?
        };
        // 印を付けられなくても turn は進める。後の turn にそのファイルが見えないだけで、広がる側には倒れない。
        if let Some(conversation) = conversation
            && let Err(error) = self.mark_files_sent(&conversation, &sent).await
        {
            tracing::warn!(interaction_id = id, %error, "could not mark attached files as sent");
        }
        Ok(id)
    }
    /// 実行候補が確定した時点で interaction の経路を更新し、変更した場合だけ true を返す。
    pub async fn record_route(&self, id: i64, provider: &str, model: &str) -> Result<bool> {
        self.record_route_with_target(id, provider, model, None)
            .await
    }

    /// 実行経路と、そのターンで解決した CLI と作業ディレクトリを保存する。
    pub async fn record_route_with_target(
        &self,
        id: i64,
        provider: &str,
        model: &str,
        target: Option<&Value>,
    ) -> Result<bool> {
        let provider = &*scrub_nul(provider);
        let model = &*scrub_nul(model);
        let target = target.map(scrub_nul_json);
        let target = target.as_deref();
        if let Some(pool) = self.pool.postgres() {
            Ok(sqlx::query("UPDATE kotoyose.interactions SET provider=$2,model=$3,metadata=CASE WHEN $4::jsonb IS NULL THEN metadata ELSE jsonb_set(COALESCE(metadata,'{}'::jsonb),'{rewind_target}',$4) END WHERE id=$1 AND ((provider, model) IS DISTINCT FROM ($2, $3) OR ($4::jsonb IS NOT NULL AND metadata->'rewind_target' IS DISTINCT FROM $4))")
                .bind(id)
                .bind(provider)
                .bind(model)
                .bind(target)
                .execute(pool)
                .await?.rows_affected() > 0)
        } else {
            let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
            let Some(record) = memory.interaction_mut(id) else {
                return Ok(false);
            };
            if record.provider.as_deref() == Some(provider)
                && record.model == model
                && target.is_none_or(|target| record.metadata.get("rewind_target") == Some(target))
            {
                return Ok(false);
            }
            record.provider = Some(provider.into());
            record.model = model.into();
            if let Some(target) = target {
                record.metadata["rewind_target"] = target.clone();
            }
            Ok(true)
        }
    }

    pub async fn set_session_title(
        &self,
        key: &str,
        title: Option<&str>,
    ) -> Result<Option<String>> {
        reject_nul(key)?;
        let title = title
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .map(|s| scrub_nul(&s).into_owned())
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(160).collect::<String>());
        if let Some(pool) = self.pool.postgres() {
            if let Some(t) = &title {
                sqlx::query("INSERT INTO kotoyose.session_titles(conversation_key,title) VALUES($1,$2) ON CONFLICT(conversation_key) DO UPDATE SET title=EXCLUDED.title,updated_at=now()").bind(key).bind(t).execute(pool).await?;
            } else {
                sqlx::query("DELETE FROM kotoyose.session_titles WHERE conversation_key=$1")
                    .bind(key)
                    .execute(pool)
                    .await?;
            }
        } else {
            let mut m = self.memory.lock().map_err(|_| StorageError::Lock)?;
            if let Some(t) = &title {
                m.titles.insert(key.into(), t.clone());
            } else {
                m.titles.remove(key);
            }
        }
        Ok(title)
    }
    pub async fn get_session_title(&self, key: &str) -> Result<Option<String>> {
        if let Some(pool) = self.pool.postgres() {
            Ok(sqlx::query_scalar(
                "SELECT title FROM kotoyose.session_titles WHERE conversation_key=$1",
            )
            .bind(key)
            .fetch_optional(pool)
            .await?)
        } else {
            Ok(self
                .memory
                .lock()
                .map_err(|_| StorageError::Lock)?
                .titles
                .get(key)
                .cloned())
        }
    }
    async fn summarize(&self, rows: &[InteractionRecord]) -> Result<SessionSummary> {
        let key = rows[0].conversation_key.as_deref().unwrap_or_default();
        let (custom, auto, project) = if let Some(pool) = self.pool.postgres() {
            sqlx::query_as(
                "SELECT
                (SELECT title FROM kotoyose.session_titles WHERE conversation_key=$1),
                (SELECT title FROM kotoyose.session_auto_titles
                 WHERE conversation_key=$1 AND state='done'),
                (SELECT project FROM kotoyose.session_settings WHERE conversation_key=$1)",
            )
            .bind(key)
            .fetch_one(pool)
            .await?
        } else {
            let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
            (
                memory.titles.get(key).cloned(),
                memory.done_auto_title(key),
                memory.settings.get(key).and_then(|s| s.project.clone()),
            )
        };
        Ok(session_list::summarize_rows(
            &rows.iter().collect::<Vec<_>>(),
            custom,
            auto,
            project,
        ))
    }
    /// 既定の絞り込みで会話を新しい順に返す。None は管理用の全件一覧。
    pub async fn list_sessions(
        &self,
        limit: usize,
        offset: usize,
        q: Option<&str>,
        include_subagents: bool,
        api_key_name: Option<&str>,
    ) -> Result<Vec<SessionSummary>> {
        let q = q.map(str::trim).filter(|q| !q.is_empty());
        Ok(self
            .list_session_page(&SessionListQuery {
                limit,
                offset,
                q,
                include_subagents,
                owner: api_key_name,
                filter: SessionListFilter::default(),
            })
            .await?
            .items)
    }
    /// scope=None は匿名キーの行だけを返す。タイトルは custom > auto > native > 最初の prompt (120 文字)。
    pub async fn get_session_detail(
        &self,
        key: &str,
        runtime: Option<&str>,
        provider: Option<&str>,
        scope: Option<&str>,
    ) -> Result<Option<SessionDetail>> {
        self.session_detail(
            key,
            SessionSelection {
                runtime,
                provider,
                scope: SessionScope::Owner(scope),
                subagents: SessionSubagents::Include,
            },
        )
        .await
    }
    pub async fn upsert_session(&self, mut session: SessionRecord) -> Result<()> {
        reject_nul(&session.conversation_key)?;
        scrub_nul_string(&mut session.claude_session_id);
        scrub_nul_opt(&mut session.runtime_session_id);
        scrub_nul_string(&mut session.provider);
        scrub_nul_string(&mut session.model);
        scrub_nul_json_mut(&mut session.metadata);
        if let Some(pool) = self.pool.postgres() {
            sqlx::query("INSERT INTO kotoyose.sessions(conversation_key,claude_session_id,runtime_session_id,provider,model,metadata) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(conversation_key) DO UPDATE SET claude_session_id=EXCLUDED.claude_session_id,runtime_session_id=EXCLUDED.runtime_session_id,provider=EXCLUDED.provider,model=EXCLUDED.model,metadata=COALESCE(kotoyose.sessions.metadata,'{}'::jsonb)||EXCLUDED.metadata,last_used_at=now()").bind(&session.conversation_key).bind(&session.claude_session_id).bind(&session.runtime_session_id).bind(&session.provider).bind(&session.model).bind(&session.metadata).execute(pool).await?;
        } else {
            let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
            let mut session = session;
            if let Some(previous) = memory.sessions.get(&session.conversation_key) {
                let mut metadata = previous.metadata.clone();
                if let (Some(old), Some(new)) =
                    (metadata.as_object_mut(), session.metadata.as_object())
                {
                    old.extend(new.clone());
                    session.metadata = metadata;
                }
            }
            memory
                .sessions
                .insert(session.conversation_key.clone(), session);
        }
        Ok(())
    }
    pub async fn lookup_session(
        &self,
        key: &str,
        provider: Option<&str>,
        model: Option<&str>,
        identity: Option<&str>,
    ) -> Result<Option<String>> {
        if let Some(pool) = self.pool.postgres() {
            Ok(sqlx::query_scalar("UPDATE kotoyose.sessions SET last_used_at=now() WHERE conversation_key=$1 AND ($2::text IS NULL OR provider=$2) AND ($3::text IS NULL OR model=$3) AND ($4::text IS NULL OR metadata->>'session_identity'=$4) RETURNING COALESCE(runtime_session_id,claude_session_id)").bind(key).bind(provider).bind(model).bind(identity).fetch_optional(pool).await?)
        } else {
            Ok(self
                .memory
                .lock()
                .map_err(|_| StorageError::Lock)?
                .sessions
                .get(key)
                .filter(|s| {
                    provider.is_none_or(|p| s.provider == p)
                        && model.is_none_or(|m| s.model == m)
                        && identity.is_none_or(|i| s.metadata["session_identity"] == i)
                })
                .map(|s| {
                    s.runtime_session_id
                        .clone()
                        .unwrap_or_else(|| s.claude_session_id.clone())
                }))
        }
    }
    /// scope=None は匿名行だけを削除する。別キーの行には影響しない。
    pub async fn soft_delete_session(
        &self,
        key: &str,
        runtime: Option<&str>,
        provider: Option<&str>,
        scope: Option<&str>,
    ) -> Result<u64> {
        self.delete_session_selection(
            key,
            SessionSelection {
                runtime,
                provider,
                scope: SessionScope::Owner(scope),
                subagents: SessionSubagents::Include,
            },
        )
        .await
    }
}

#[cfg(test)]
mod route_tests {
    use super::*;

    #[tokio::test]
    async fn record_route_updates_unresolved_interaction_once() {
        let repo = SessionRepository::new(StoragePool::memory());
        let id = repo
            .record_received(InteractionRecord {
                conversation_key: Some("pool-turn".into()),
                model: "pool".into(),
                provider: None,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(repo.record_route(id, "codex", "member").await.unwrap());
        assert!(!repo.record_route(id, "codex", "member").await.unwrap());
        let detail = repo
            .get_session_detail("pool-turn", None, None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(detail.interactions[0].provider.as_deref(), Some("codex"));
        assert_eq!(detail.interactions[0].model, "member");
    }
}
