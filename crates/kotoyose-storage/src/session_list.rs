//! 会話一覧の絞り込み・検索・ページングを、メモリと PostgreSQL で同じ結果にする。
use super::{
    InteractionRecord, SessionDelegation, SessionRepository, SessionSubagents, SessionSummary,
    session_groups::group_sessions,
};
use crate::error::{Result, StorageError};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[path = "session_list_pg.rs"]
mod pg;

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
        let child = self
            .child
            .as_deref()
            .is_none_or(|name| s.origin_source.as_deref() == Some(&format!("child:{name}")));
        kind && source && child
    }
}

fn non_blank(text: &str) -> bool {
    !text.trim().is_empty()
}

/// 行の中で最後にある、空白だけでない文字列の session_title。
pub(super) fn native_title(rows: &[InteractionRecord]) -> Option<String> {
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

fn prompt_title(rows: &[InteractionRecord]) -> Option<String> {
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
pub(super) fn summarize_rows(
    rows: &[InteractionRecord],
    custom: Option<String>,
    project: Option<String>,
) -> SessionSummary {
    let first = &rows[0];
    let last = &rows[rows.len() - 1];
    let native = native_title(rows);
    let prompt = prompt_title(rows);
    let delegation = rows
        .iter()
        .rev()
        .find(|row| !SessionSubagents::Exclude.includes(row))
        .map(delegation_of);
    // 行は received_at・id の昇順で渡るが、先頭は時刻と id で明示的に選ぶ。
    let origin = rows
        .iter()
        .min_by_key(|row| (row.received_at, row.id))
        .unwrap_or(first);
    let mut owners: Vec<String> = rows
        .iter()
        .filter_map(|row| row.api_key_name.clone())
        .collect();
    owners.sort();
    owners.dedup();
    SessionSummary {
        conversation_key: first.conversation_key.clone().unwrap_or_default(),
        runtime_session_id: first.runtime().map(str::to_owned),
        provider: rows.iter().rev().find_map(|row| row.provider.clone()),
        model: last.model.clone(),
        title: custom.clone().or(native).or(prompt),
        custom_title: custom,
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
        origin_owner: origin.api_key_name.clone(),
        origin_source: origin.source.clone(),
        origin_by_tool: origin.metadata["import_by_tool"].as_bool(),
        owners,
    }
}

/// メモリ版の 1 会話グループ。検索は要約に出ない行の内容も見るので行を持つ。
struct Item {
    summary: SessionSummary,
    rows: Vec<InteractionRecord>,
}

impl Item {
    fn matches_text(&self, needle: &str) -> bool {
        let has = |s: &str| s.to_lowercase().contains(needle);
        let opt = |s: &Option<String>| s.as_deref().is_some_and(has);
        has(&self.summary.conversation_key)
            || opt(&self.summary.custom_title)
            || opt(&self.summary.project)
            || self.rows.iter().any(|r| {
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
}

type SortKey = (
    std::cmp::Reverse<chrono::DateTime<chrono::Utc>>,
    String,
    Option<String>,
    Option<String>,
);

fn sort_key(summary: &SessionSummary) -> SortKey {
    (
        std::cmp::Reverse(summary.last_seen_at),
        summary.conversation_key.clone(),
        summary.provider.clone(),
        summary.runtime_session_id.clone(),
    )
}

impl SessionRepository {
    fn memory_items(&self, owner: Option<&str>, include_subagents: bool) -> Result<Vec<Item>> {
        let subagents = if include_subagents {
            SessionSubagents::Include
        } else {
            SessionSubagents::Exclude
        };
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let rows = memory
            .interactions
            .iter()
            .filter(|row| {
                row.deleted_at.is_none()
                    && owner.is_none_or(|owner| row.api_key_name.as_deref() == Some(owner))
                    && subagents.includes(row)
            })
            .cloned();
        Ok(group_sessions(rows)
            .into_iter()
            .map(|((key, provider, runtime), rows)| {
                let mut summary = summarize_rows(
                    &rows,
                    memory.titles.get(&key).cloned(),
                    memory.settings.get(&key).and_then(|s| s.project.clone()),
                );
                summary.runtime_session_id = runtime;
                summary.provider = provider;
                Item { summary, rows }
            })
            .collect())
    }

    fn memory_page(&self, query: &SessionListQuery<'_>) -> Result<SessionPage> {
        let needle = query.q.map(str::to_lowercase);
        let mut items: Vec<_> = self
            .memory_items(query.owner, query.include_subagents)?
            .into_iter()
            .filter(|item| query.filter.matches(&item.summary))
            .filter(|item| needle.as_deref().is_none_or(|n| item.matches_text(n)))
            .map(|item| item.summary)
            .collect();
        items.sort_by_key(sort_key);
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
        let mut owners: BTreeMap<String, usize> = BTreeMap::new();
        let mut models: BTreeMap<String, usize> = BTreeMap::new();
        for item in self.memory_items(None, include_subagents)? {
            for owner in item.summary.owners.iter().filter(|o| *o != "admin") {
                *owners.entry(owner.clone()).or_default() += 1;
            }
            if item.summary.owners.is_empty() {
                *models.entry(item.summary.model).or_default() += 1;
            }
        }
        let list = |map: BTreeMap<String, usize>| {
            map.into_iter()
                .map(|(name, count)| FacetCount { name, count })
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
