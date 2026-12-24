//! 会話一覧の PostgreSQL 実装。行を Rust へ運ばず、集計・絞り込み・並べ替え・ページングを SQL で行う。
use super::{
    FacetCount, SessionFacets, SessionListQuery, SessionPage, delegation_from, title_from_prompt,
};
use crate::{error::Result, sessions::SessionSummary};
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use std::collections::HashMap;

/// 検索語の判定に使う行の列。$11 は ILIKE のパターン。
const ROW_MATCH: &str = r"(conversation_key ILIKE $11 ESCAPE '\'
    OR model ILIKE $11 ESCAPE '\'
    OR provider ILIKE $11 ESCAPE '\'
    OR runtime_session_id ILIKE $11 ESCAPE '\'
    OR claude_session_id ILIKE $11 ESCAPE '\'
    OR prompt ILIKE $11 ESCAPE '\'
    OR (CASE WHEN jsonb_typeof(metadata->'session_title') = 'string'
             THEN metadata->>'session_title' END) ILIKE $11 ESCAPE '\')";

/// Rust の `str::trim` が空白とみなす文字 (White_Space 属性) 以外を含むか。
pub(in crate::sessions) const NON_BLANK: &str =
    r"'[^\t\n\v\f\r \u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]'";

/// グループ化までの CTE。$1 は owner、$2 は include_subagents。
/// 検索ありは $11 を使い、候補の会話だけを読む。検索なしは索引に含めた列だけを読む。
fn grouping_ctes(search: bool) -> String {
    grouping_base(search, "") + &aggregate_ctes(search)
}

/// 行を読んで provider・runtime のグループ (gp, gr) を付けるところまで。extra は行の追加条件。
fn grouping_base(search: bool, extra: &str) -> String {
    let mut sql = String::from("WITH ");
    if search {
        // 行の判定は 1 回だけ行い、候補の会話と hit の両方で使う。
        sql += &format!(
            r"row_hits AS (
  SELECT id AS hid, conversation_key AS hkey FROM kotoyose.interactions
  WHERE deleted_at IS NULL AND conversation_key IS NOT NULL
    AND ($1::text IS NULL OR api_key_name = $1) AND ($2::bool OR NOT is_subagent) AND NOT is_side
    AND COALESCE({ROW_MATCH}, false)
), cand AS (
  SELECT hkey AS conversation_key FROM row_hits
  UNION SELECT conversation_key FROM kotoyose.session_titles WHERE title ILIKE $11 ESCAPE '\'
  UNION SELECT conversation_key FROM kotoyose.session_auto_titles
        WHERE state = 'done' AND title ILIKE $11 ESCAPE '\'
  UNION SELECT conversation_key FROM kotoyose.session_settings WHERE project ILIKE $11 ESCAPE '\'
), "
        );
    }
    sql += "base AS (
  SELECT i.id, i.conversation_key, i.received_at, i.provider, i.model, i.api_key_name, i.source,
         COALESCE(i.runtime_session_id, i.claude_session_id) AS rt, i.tokens_in, i.tokens_out, i.import_by_tool";
    if search {
        sql += ",\n         (h.hid IS NOT NULL) AS hit";
    }
    sql += "
  FROM kotoyose.interactions i";
    if search {
        sql += "\n  LEFT JOIN row_hits h ON h.hid = i.id";
    }
    sql += "
  WHERE i.deleted_at IS NULL AND i.conversation_key IS NOT NULL
    AND ($1::text IS NULL OR i.api_key_name = $1) AND ($2::bool OR NOT i.is_subagent) AND NOT i.is_side";
    sql += extra;
    if search {
        sql += "\n    AND i.conversation_key IN (SELECT conversation_key FROM cand)";
    }
    sql += r#"
), prov AS (
  SELECT *, COALESCE(provider, first_value(provider) OVER (PARTITION BY conversation_key
    ORDER BY provider IS NULL, received_at DESC, id DESC
    ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW)) AS gp FROM base
), grp AS (
  SELECT *, COALESCE(rt, first_value(rt) OVER (PARTITION BY conversation_key, gp
    ORDER BY rt IS NULL, received_at DESC, id DESC
    ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW)) AS gr FROM prov
)"#;
    sql
}

/// グループごとの集計 (agg) までの CTE。grouping_base の続き。
fn aggregate_ctes(search: bool) -> String {
    format!(
        r#", agg AS (
  SELECT conversation_key, gp, gr, count(*) AS turn_count,
         min(received_at) AS first_seen, max(received_at) AS last_seen,
         COALESCE(sum(tokens_in), 0)::bigint AS tokens_in,
         COALESCE(sum(tokens_out), 0)::bigint AS tokens_out,
         (array_agg(model ORDER BY received_at DESC, id DESC))[1] AS model,
         (array_agg(api_key_name ORDER BY received_at, id))[1] AS origin_owner,
         (array_agg(source ORDER BY received_at, id))[1] AS origin_source,
         (array_agg(import_by_tool ORDER BY received_at, id))[1] AS origin_by_tool,
         COALESCE(array_agg(DISTINCT api_key_name COLLATE "C")
                  FILTER (WHERE api_key_name IS NOT NULL), '{{}}'::text[]) AS owners{hit}
  FROM grp GROUP BY conversation_key, gp, gr
)"#,
        hit = if search {
            ",\n         bool_or(hit) AS hit"
        } else {
            ""
        }
    )
}

/// kind・source・child を会話の集計列に当てる。$3..$8 を使う。
const FILTER: &str = r"
  WHERE ($3::text = 'all'
         OR ($3 = 'auto') = (NOT ('admin' = ANY(owners)) AND (origin_by_tool IS TRUE
              OR (cardinality(owners) > 0 AND owners <@ $4::text[])
              OR (cardinality(owners) = 0 AND COALESCE(model, '') = ANY($5::text[])))))
    AND ($6::text = 'all'
         OR ($6 = 'kotoyose' AND NOT imported)
         OR ($6 = 'tool' AND imported AND gp = $7::text))
    AND ($8::text IS NULL OR origin_source = 'child:' || $8)";

const ORDER: &str = r#"ORDER BY last_seen DESC, conversation_key COLLATE "C",
    gp COLLATE "C" NULLS FIRST, gr COLLATE "C" NULLS FIRST"#;

pub(super) fn page_sql(search: bool) -> String {
    let search_filter = if search {
        r"
    AND (hit OR custom_title ILIKE $11 ESCAPE '\' OR auto_title ILIKE $11 ESCAPE '\'
         OR project ILIKE $11 ESCAPE '\')"
    } else {
        ""
    };
    format!(
        r"{ctes}, filtered AS (
  SELECT * FROM (
    SELECT agg.*, t.title AS custom_title, a.title AS auto_title, s.project,
           (COALESCE(agg.origin_source, '') = 'import'
            OR left(COALESCE(agg.origin_source, ''), 6) = 'child:') AS imported
    FROM agg
    LEFT JOIN kotoyose.session_titles t USING (conversation_key)
    LEFT JOIN kotoyose.session_settings s USING (conversation_key)
    LEFT JOIN kotoyose.session_auto_titles a
           ON a.conversation_key = agg.conversation_key AND a.state = 'done'
  ) x{FILTER}{search_filter}
)
SELECT c.total, p.* FROM (SELECT count(*) AS total FROM filtered) c
LEFT JOIN LATERAL (SELECT * FROM filtered {ORDER} LIMIT $9 OFFSET $10) p ON true",
        ctes = grouping_ctes(search)
    )
}

/// ページの会話キーだけについて、タイトルの元と委譲の親を 1 グループ 1 行で返す。
pub(super) fn detail_sql() -> String {
    let ctes = grouping_base(false, "\n    AND conversation_key = ANY($3)");
    let pick = |kind: &str, a: &str, b: &str, cond: &str, order: &str| {
        format!(
            "(SELECT DISTINCT ON (conversation_key, gp, gr) '{kind}' AS kind, conversation_key, gp, gr,
        {a} AS a, {b} AS b FROM rr WHERE {cond}
        ORDER BY conversation_key, gp, gr, {order})"
        )
    };
    let parent = |field: &str| {
        format!(
            "CASE WHEN jsonb_typeof(metadata->'{field}') = 'string' THEN metadata->>'{field}' END"
        )
    };
    let title = "CASE WHEN jsonb_typeof(metadata->'session_title') = 'string' THEN metadata->>'session_title' END";
    format!(
        "{ctes}, rr AS (
  SELECT g.conversation_key, g.gp, g.gr, g.received_at, g.id, i.prompt, i.metadata, i.is_subagent
  FROM grp g JOIN kotoyose.interactions i ON i.id = g.id
)
{prompt}
UNION ALL
{native}
UNION ALL
{delegation}",
        prompt = pick(
            "prompt",
            "prompt",
            "NULL::text",
            &format!("prompt ~ {NON_BLANK}"),
            "received_at, id",
        ),
        native = pick(
            "title",
            title,
            "NULL::text",
            &format!("({title}) ~ {NON_BLANK}"),
            "received_at DESC, id DESC",
        ),
        delegation = pick(
            "delegation",
            &parent("parent_conversation_key"),
            &parent("parent_turn_id"),
            "is_subagent",
            "received_at DESC, id DESC",
        ),
    )
}

#[derive(sqlx::FromRow)]
struct PageRow {
    total: i64,
    conversation_key: Option<String>,
    gp: Option<String>,
    gr: Option<String>,
    turn_count: Option<i64>,
    first_seen: Option<DateTime<Utc>>,
    last_seen: Option<DateTime<Utc>>,
    tokens_in: Option<i64>,
    tokens_out: Option<i64>,
    model: Option<String>,
    origin_owner: Option<String>,
    origin_source: Option<String>,
    origin_by_tool: Option<bool>,
    owners: Option<Vec<String>>,
    custom_title: Option<String>,
    auto_title: Option<String>,
    project: Option<String>,
}

#[derive(sqlx::FromRow)]
struct DetailRow {
    kind: String,
    conversation_key: String,
    gp: Option<String>,
    gr: Option<String>,
    a: Option<String>,
    b: Option<String>,
}

type GroupKey = (String, Option<String>, Option<String>);

/// LIKE の特殊文字を `\` で打ち消し、前後を `%` で挟む。
fn like_pattern(q: &str) -> String {
    let mut out = String::with_capacity(q.len() + 2);
    out.push('%');
    for c in q.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

pub(super) async fn page(pool: &PgPool, query: &SessionListQuery<'_>) -> Result<SessionPage> {
    use super::{HistoryKind, HistorySource};
    let filter = &query.filter;
    let kind = match filter.kind {
        HistoryKind::All => "all",
        HistoryKind::Mine => "mine",
        HistoryKind::Auto => "auto",
    };
    let (source, tool) = match &filter.source {
        HistorySource::All => ("all", None),
        HistorySource::Kotoyose => ("kotoyose", None),
        HistorySource::Tool(tool) => ("tool", Some(tool.as_str())),
    };
    let sql = page_sql(query.q.is_some());
    let mut statement = sqlx::query_as::<_, PageRow>(&sql)
        .bind(query.owner)
        .bind(query.include_subagents)
        .bind(kind)
        .bind(&filter.auto_owners)
        .bind(&filter.auto_aliases)
        .bind(source)
        .bind(tool)
        .bind(filter.child.as_deref())
        .bind(i64::try_from(query.limit).unwrap_or(i64::MAX))
        .bind(i64::try_from(query.offset).unwrap_or(i64::MAX));
    if let Some(q) = query.q {
        statement = statement.bind(like_pattern(q));
    }
    let rows = statement.fetch_all(pool).await?;
    let total = rows.first().map_or(0, |row| row.total.max(0) as usize);
    let rows: Vec<_> = rows
        .into_iter()
        .filter(|row| row.conversation_key.is_some())
        .collect();
    let keys: Vec<String> = rows
        .iter()
        .filter_map(|row| row.conversation_key.clone())
        .collect();
    let mut prompts: HashMap<GroupKey, String> = HashMap::new();
    let mut natives: HashMap<GroupKey, String> = HashMap::new();
    let mut delegations: HashMap<GroupKey, (Option<String>, Option<String>)> = HashMap::new();
    if !keys.is_empty() {
        let details = sqlx::query_as::<_, DetailRow>(&detail_sql())
            .bind(query.owner)
            .bind(query.include_subagents)
            .bind(&keys)
            .fetch_all(pool)
            .await?;
        for row in details {
            let key = (row.conversation_key, row.gp, row.gr);
            match (row.kind.as_str(), row.a) {
                ("prompt", Some(a)) => {
                    prompts.insert(key, a);
                }
                ("title", Some(a)) => {
                    natives.insert(key, a);
                }
                ("delegation", a) => {
                    delegations.insert(key, (a, row.b));
                }
                _ => {}
            }
        }
    }
    let items = rows
        .into_iter()
        .filter_map(|row| {
            let conversation_key = row.conversation_key?;
            let key = (conversation_key.clone(), row.gp.clone(), row.gr.clone());
            let prompt = prompts.get(&key).and_then(|p| title_from_prompt(p));
            let native = natives.get(&key).cloned();
            let delegation = delegations
                .get(&key)
                .map(|(a, b)| delegation_from(a.as_deref(), b.as_deref()));
            Some(SessionSummary {
                conversation_key,
                runtime_session_id: row.gr,
                provider: row.gp,
                model: row.model.unwrap_or_default(),
                title: row
                    .custom_title
                    .clone()
                    .or_else(|| row.auto_title.clone())
                    .or(native)
                    .or(prompt),
                custom_title: row.custom_title,
                auto_title: row.auto_title,
                turn_count: usize::try_from(row.turn_count?).unwrap_or(0),
                first_seen_at: row.first_seen?,
                last_seen_at: row.last_seen?,
                total_tokens_in: row.tokens_in.unwrap_or(0),
                total_tokens_out: row.tokens_out.unwrap_or(0),
                project: row.project,
                delegation,
                origin_owner: row.origin_owner,
                origin_source: row.origin_source,
                origin_by_tool: row.origin_by_tool,
                owners: row.owners.unwrap_or_default(),
            })
        })
        .collect();
    Ok(SessionPage { items, total })
}

pub(super) async fn facets(pool: &PgPool, include_subagents: bool) -> Result<SessionFacets> {
    let sql = format!(
        r#"{ctes}
SELECT 'owner' AS kind, o AS name, count(*) AS n FROM agg, unnest(owners) o WHERE o <> 'admin' GROUP BY o
UNION ALL
SELECT 'model', COALESCE(model, ''), count(*) FROM agg WHERE cardinality(owners) = 0 GROUP BY COALESCE(model, '')"#,
        ctes = grouping_ctes(false)
    );
    let rows: Vec<(String, String, i64)> = sqlx::query_as(&sql)
        .bind(None::<&str>)
        .bind(include_subagents)
        .fetch_all(pool)
        .await?;
    let mut facets = SessionFacets::default();
    for (kind, name, count) in rows {
        let target = if kind == "owner" {
            &mut facets.owners
        } else {
            &mut facets.models
        };
        target.push(FacetCount {
            name,
            count: usize::try_from(count).unwrap_or(0),
        });
    }
    facets.owners.sort_by(|a, b| a.name.cmp(&b.name));
    facets.models.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(facets)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 検索なしの集計は索引に含めた列だけを読む (prompt と metadata に触れない)。
    #[test]
    fn page_without_search_reads_only_indexed_columns() {
        let sql = page_sql(false);
        assert!(!sql.contains("prompt") && !sql.contains("metadata") && !sql.contains("$11"));
        assert!(page_sql(true).contains("$11"));
    }

    /// 自動タイトルの検索は候補 (cand) と絞り込み (search_filter) の両方に入り、`done` だけを見る。
    #[test]
    fn search_sql_reads_done_auto_titles_in_both_candidates_and_filter() {
        let sql = page_sql(true);
        assert!(sql.contains("auto_title ILIKE $11"), "search_filter");
        assert!(
            sql.contains("FROM kotoyose.session_auto_titles\n        WHERE state = 'done' AND title ILIKE $11"),
            "cand"
        );
        assert!(sql.contains("a.state = 'done'"), "JOIN");
        assert!(!page_sql(false).contains("ILIKE"));
    }

    #[test]
    fn like_pattern_escapes_wildcards() {
        assert_eq!(like_pattern(r"a%_\b"), r"%a\%\_\\b%");
    }
}
