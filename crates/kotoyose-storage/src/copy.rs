//! 保存先を切り替えるときに、全部の表を写す。片方は PostgreSQL、もう片方は SQLite か別の PostgreSQL。
use crate::{
    StorageError, StoragePool,
    error::Result,
    sql::{Db, Dialect, TextList, Tx, Value, scalar, sql, values_list},
};
use futures_util::TryStreamExt;
use sqlx::Row;
use std::{collections::HashMap, path::Path};

/// 写す表。外部キーの参照先が先に来る。
const TABLES: &[&str] = &[
    "api_keys",
    "secrets",
    "library_documents",
    "library_sources",
    "projects",
    "tags",
    "push_subscriptions",
    "interactions",
    "interaction_events",
    "sessions",
    "session_titles",
    "session_auto_titles",
    "session_settings",
    "session_import_files",
    "session_import_runs",
    "session_queued_messages",
    "session_queue_state",
    "session_reads",
    "session_read_baselines",
    "session_memo_items",
    "handoffs",
    "files",
    "file_inboxes",
    "file_links",
    "background_commands",
    "approval_decisions",
];

/// 中身があれば、移す先として断る表。ほかの表は設定の既定値なので、置き換えてよい。
const OCCUPIED_BY: &[&str] = &["interactions", "api_keys", "secrets", "projects"];

/// 1 回の INSERT で書く行数。
const CHUNK: usize = 100;

#[derive(Clone, Copy)]
enum Kind {
    Text,
    Int,
    Bool,
    Time,
    Json,
    Bytes,
    Texts,
}

impl Kind {
    /// `information_schema.columns.data_type` の値から。
    fn parse(data_type: &str) -> Result<Self> {
        Ok(match data_type {
            "text" => Self::Text,
            "bigint" | "integer" => Self::Int,
            "boolean" => Self::Bool,
            "timestamp with time zone" => Self::Time,
            "jsonb" => Self::Json,
            "bytea" => Self::Bytes,
            "ARRAY" => Self::Texts,
            _ => return Err(StorageError::Invalid("unknown column type in the database")),
        })
    }
}

struct Column {
    name: String,
    kind: Kind,
    /// 値を自動で振る列か。
    serial: bool,
}

/// PostgreSQL の表ごとの列。生成列は書けないので含めない。
async fn postgres_columns(pool: &sqlx::PgPool) -> Result<HashMap<String, Vec<Column>>> {
    let rows: Vec<(String, String, String, bool)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text, data_type::text,
                COALESCE(column_default LIKE 'nextval%', false) OR is_identity = 'YES'
         FROM information_schema.columns
         WHERE table_schema = 'kotoyose' AND is_generated = 'NEVER' ORDER BY ordinal_position",
    )
    .fetch_all(pool)
    .await?;
    let mut tables = HashMap::<_, Vec<_>>::new();
    for (table, name, data_type, serial) in rows {
        if TABLES.contains(&table.as_str()) {
            let kind = Kind::parse(&data_type)?;
            tables
                .entry(table)
                .or_default()
                .push(Column { name, kind, serial });
        }
    }
    Ok(tables)
}

/// 両方にある列。型は PostgreSQL の側で決まる (SQLite は時刻も JSON も文字列で持つ)。
async fn shared_columns(from: &Db, to: &Db) -> Result<HashMap<String, Vec<Column>>> {
    let ((Db::Postgres(typed), other) | (other, Db::Postgres(typed))) = (from, to) else {
        return Err(StorageError::Invalid(
            "one of the two databases must be PostgreSQL",
        ));
    };
    let mut tables = postgres_columns(typed).await?;
    for (table, columns) in &mut tables {
        let known: Vec<String> = match other {
            Db::Postgres(pool) => postgres_columns(pool)
                .await?
                .remove(table)
                .unwrap_or_default()
                .into_iter()
                .map(|column| column.name)
                .collect(),
            Db::Sqlite(..) => {
                scalar("SELECT name FROM pragma_table_info($1, 'kotoyose')")
                    .bind(table)
                    .all(other)
                    .await?
            }
        };
        columns.retain(|column| known.contains(&column.name));
    }
    tables.retain(|_, columns| !columns.is_empty());
    Ok(tables)
}

fn values<'r, R: Row>(row: &'r R, columns: &[Column]) -> sqlx::Result<Vec<Value>>
where
    usize: sqlx::ColumnIndex<R>,
    Option<String>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    Option<i64>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    Option<bool>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    Option<chrono::DateTime<chrono::Utc>>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    Option<serde_json::Value>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    Option<Vec<u8>>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    TextList: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
{
    columns
        .iter()
        .enumerate()
        .map(|(at, column)| {
            Ok(match column.kind {
                Kind::Text => Value::Text(row.try_get(at)?),
                Kind::Int => Value::Int(row.try_get(at)?),
                Kind::Bool => Value::Bool(row.try_get(at)?),
                Kind::Time => Value::Time(row.try_get(at)?),
                Kind::Json => Value::Json(row.try_get(at)?),
                Kind::Bytes => Value::Bytes(row.try_get(at)?),
                Kind::Texts => Value::Texts(row.try_get::<TextList, _>(at)?.0),
            })
        })
        .collect()
}

async fn insert(tx: &mut Tx, table: &str, names: &str, rows: &mut Vec<Vec<Value>>) -> Result<()> {
    if let Some(columns) = rows.first().map(Vec::len) {
        let mut insert = sql(format!(
            "INSERT INTO kotoyose.{table} ({names}) VALUES {}",
            values_list(rows.len(), columns)
        ));
        for value in rows.drain(..).flatten() {
            insert = insert.bind(value);
        }
        insert.execute(tx).await?;
    }
    Ok(())
}

/// 1 つの表を写し、行数を返す。本文を含む行は大きいので、読みながら少しずつ書く。
async fn copy_table(from: &Db, tx: &mut Tx, table: &str, columns: &[Column]) -> Result<u64> {
    let names: Vec<_> = columns.iter().map(|c| c.name.as_str()).collect();
    let names = names.join(",");
    let mut count = 0;
    let mut pending = Vec::with_capacity(CHUNK);
    macro_rules! copy_from {
        ($pool:expr, $list:expr) => {{
            let query = format!("SELECT {} FROM kotoyose.{table}", $list);
            let mut rows = sqlx::query(&query).fetch($pool);
            while let Some(row) = rows.try_next().await? {
                pending.push(values(&row, columns)?);
                count += 1;
                if pending.len() == CHUNK {
                    insert(tx, table, &names, &mut pending).await?;
                }
            }
        }};
    }
    match from {
        Db::Postgres(pool) => {
            let list: Vec<_> = columns
                .iter()
                .map(|column| match column.kind {
                    Kind::Int => format!("{}::bigint", column.name),
                    _ => column.name.clone(),
                })
                .collect();
            copy_from!(pool, list.join(","));
        }
        Db::Sqlite(pool, _) => copy_from!(pool, names),
    }
    insert(tx, table, &names, &mut pending).await?;
    Ok(count)
}

async fn is_empty(db: &Db) -> Result<bool> {
    for table in OCCUPIED_BY {
        let used: bool = scalar(format!("SELECT EXISTS (SELECT 1 FROM kotoyose.{table})"))
            .one(db)
            .await?;
        if used {
            return Ok(false);
        }
    }
    Ok(true)
}

impl StoragePool {
    /// `from` の全部の行を、この保存先へ写す。途中で失敗したら何も変えない。写した行数を返す。
    /// 呼ぶ間、どちらにもほかの書き込みが無いこと (起動の途中で呼ぶ)。
    ///
    /// すでに中身があれば、`backup` に書き出してから置き換える。None なら断る。
    pub async fn copy_from(&self, from: &StoragePool, backup: Option<&Path>) -> Result<u64> {
        for side in [from, self] {
            if let Some(pool) = side.postgres() {
                crate::secrets::create_table(pool).await?;
            }
        }
        if !is_empty(self.db()).await? {
            let Some(backup) = backup else {
                return Err(StorageError::Invalid(
                    "the new database already has data, so nothing was copied",
                ));
            };
            self.backup(backup).await?;
        }
        let columns = shared_columns(from.db(), self.db()).await?;
        let mut tx = self.begin().await?;
        for table in TABLES.iter().rev() {
            sql(format!("DELETE FROM kotoyose.{table}"))
                .execute(&mut tx)
                .await?;
        }
        let mut total = 0;
        for table in TABLES {
            let Some(columns) = columns.get(*table) else {
                continue;
            };
            total += copy_table(from.db(), &mut tx, table, columns).await?;
            if self.dialect() == Dialect::Postgres {
                // 次に振る番号を、写した番号の後にする。
                for column in columns.iter().filter(|column| column.serial) {
                    let name = &column.name;
                    let _: Option<i64> = scalar(format!(
                        "SELECT setval(pg_get_serial_sequence('kotoyose.{table}', '{name}'), MAX({name}))
                         FROM kotoyose.{table} HAVING MAX({name}) IS NOT NULL"
                    ))
                    .optional(&mut tx)
                    .await?;
                }
            }
        }
        tx.commit().await?;
        Ok(total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        InteractionEventRow, InteractionRecord, SessionListQuery, SessionRepository,
        SessionSettingsPatch,
    };
    use chrono::Utc;
    use serde_json::json;

    #[tokio::test]
    async fn every_sqlite_table_is_copied() {
        let pool = StoragePool::memory();
        let mut tables: Vec<String> = scalar(
            "SELECT name FROM kotoyose.sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite%'",
        )
        .all(pool.db())
        .await
        .unwrap();
        tables.sort();
        let mut listed = TABLES.to_vec();
        listed.sort_unstable();
        assert_eq!(tables, listed);
    }

    /// 試験用の PostgreSQL を空にして使うので、KOTOYOSE_TEST_COPY_DATABASE_URL に専用の DB を渡す。
    #[tokio::test]
    async fn rows_survive_a_round_trip_through_postgres() {
        let Ok(url) = std::env::var("KOTOYOSE_TEST_COPY_DATABASE_URL") else {
            return;
        };
        let postgres = StoragePool::connect(Some(&url)).await.unwrap();
        crate::secrets::create_table(postgres.postgres().unwrap())
            .await
            .unwrap();
        for table in TABLES.iter().rev() {
            sql(format!("DELETE FROM kotoyose.{table}"))
                .execute(postgres.db())
                .await
                .unwrap();
        }
        let source = StoragePool::memory();
        let sessions = SessionRepository::new(source.clone());
        let id = sessions
            .record_received(InteractionRecord {
                conversation_key: Some("chat".into()),
                api_key_name: Some("admin".into()),
                model: "model".into(),
                prompt: "こんにちは".into(),
                metadata: json!({"is_subagent": true, "list": [1, 2.5, null]}),
                ..Default::default()
            })
            .await
            .unwrap();
        sessions
            .append_event(InteractionEventRow {
                id: 0,
                interaction_id: id,
                seq: 1,
                ts: Utc::now(),
                kind: "text_delta".into(),
                tool_name: None,
                summary: None,
                payload: Some(json!({"text": "a"})),
            })
            .await
            .unwrap();
        sessions
            .patch_session_settings("chat", &SessionSettingsPatch::default())
            .await
            .unwrap();
        sessions.add_approval_grant("chat", "edit").await.unwrap();
        sessions
            .record_completed(id, "はい", Some(3), None)
            .await
            .unwrap();
        let written = postgres.copy_from(&source, None).await.unwrap();
        // 中身のある保存先には写さない。
        assert!(postgres.copy_from(&source, None).await.is_err());
        let back = StoragePool::memory();
        assert_eq!(back.copy_from(&postgres, None).await.unwrap(), written);
        // 書き出した後なら置き換える。
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("before.db");
        assert_eq!(
            back.copy_from(&postgres, Some(&backup)).await.unwrap(),
            written
        );
        assert!(backup.exists());

        let before = sessions.find_by_id(id).await.unwrap().unwrap();
        for pool in [postgres, back] {
            let copied = SessionRepository::new(pool);
            let row = copied.find_by_id(id).await.unwrap().unwrap();
            assert_eq!(
                serde_json::to_value(&row).unwrap(),
                serde_json::to_value(&before).unwrap()
            );
            assert_eq!(copied.list_events(id).await.unwrap().len(), 1);
            let settings = copied.get_session_settings("chat").await.unwrap();
            assert_eq!(settings.approval_grants, ["edit"]);
            let page = copied
                .list_session_page(&SessionListQuery {
                    limit: 10,
                    offset: 0,
                    q: Some("こんにちは"),
                    include_subagents: true,
                    owner: None,
                    filter: Default::default(),
                })
                .await
                .unwrap();
            assert_eq!(page.total, 1);
            // 写した番号の続きから振られる。
            let next = copied
                .record_received(InteractionRecord {
                    model: "model".into(),
                    ..Default::default()
                })
                .await
                .unwrap();
            assert!(next > id);
        }
    }
}
