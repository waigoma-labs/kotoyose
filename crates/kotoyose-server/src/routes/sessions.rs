use std::{collections::HashMap, sync::Arc};

use super::turns::busy;
use crate::ADMIN_OWNER;
use crate::turns::Status;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use kotoyose_domain::turn_summary::{TotalsRow, compute_totals};
use kotoyose_storage::{
    DetailPage, DetailPageRequest, HistoryKind, HistorySource, HourlyBucket, InteractionRecord,
    SessionListFilter, SessionListQuery as StorageQuery, SessionPage, SessionScope,
    SessionSelection, SessionSubagents, counts_in_totals,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::{ApiKeyPrincipal, RequireAdmin};
use crate::error::AppError;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub(crate) struct SessionListQuery {
    limit: Option<usize>,
    offset: Option<usize>,
    q: Option<String>,
    #[serde(default)]
    include_subagents: bool,
}

/// 管理用一覧の絞り込み。auto_owners / auto_aliases はカンマ区切り。
#[derive(Debug, Deserialize)]
pub(crate) struct AdminSessionListQuery {
    limit: Option<usize>,
    offset: Option<usize>,
    q: Option<String>,
    #[serde(default)]
    include_subagents: bool,
    kind: Option<String>,
    source: Option<String>,
    child: Option<String>,
    auto_owners: Option<String>,
    auto_aliases: Option<String>,
    /// 指定すると、ページとは別に、各プロジェクトの新しい会話をこの件数まで `project_items` で返す。
    /// 新しい会話が多いときに、プロジェクトの会話がページから押し出されるため。
    per_project: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct FacetQuery {
    #[serde(default)]
    include_subagents: bool,
}

impl AdminSessionListQuery {
    fn filter(&self) -> Result<SessionListFilter, AppError> {
        let unknown = |name: &str, value: &str| {
            AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("unknown {name}: {value}"),
            )
        };
        let kind = match self.kind.as_deref().map(str::trim) {
            None | Some("" | "all") => HistoryKind::All,
            Some("mine") => HistoryKind::Mine,
            Some("auto") => HistoryKind::Auto,
            Some(other) => return Err(unknown("kind", other)),
        };
        let source = match self.source.as_deref().map(str::trim) {
            None | Some("" | "all") => HistorySource::All,
            Some("kotoyose") => HistorySource::Kotoyose,
            Some(tool @ ("claude" | "codex" | "cursor" | "grok")) => {
                HistorySource::Tool(tool.into())
            }
            Some(other) => return Err(unknown("source", other)),
        };
        Ok(SessionListFilter {
            kind,
            auto_owners: csv(self.auto_owners.as_deref()),
            auto_aliases: csv(self.auto_aliases.as_deref()),
            source,
            child: self
                .child
                .as_deref()
                .map(str::trim)
                .filter(|child| !child.is_empty())
                .map(str::to_owned),
            per_project: false,
        })
    }
}

fn csv(value: Option<&str>) -> Vec<String> {
    value
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

/// 会話詳細の選択条件。`/v1/sessions/{key}` と削除が使い、知らない値は無視する。
#[derive(Debug, Deserialize)]
pub(crate) struct DetailQuery {
    runtime_session_id: Option<String>,
    provider: Option<String>,
    claude_session_id: Option<String>,
    include_subagents: Option<bool>,
}

impl DetailQuery {
    fn selection<'a>(&'a self, scope: SessionScope<'a>) -> SessionSelection<'a> {
        selection_of(
            self.runtime_session_id.as_deref(),
            self.claude_session_id.as_deref(),
            self.provider.as_deref(),
            self.include_subagents,
            scope,
        )
    }
}

/// 管理用の詳細だけが読む。選択条件は `DetailQuery` と同じで、ページの指定が加わる。
#[derive(Debug, Deserialize)]
pub(crate) struct AdminDetailQuery {
    runtime_session_id: Option<String>,
    provider: Option<String>,
    claude_session_id: Option<String>,
    include_subagents: Option<bool>,
    /// 1〜200 で最新側のページに絞る。なしは全件。
    limit: Option<usize>,
    /// このターンより古い側のページを返す。
    before: Option<i64>,
}

impl AdminDetailQuery {
    fn selection<'a>(&'a self, scope: SessionScope<'a>) -> SessionSelection<'a> {
        selection_of(
            self.runtime_session_id.as_deref(),
            self.claude_session_id.as_deref(),
            self.provider.as_deref(),
            self.include_subagents,
            scope,
        )
    }
}

fn selection_of<'a>(
    runtime_session_id: Option<&'a str>,
    claude_session_id: Option<&'a str>,
    provider: Option<&'a str>,
    include_subagents: Option<bool>,
    scope: SessionScope<'a>,
) -> SessionSelection<'a> {
    let runtime = runtime_session_id.or(claude_session_id);
    let subagents = match include_subagents {
        Some(true) => SessionSubagents::Include,
        Some(false) => SessionSubagents::Exclude,
        None if runtime.is_none() && provider.is_none() => SessionSubagents::Include,
        None => SessionSubagents::Exclude,
    };
    SessionSelection {
        runtime,
        provider,
        scope,
        subagents,
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ExportQuery {
    #[serde(default)]
    include_subagents: bool,
    after_completed_at: Option<String>,
    #[serde(default)]
    after_id: i64,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct TitleBody {
    conversation_key: String,
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct InteractionQuery {
    limit: Option<usize>,
    offset: Option<usize>,
    model: Option<String>,
    source: Option<String>,
    status: Option<String>,
    conversation_key: Option<String>,
    #[serde(default)]
    include_subagents: bool,
}

#[derive(Debug, Deserialize)]
pub(crate) struct EventQuery {
    #[serde(default = "default_after_seq")]
    after_seq: i64,
}

fn default_after_seq() -> i64 {
    -1
}

#[derive(Debug, Deserialize)]
pub(crate) struct HoursQuery {
    hours: Option<u32>,
}

pub async fn list_client_sessions(
    principal: ApiKeyPrincipal,
    State(state): State<Arc<AppState>>,
    Query(query): Query<SessionListQuery>,
) -> Result<Json<Value>, AppError> {
    let (limit, offset) = page(query.limit, query.offset, 50, 200)?;
    let page = state
        .sessions
        .list_session_page(&StorageQuery {
            limit,
            offset,
            q: needle(query.q.as_deref()),
            include_subagents: query.include_subagents,
            owner: Some(principal.key.name.as_str()),
            filter: SessionListFilter::default(),
        })
        .await?;
    Ok(Json(page_value(page.items, page.total, limit, offset)))
}

pub async fn export_sessions(
    principal: ApiKeyPrincipal,
    State(state): State<Arc<AppState>>,
    Query(query): Query<ExportQuery>,
) -> Result<Json<Value>, AppError> {
    if !principal
        .policy
        .scopes
        .iter()
        .any(|scope| scope == "sessions:export")
    {
        return Err(AppError::new(
            StatusCode::FORBIDDEN,
            "API key lacks 'sessions:export' scope",
        ));
    }
    let limit = query.limit.unwrap_or(100);
    if limit == 0 || limit > 100 {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "limit must be between 1 and 100",
        ));
    }
    if query.after_id < 0 {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "after_id must be >= 0",
        ));
    }
    let cursor = match (&query.after_completed_at, query.after_id) {
        (None, 0) => None,
        (None, _) => {
            return Err(AppError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "after_completed_at is required when after_id is provided",
            ));
        }
        (Some(raw), id) => Some((parse_time(raw)?, id)),
    };
    let subagents = if query.include_subagents {
        SessionSubagents::Include
    } else {
        SessionSubagents::Exclude
    };
    let page = state
        .sessions
        .export_page(cursor, limit, Some(&principal.key.name), subagents)
        .await?;
    let items: Vec<Value> = page.items.iter().map(export_item).collect();
    let next_cursor = items.last().map(|item| {
        json!({
            "completed_at": item["completed_at"],
            "id": item["id"],
        })
    });
    Ok(Json(json!({
        "schema_version": "1",
        "items": items,
        "next_cursor": next_cursor,
        "has_more": page.has_more,
    })))
}

pub async fn client_session_detail(
    principal: ApiKeyPrincipal,
    State(state): State<Arc<AppState>>,
    Path(conversation_key): Path<String>,
    Query(query): Query<DetailQuery>,
) -> Result<Json<Value>, AppError> {
    let detail = state
        .sessions
        .session_detail(
            &conversation_key,
            query.selection(SessionScope::Owner(Some(principal.key.name.as_str()))),
        )
        .await?;
    // ターンが無いときはタイトルを付けない。別キーの custom title を漏らさない。
    let (title, custom_title, turns) = if let Some(detail) = detail {
        (
            detail.summary.title,
            detail.summary.custom_title,
            detail.interactions,
        )
    } else {
        (None, None, Vec::new())
    };
    Ok(Json(json!({
        "title": title,
        "custom_title": custom_title,
        "conversation_key": conversation_key,
        "runtime_session_id": query.runtime_session_id,
        "provider": query.provider,
        "claude_session_id": query.claude_session_id,
        "turns": turns.iter().map(client_session_turn).collect::<Vec<_>>(),
    })))
}

pub async fn list_admin_sessions(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Query(query): Query<AdminSessionListQuery>,
) -> Result<Json<Value>, AppError> {
    let (limit, offset) = page(query.limit, query.offset, 50, 500)?;
    let per_project = query
        .per_project
        .map(|count| page(Some(count), None, 50, 200).map(|(count, _)| count))
        .transpose()?;
    let filter = query.filter()?;
    let request = |limit, offset, filter| StorageQuery {
        limit,
        offset,
        q: needle(query.q.as_deref()),
        include_subagents: query.include_subagents,
        owner: None,
        filter,
    };
    let page_query = request(limit, offset, filter.clone());
    let project_query = request(
        per_project.unwrap_or_default(),
        0,
        SessionListFilter {
            per_project: true,
            ..filter
        },
    );
    let (listed, in_projects) =
        tokio::try_join!(state.sessions.list_session_page(&page_query), async {
            match per_project {
                Some(_) => state
                    .sessions
                    .list_session_page(&project_query)
                    .await
                    .map(Some),
                None => Ok(None),
            }
        })?;
    let live: HashMap<_, _> = state
        .turns
        .list(ADMIN_OWNER)
        .into_iter()
        .filter_map(|turn| live_status(turn.status).map(|status| (turn.conversation_key, status)))
        .collect();
    let total = listed.total;
    let mut body = page_value(admin_items(listed, live.clone()), total, limit, offset);
    if let Some(in_projects) = in_projects {
        body["project_items"] = json!(admin_items(in_projects, live));
    }
    Ok(Json(body))
}

fn admin_items(page: SessionPage, mut live: HashMap<String, Status>) -> Vec<AdminSessionItem> {
    page.items
        .into_iter()
        .map(|summary| {
            // 一覧は新しい順なので、会話の最初の行だけに実行状態を付ける。
            let live_status = live.remove(&summary.conversation_key);
            AdminSessionItem {
                auto_title: summary.auto_title.clone(),
                origin_owner: summary.origin_owner.clone(),
                origin_source: summary.origin_source.clone(),
                origin_by_tool: summary.origin_by_tool,
                owners: summary.owners.clone(),
                summary,
                is_active: live_status.is_some(),
                live_status,
            }
        })
        .collect()
}

/// 会話ごとの owner と model の件数。kind・source・検索語は見ない。
pub async fn session_facets(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Query(query): Query<FacetQuery>,
) -> Result<Json<kotoyose_storage::SessionFacets>, AppError> {
    Ok(Json(
        state
            .sessions
            .session_facets(query.include_subagents)
            .await?,
    ))
}

#[derive(Serialize)]
struct AdminSessionItem {
    origin_owner: Option<String>,
    origin_source: Option<String>,
    origin_by_tool: Option<bool>,
    owners: Vec<String>,
    #[serde(flatten)]
    summary: kotoyose_storage::SessionSummary,
    /// 自動生成したタイトル。`summary` は client の JSON と共有するので、`auto_title` を持たない形で出す
    /// (`SessionSummary.auto_title` は直列化しない)。admin にだけここで明示的に出す。
    auto_title: Option<String>,
    is_active: bool,
    live_status: Option<Status>,
}

fn live_status(status: Status) -> Option<Status> {
    match status {
        Status::Running | Status::AwaitingApproval => Some(status),
        Status::Completed | Status::Failed => None,
    }
}

fn admin_conversation_key(key: Option<Path<String>>, uri: Uri) -> String {
    // 静的ルートと同名の会話も GET / DELETE で扱う。
    key.map_or_else(
        || uri.path().rsplit('/').next().unwrap().to_owned(),
        |Path(key)| key,
    )
}

pub(crate) async fn delete_admin_session(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    key: Option<Path<String>>,
    uri: Uri,
    Query(query): Query<DetailQuery>,
) -> Result<Response, AppError> {
    let conversation_key = admin_conversation_key(key, uri);
    let Ok(lease) = state.turns.reserve(ADMIN_OWNER, &conversation_key) else {
        return Ok(busy());
    };
    state.delegation.cancel_resume(&conversation_key).await;
    // 台帳の行を消した後の後片付けは、接続が切れても最後まで行う (予約もそれまで持つ)。
    tokio::spawn(async move {
        let result = delete_reserved_session(&state, &conversation_key, &query).await;
        drop(lease);
        // 予約の保持中に終わった子の起床は見送られているので、解放後に確かめ直す。
        state
            .delegation
            .try_wake(&state, ADMIN_OWNER, &conversation_key);
        result
    })
    .await
    .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "delete task failed"))?
}

async fn delete_reserved_session(
    state: &Arc<AppState>,
    conversation_key: &str,
    query: &DetailQuery,
) -> Result<Response, AppError> {
    let selection = query.selection(SessionScope::All);
    // 消している途中に、この会話のサイドチャットを新しく作らせない。
    let _side = state.side_locks.lock(conversation_key).await;
    if selection.runtime.is_some()
        || selection.provider.is_some()
        || query.include_subagents.is_some()
    {
        let handoffs = state
            .sessions
            .delete_session_selection_with_handoffs(conversation_key, selection)
            .await?
            .1;
        for record in handoffs {
            super::handoff::remove_file(state, conversation_key, &record).await;
        }
        // 部分削除で元の会話が空になったら、サイドチャットも残さない。
        let left = state
            .sessions
            .session_history(conversation_key, None, None, &[Some(ADMIN_OWNER)])
            .await?;
        if left.is_empty() {
            super::chat_side::remove(state, conversation_key).await?;
        }
    } else {
        super::chat_side::remove(state, conversation_key).await?;
        delete_conversation(state, conversation_key).await?;
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// 会話を 1 つ丸ごと消して、付随する状態とファイルを片付ける。呼び出し側が会話を予約している。
pub(super) async fn delete_conversation(
    state: &Arc<AppState>,
    conversation_key: &str,
) -> Result<(), AppError> {
    // その会話のコマンドを止めて、出力の置き場を消す (表の行は、下の削除の中で消える)。
    state.commands.forget_conversation(conversation_key);
    state
        .delegation
        .forget_conversation(state, ADMIN_OWNER, conversation_key)
        .await?;
    let deleted = state
        .sessions
        .delete_session_with_files(conversation_key)
        .await?;
    // どの会話にも結び付かなくなった添付の実体を消す。
    state.files.remove(&state.sessions, &deleted.files).await;
    for key in deleted.keys {
        state.runtime.sessions.remove(&key);
    }
    crate::claude_sessions::forget(&state.claude_sessions_dir, conversation_key);
    // 削除した会話の保持中ターンを残すと、Console が存在しない interaction を取得しに行く。
    state.turns.forget_finished(ADMIN_OWNER, conversation_key);
    // 実行中のタイトル生成の結果が、削除した会話へ反映されないようにする。
    state.title_jobs.forget(conversation_key);
    for record in deleted.handoffs {
        super::handoff::remove_file(state, conversation_key, &record).await;
    }
    Ok(())
}

pub async fn put_session_title(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Json(body): Json<TitleBody>,
) -> Result<Json<Value>, AppError> {
    if body.conversation_key.trim().is_empty() {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "conversation_key must not be empty",
        ));
    }
    let title = state
        .sessions
        .set_session_title(&body.conversation_key, body.title.as_deref())
        .await?;
    Ok(Json(json!({
        "conversation_key": body.conversation_key,
        "title": title,
    })))
}

/// 管理用の詳細に付ける最大ページ長。
const DETAIL_PAGE_MAX: usize = 200;

pub async fn admin_session_detail(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    key: Option<Path<String>>,
    uri: Uri,
    Query(query): Query<AdminDetailQuery>,
) -> Result<Json<Value>, AppError> {
    let conversation_key = admin_conversation_key(key, uri);
    if query
        .limit
        .is_some_and(|limit| !(1..=DETAIL_PAGE_MAX).contains(&limit))
    {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("limit must be between 1 and {DETAIL_PAGE_MAX}"),
        ));
    }
    let page = state
        .sessions
        .session_detail_page(
            &conversation_key,
            query.selection(SessionScope::All),
            DetailPageRequest {
                limit: query.limit,
                before: query.before,
            },
        )
        .await?;
    // 自動タイトルは `title` の優先順位 (手動 > 自動 > …) に入る。空会話の分岐も同じ規則で出す。
    let (auto_title, auto_title_state) =
        crate::title::auto_title_view(&state, &conversation_key).await?;
    let page = match page {
        DetailPage::UnknownCursor => {
            return Err(AppError::new(
                StatusCode::BAD_REQUEST,
                "before is not a turn of this conversation",
            ));
        }
        DetailPage::Page(page) => Some(*page),
        DetailPage::Empty => None,
    };
    let turn_values = |rows: &[InteractionRecord]| -> Result<Vec<Value>, AppError> {
        rows.iter()
            .map(|row| {
                let mut value = serde_json::to_value(row).map_err(encode_error)?;
                value["in_totals"] = json!(counts_in_totals(row));
                Ok(value)
            })
            .collect()
    };
    let (title, custom_title, paging) = if let Some(page) = page {
        let paging = json!({
            "turns": turn_values(&page.turns)?,
            "has_older": page.has_older,
            "older_cursor": page.older_cursor,
            "turn_total": page.turn_total,
            "totals": page.totals,
            "first_turn": page.first_turn,
        });
        (page.summary.title, page.summary.custom_title, paging)
    } else {
        // 空の会話でも管理画面には保存済みの名前を出す。
        let custom = state.sessions.get_session_title(&conversation_key).await?;
        let paging = json!({
            "turns": [],
            "has_older": false,
            "older_cursor": null,
            "turn_total": 0,
            "totals": compute_totals(std::iter::empty::<TotalsRow>()),
            "first_turn": null,
        });
        (
            custom.clone().or_else(|| auto_title.clone()),
            custom,
            paging,
        )
    };
    let record = state
        .sessions
        .handoff(&conversation_key, ADMIN_OWNER)
        .await?;
    let rewind_context = record
        .as_ref()
        .and_then(|record| record.kept.as_deref())
        .unwrap_or_default();
    let handoff = record.as_ref().map(|record| {
            json!({"from":record.from,"to":record.to,"source_session":record.source_session,
            "turns_total":record.turns_total,"turns_included":record.turns_included,
            "file":record.file,"created_at":record.created_at,
            "kept_truncated":record.kept_truncated,"kind":record.kind,"mode":record.mode,"cut_before":record.cut_before,"cut_preview":record.cut_preview})
        });
    let settings = state
        .sessions
        .get_session_settings(&conversation_key)
        .await?;
    // ページ分けに関係なく、会話全体で判定する。
    let has_files = super::chat_files::has_files(&state, &conversation_key).await?;
    Ok(Json(json!({
        "has_files": has_files,
        "title": title,
        "custom_title": custom_title,
        "auto_title": auto_title,
        "auto_title_state": auto_title_state,
        "conversation_key": conversation_key,
        "runtime_session_id": query.runtime_session_id,
        "provider": query.provider,
        "claude_session_id": query.claude_session_id,
        "turns": paging["turns"],
        "has_older": paging["has_older"],
        "older_cursor": paging["older_cursor"],
        "turn_total": paging["turn_total"],
        "totals": paging["totals"],
        "first_turn": paging["first_turn"],
        "settings": settings,
        "handoff": handoff,
        "rewind_context": rewind_context,
    })))
}

#[derive(Deserialize)]
pub struct HandoffTailQuery {
    conversation_key: String,
}

pub async fn admin_handoff_tail(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Query(query): Query<HandoffTailQuery>,
) -> Result<Json<Value>, AppError> {
    let record = state
        .sessions
        .handoff(&query.conversation_key, ADMIN_OWNER)
        .await?
        .ok_or_else(|| AppError::new(StatusCode::NOT_FOUND, "handoff not found"))?;
    Ok(Json(json!({"tail":record.tail})))
}

pub async fn list_interactions(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Query(query): Query<InteractionQuery>,
) -> Result<Json<Value>, AppError> {
    let (limit, offset) = page(query.limit, query.offset, 50, 500)?;
    let mut owners: Vec<_> = state
        .api_keys
        .list()
        .await?
        .into_iter()
        .map(|key| key.name)
        .collect();
    if !owners.iter().any(|name| name == ADMIN_OWNER) {
        owners.push(ADMIN_OWNER.into());
    }
    let filter = kotoyose_storage::InteractionListFilter {
        owners,
        model: query.model,
        source: query.source,
        status: query.status,
        conversation_key: query.conversation_key,
        include_subagents: query.include_subagents,
    };
    let (items, total) = state
        .sessions
        .list_paginated(&filter, limit, offset)
        .await?;
    Ok(Json(
        json!({"items":items,"total":total,"limit":limit,"offset":offset}),
    ))
}

pub async fn interaction_detail(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, AppError> {
    let row = state.sessions.find_by_id(id).await?.ok_or_else(|| {
        AppError::new(StatusCode::NOT_FOUND, format!("interaction {id} not found"))
    })?;
    Ok(Json(serde_json::to_value(row).map_err(encode_error)?))
}

pub async fn interaction_events(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Query(query): Query<EventQuery>,
) -> Result<Json<Value>, AppError> {
    let items = state
        .sessions
        .visible_events_after(id, query.after_seq)
        .await?
        .ok_or_else(|| {
            AppError::new(StatusCode::NOT_FOUND, format!("interaction {id} not found"))
        })?;
    Ok(Json(json!({ "events": items, "items": items })))
}

pub async fn stats(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, AppError> {
    let week = state.sessions.compute_hourly_stats(7 * 24).await?;
    let day = &week[week.len() - 24..];
    Ok(Json(json!({
        "past_24h": stats_bucket(day),
        "past_7d": stats_bucket(&week),
    })))
}

pub async fn hourly_stats(
    _admin: RequireAdmin,
    State(state): State<Arc<AppState>>,
    Query(query): Query<HoursQuery>,
) -> Result<Json<Value>, AppError> {
    let hours = query.hours.unwrap_or(24);
    if !(1..=168).contains(&hours) {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "hours must be between 1 and 168",
        ));
    }
    let buckets = state.sessions.compute_hourly_stats(hours).await?;
    let items: Vec<Value> = buckets
        .iter()
        .map(|bucket| {
            json!({
                "hour": bucket.hour.to_rfc3339(),
                "requests": bucket.stats.interactions,
                "successful": bucket.stats.completed,
                "failed": bucket.stats.failed,
                "tokens_in": bucket.stats.tokens_in,
                "tokens_out": bucket.stats.tokens_out,
            })
        })
        .collect();
    Ok(Json(json!({ "hours": hours, "items": items })))
}

fn page(
    limit: Option<usize>,
    offset: Option<usize>,
    default_limit: usize,
    max_limit: usize,
) -> Result<(usize, usize), AppError> {
    let limit = limit.unwrap_or(default_limit);
    let offset = offset.unwrap_or(0);
    if limit == 0 || limit > max_limit {
        return Err(AppError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("limit must be between 1 and {max_limit}"),
        ));
    }
    Ok((limit, offset))
}

fn page_value<T: serde::Serialize>(
    items: Vec<T>,
    total: usize,
    limit: usize,
    offset: usize,
) -> Value {
    json!({
        "items": items,
        "total": total,
        "limit": limit,
        "offset": offset,
    })
}

fn needle(q: Option<&str>) -> Option<&str> {
    q.map(str::trim).filter(|value| !value.is_empty())
}

fn parse_time(value: &str) -> Result<DateTime<Utc>, AppError> {
    DateTime::parse_from_rfc3339(value)
        .map(|time| time.with_timezone(&Utc))
        .map_err(|_| AppError::new(StatusCode::BAD_REQUEST, "invalid after_completed_at"))
}

fn client_session_turn(row: &InteractionRecord) -> Value {
    let mut turn = json!(row);
    if let Some(fields) = turn.as_object_mut() {
        fields.remove("metrics");
        // 管理画面向けの要約。API キー側の JSON は変えない。
        fields.remove("turn_summary");
    }
    turn
}

fn export_item(row: &InteractionRecord) -> Value {
    let mut metadata = if row.metadata.is_object() {
        row.metadata.clone()
    } else {
        json!({})
    };
    if let Some(fields) = metadata.as_object_mut() {
        fields.remove(kotoyose_storage::meta::RAN_ON_POLICY);
    }
    json!({
        "id": row.id,
        "request_id": row.request_id,
        "conversation_key": row.conversation_key,
        "provider": row.provider,
        "runtime_session_id": row.runtime_session_id,
        "model": row.model,
        "source": row.source,
        "received_at": row.received_at.to_rfc3339(),
        "completed_at": row.completed_at.map(|time| time.to_rfc3339()),
        "prompt": row.prompt,
        "response": row.response,
        "deleted": row.deleted_at.is_some(),
        "metadata": metadata,
    })
}

fn stats_bucket(rows: &[HourlyBucket]) -> Value {
    let duration_sum = rows
        .iter()
        .map(|row| row.stats.duration_sum_ms)
        .sum::<i64>();
    let duration_count = rows.iter().map(|row| row.stats.duration_count).sum::<i64>();
    json!({
        "total_requests": rows.iter().map(|row| row.stats.interactions).sum::<usize>(),
        "successful": rows.iter().map(|row| row.stats.completed).sum::<usize>(),
        "failed": rows.iter().map(|row| row.stats.failed).sum::<usize>(),
        "total_tokens_in": rows.iter().map(|row| row.stats.tokens_in).sum::<i64>(),
        "total_tokens_out": rows.iter().map(|row| row.stats.tokens_out).sum::<i64>(),
        "avg_duration_ms": duration_sum.checked_div(duration_count).unwrap_or(0),
        "by_model": {},
        "by_source": {},
    })
}

fn encode_error(err: serde_json::Error) -> AppError {
    tracing::error!(error = %err, "json encode failed");
    AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "encode error")
}
