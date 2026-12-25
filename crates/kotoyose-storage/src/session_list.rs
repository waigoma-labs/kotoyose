//! 会話一覧の絞り込み・検索・ページングを、メモリと PostgreSQL で同じ結果にする。
use super::{
    InteractionRecord, Memory, SessionDelegation, SessionRepository, SessionSubagents,
    SessionSummary,
    session_groups::{RouteGroups, group_sessions},
};
use crate::error::{Result, StorageError};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[path = "session_list_pg.rs"]
mod pg;
pub(in crate::sessions) use pg::NON_BLANK;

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

fn is_imported(origin_source: Option<&str>) -> bool {
    origin_source.is_some_and(|s| s == "import" || s.starts_with("child:"))
}

impl SessionListFilter {
    /// history-model.js の classifySession が "auto" を返す条件と同じ。
    pub fn is_auto(&self, s: &SessionSummary) -> bool {
        !s.owners.iter().any(|o| o == "admin")
            && (s.origin_by_tool == Some(true)
                || (!s.owners.is_empty() && s.owners.iter().all(|o| self.auto_owners.contains(o)))
                || (s.owners.is_empty() && self.auto_aliases.contains(&s.model)))
    }

    /// kind・source・child のすべてに合うか。
    pub fn matches(&self, s: &SessionSummary) -> bool {
        let kind = match self.kind {
            HistoryKind::All => true,
            HistoryKind::Mine => !self.is_auto(s),
            HistoryKind::Auto => self.is_auto(s),
        };
        let imported = is_imported(s.origin_source.as_deref());
        let source = match &self.source {
            HistorySource::All => true,
            HistorySource::Kotoyose => !imported,
            HistorySource::Tool(tool) => imported && s.provider.as_deref() == Some(tool),
        };
        let child = self.child.as_deref().is_none_or(|name| {
            s.origin_source
                .as_deref()
                .and_then(|s| s.strip_prefix("child:"))
                == Some(name)
        });
        kind && source && child
    }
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

fn matches_text(summary: &SessionSummary, rows: &[&InteractionRecord], needle: &str) -> bool {
    let has = |s: &str| s.to_lowercase().contains(needle);
    let opt = |s: &Option<String>| s.as_deref().is_some_and(has);
    has(&summary.conversation_key)
        || opt(&summary.custom_title)
        || opt(&summary.auto_title)
        || opt(&summary.project)
        || rows.iter().any(|r| {
            has(&r.prompt)
                || r.metadata
                    .get("session_title")
                    .and_then(Value::as_str)
                    .is_some_and(has)
                || has(&r.model)
                || opt(&r.provider)
                || opt(&r.runtime_session_id)
                || opt(&r.claude_session_id)
        })
}

impl Memory {
    fn session_groups(&self, owner: Option<&str>, include_subagents: bool) -> RouteGroups<'_> {
        let subagents = if include_subagents {
            SessionSubagents::Include
        } else {
            SessionSubagents::Exclude
        };
        group_sessions(self.interactions.iter().filter(|row| {
            row.deleted_at.is_none()
                && owner.is_none_or(|owner| row.api_key_name.as_deref() == Some(owner))
                && subagents.includes(row)
                && !super::side::is_side(&row.metadata)
        }))
    }
}

impl SessionRepository {
    fn memory_page(&self, query: &SessionListQuery<'_>) -> Result<SessionPage> {
        let needle = query.q.map(str::to_lowercase);
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let mut items: Vec<_> = memory
            .session_groups(query.owner, query.include_subagents)
            .into_iter()
            .filter_map(|((key, provider, runtime), rows)| {
                let mut summary = summarize_rows(
                    &rows,
                    memory.titles.get(key).cloned(),
                    memory.done_auto_title(key),
                    memory.settings.get(key).and_then(|s| s.project.clone()),
                );
                summary.runtime_session_id = runtime.map(str::to_owned);
                summary.provider = provider.map(str::to_owned);
                (query.filter.matches(&summary)
                    && needle
                        .as_deref()
                        .is_none_or(|n| matches_text(&summary, &rows, n)))
                .then_some(summary)
            })
            .collect();
        drop(memory);
        // BTreeMap のキー順 (会話・provider・runtime) を同時刻の並びとして保つ。
        items.sort_by_key(|s| std::cmp::Reverse(s.last_seen_at));
        let total = items.len();
        Ok(SessionPage {
            items: items
                .into_iter()
                .skip(query.offset)
                .take(query.limit)
                .collect(),
            total,
        })
    }

    fn memory_facets(&self, include_subagents: bool) -> Result<SessionFacets> {
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let mut owners = BTreeMap::new();
        let mut models = BTreeMap::new();
        for rows in memory.session_groups(None, include_subagents).into_values() {
            let names = owners_of(&rows);
            if names.is_empty() {
                *models
                    .entry(rows[rows.len() - 1].model.as_str())
                    .or_default() += 1;
            }
            for owner in names.into_iter().filter(|owner| *owner != "admin") {
                *owners.entry(owner).or_default() += 1;
            }
        }
        let list = |map: BTreeMap<&str, usize>| {
            map.into_iter()
                .map(|(name, count)| FacetCount {
                    name: name.to_owned(),
                    count,
                })
                .collect()
        };
        Ok(SessionFacets {
            owners: list(owners),
            models: list(models),
        })
    }

    /// 会話 (provider・runtime ごとのグループ) を絞り込み・検索・並べ替えてページで返す。
    pub async fn list_session_page(&self, query: &SessionListQuery<'_>) -> Result<SessionPage> {
        // NUL は PostgreSQL の text に入らないので、両方の実装で検索語から除く。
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
        if let Some(pool) = self.pool.postgres() {
            return pg::page(pool, query).await;
        }
        self.memory_page(query)
    }

    /// 会話ごとの集計。kind・source・検索語は見ず、行の絞り込みと include_subagents だけが効く。
    pub async fn session_facets(&self, include_subagents: bool) -> Result<SessionFacets> {
        if let Some(pool) = self.pool.postgres() {
            return pg::facets(pool, include_subagents).await;
        }
        self.memory_facets(include_subagents)
    }
}
