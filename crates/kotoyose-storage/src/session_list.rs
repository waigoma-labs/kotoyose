//! 会話一覧の絞り込み・検索・ページングの条件と、1 会話の要約。一覧の SQL は `session_list_sql.rs` にある。
use super::{
    InteractionRecord, SessionDelegation, SessionRepository, SessionSubagents, SessionSummary,
};
use crate::error::Result;
use serde::Serialize;
use serde_json::Value;

#[path = "session_list_sql.rs"]
mod queries;

/// 履歴画面の「自分 / 自動」切り替え。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HistoryKind {
    #[default]
    All,
    Mine,
    Auto,
}

/// 履歴画面の取り込み元の切り替え。Tool は provider 名 (claude / codex / cursor / grok)。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum HistorySource {
    #[default]
    All,
    Kotoyose,
    Tool(String),
}

/// 会話単位の絞り込み。ブラウザの history-model.js と同じ規則を持つ。
#[derive(Clone, Debug, Default)]
pub struct SessionListFilter {
    pub kind: HistoryKind,
    pub auto_owners: Vec<String>,
    pub auto_aliases: Vec<String>,
    pub source: HistorySource,
    /// origin_source が `child:<name>` の会話だけに絞る。
    pub child: Option<String>,
    /// プロジェクトに入れた会話だけを返し、limit と offset をプロジェクトごとに数える。
    /// total は変わらず、絞り込みに合う会話すべての数。
    pub per_project: bool,
}

pub struct SessionListQuery<'a> {
    pub limit: usize,
    pub offset: usize,
    /// 前後の空白を除いた検索語。空なら None。
    pub q: Option<&'a str>,
    pub include_subagents: bool,
    /// Some は /v1 の範囲 (api_key_name が一致する行だけ)。None は管理用で全 owner。
    pub owner: Option<&'a str>,
    pub filter: SessionListFilter,
}

pub struct SessionPage {
    pub items: Vec<SessionSummary>,
    pub total: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct FacetCount {
    pub name: String,
    pub count: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct SessionFacets {
    pub owners: Vec<FacetCount>,
    pub models: Vec<FacetCount>,
}

pub(super) fn non_blank(text: &str) -> bool {
    !text.trim().is_empty()
}

/// 行の中で最後にある、空白だけでない文字列の session_title。
fn native_title(rows: &[&InteractionRecord]) -> Option<String> {
    rows.iter().rev().find_map(|r| {
        r.metadata
            .get("session_title")
            .and_then(Value::as_str)
            .filter(|s| non_blank(s))
            .map(str::to_owned)
    })
}

/// prompt の最初の空でない行を 120 文字までに切る。空白だけなら None。
pub(super) fn title_from_prompt(prompt: &str) -> Option<String> {
    prompt
        .lines()
        .find(|s| non_blank(s))
        .map(|s| s.trim().chars().take(120).collect())
}

fn prompt_title(rows: &[&InteractionRecord]) -> Option<String> {
    rows.iter().find_map(|r| title_from_prompt(&r.prompt))
}

/// 親の指定が空文字のときは未指定として扱う。
pub(super) fn delegation_from(
    parent_key: Option<&str>,
    parent_turn: Option<&str>,
) -> SessionDelegation {
    let keep = |v: Option<&str>| v.filter(|v| !v.is_empty()).map(str::to_owned);
    SessionDelegation {
        parent_conversation_key: keep(parent_key),
        parent_turn_id: keep(parent_turn),
    }
}

fn delegation_of(row: &InteractionRecord) -> SessionDelegation {
    delegation_from(
        row.metadata["parent_conversation_key"].as_str(),
        row.metadata["parent_turn_id"].as_str(),
    )
}

/// 1 グループ分の行 (received_at・id の昇順) から一覧用の要約を作る。
/// `title` は 手動 (`custom`) > 自動 (`auto`) > ネイティブ > 先頭の文。
pub(super) fn summarize_rows(
    rows: &[&InteractionRecord],
    custom: Option<String>,
    auto: Option<String>,
    project: Option<String>,
) -> SessionSummary {
    let first = rows[0];
    let last = rows[rows.len() - 1];
    let delegation = rows
        .iter()
        .rev()
        .find(|row| !SessionSubagents::Exclude.includes(row))
        .map(|row| delegation_of(row));
    SessionSummary {
        conversation_key: first.conversation_key.clone().unwrap_or_default(),
        runtime_session_id: first.runtime().map(str::to_owned),
        provider: rows.iter().rev().find_map(|row| row.provider.clone()),
        model: last.model.clone(),
        title: custom
            .clone()
            .or_else(|| auto.clone())
            .or_else(|| native_title(rows))
            .or_else(|| prompt_title(rows)),
        custom_title: custom,
        auto_title: auto,
        turn_count: rows.len(),
        first_seen_at: first.received_at,
        last_seen_at: last.received_at,
        total_tokens_in: rows
            .iter()
            .map(|r| i64::from(r.tokens_in.unwrap_or(0)))
            .sum(),
        total_tokens_out: rows
            .iter()
            .map(|r| i64::from(r.tokens_out.unwrap_or(0)))
            .sum(),
        project,
        delegation,
        origin_owner: first.api_key_name.clone(),
        origin_source: first.source.clone(),
        origin_by_tool: first.metadata["import_by_tool"].as_bool(),
        owners: owners_of(rows).into_iter().map(str::to_owned).collect(),
    }
}

fn owners_of<'a>(rows: &[&'a InteractionRecord]) -> Vec<&'a str> {
    let mut owners: Vec<_> = rows
        .iter()
        .filter_map(|row| row.api_key_name.as_deref())
        .collect();
    owners.sort_unstable();
    owners.dedup();
    owners
}

impl SessionRepository {
    /// 会話 (provider・runtime ごとのグループ) を絞り込み・検索・並べ替えてページで返す。
    pub async fn list_session_page(&self, query: &SessionListQuery<'_>) -> Result<SessionPage> {
        // NUL は PostgreSQL の text に入らないので、検索語から除く。
        let cleaned = query.q.map(|q| q.replace('\0', ""));
        let cleaned = cleaned.as_deref().map(str::trim).filter(|q| !q.is_empty());
        let query = &SessionListQuery {
            limit: query.limit,
            offset: query.offset,
            q: cleaned,
            include_subagents: query.include_subagents,
            owner: query.owner,
            filter: query.filter.clone(),
        };
        queries::page(self.pool.db(), query).await
    }

    /// 会話ごとの集計。kind・source・検索語は見ず、行の絞り込みと include_subagents だけが効く。
    pub async fn session_facets(&self, include_subagents: bool) -> Result<SessionFacets> {
        queries::facets(self.pool.db(), include_subagents).await
    }
}
