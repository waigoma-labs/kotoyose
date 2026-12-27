//! SQLite の接続。ファイルを `kotoyose` という名前で ATTACH し、PostgreSQL と同じ `kotoyose.表名` で読み書きする。
use crate::error::{Result, StorageError};
use sqlx::{
    Executor, SqliteConnection, SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};
use std::{
    fs::{File, OpenOptions, TryLockError},
    path::Path,
    time::Duration,
};

/// 版 n の DB を n+1 にする SQL。0 番目は空の DB に全部の表を作る。公開した版の SQL は書き換えず、後ろに足す。
const MIGRATIONS: &[&str] = &[include_str!("sqlite.sql")];

/// ほかの接続の書き込みを待つ時間。
const BUSY_TIMEOUT: Duration = Duration::from_secs(10);

/// 主の DB は空のまま使わない (既定の `:memory:`)。`in_memory(true)` は付けない: ATTACH したファイルにも効き、
/// ファイルに何も書かれなくなる。
fn options() -> SqliteConnectOptions {
    SqliteConnectOptions::new()
        .foreign_keys(true)
        .busy_timeout(BUSY_TIMEOUT)
}

async fn attach(conn: &mut SqliteConnection, file: &str) -> sqlx::Result<()> {
    let file = file.replace('\'', "''");
    conn.execute(format!("ATTACH DATABASE '{file}' AS kotoyose").as_str())
        .await?;
    Ok(())
}

async fn migrate(conn: &mut SqliteConnection) -> sqlx::Result<()> {
    conn.execute("BEGIN IMMEDIATE").await?;
    let result = migrate_locked(conn).await;
    conn.execute(if result.is_ok() { "COMMIT" } else { "ROLLBACK" })
        .await?;
    result
}

async fn migrate_locked(conn: &mut SqliteConnection) -> sqlx::Result<()> {
    let version: i64 = sqlx::query_scalar("PRAGMA kotoyose.user_version")
        .fetch_one(&mut *conn)
        .await?;
    let done = usize::try_from(version).unwrap_or(usize::MAX);
    if done > MIGRATIONS.len() {
        return Err(sqlx::Error::Configuration(
            "the SQLite database was created by a newer Kotoyose".into(),
        ));
    }
    for sql in &MIGRATIONS[done..] {
        conn.execute(*sql).await?;
    }
    conn.execute(format!("PRAGMA kotoyose.user_version = {}", MIGRATIONS.len()).as_str())
        .await?;
    Ok(())
}

/// ファイルを開く。無ければ、自分だけが読める形で作る。
pub(crate) async fn open(path: &Path) -> Result<SqlitePool> {
    let file = path
        .to_str()
        .ok_or(StorageError::Invalid("SQLite path encoding"))?
        .to_owned();
    private_file(path, OpenOptions::new().append(true).create(true))?;
    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .after_connect(move |conn, _| {
            let file = file.clone();
            Box::pin(async move {
                attach(conn, &file).await?;
                conn.execute("PRAGMA kotoyose.journal_mode = WAL").await?;
                // WAL では NORMAL でも壊れない。電源断で直前の書き込みを失わないように FULL にする。
                conn.execute("PRAGMA kotoyose.synchronous = FULL").await?;
                Ok(())
            })
        })
        .connect_with(options())
        .await?;
    migrate(&mut *pool.acquire().await?).await?;
    Ok(pool)
}

/// 会話の本文が入るので、ほかの利用者に読ませない。`-wal` と `-shm` は SQLite が同じ権限で作る。
fn private_file(path: &Path, options: &mut OpenOptions) -> Result<File> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    Ok(options.open(path)?)
}

/// `{path}.lock` を、返したファイルを閉じるまで独占する。
pub(crate) fn lock(path: &Path) -> Result<File> {
    let mut name = path.as_os_str().to_owned();
    name.push(".lock");
    // Windows は、追記専用で開いたファイルのロックを断る (Wine は断らない)。
    let file = private_file(
        Path::new(&name),
        OpenOptions::new().read(true).write(true).create(true),
    )?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(StorageError::Invalid(
            "another Kotoyose is already using this SQLite database",
        )),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

pub(crate) async fn backup(pool: &SqlitePool, to: &Path) -> Result<()> {
    let file = to
        .to_str()
        .ok_or(StorageError::Invalid("SQLite path encoding"))?;
    // SQLite は、空のファイルへなら書き出せる。先に作るのは権限のため。
    private_file(to, OpenOptions::new().write(true).create_new(true))?;
    let written = sqlx::query("VACUUM kotoyose INTO $1")
        .bind(file)
        .execute(pool)
        .await;
    if written.is_err() {
        let _ = std::fs::remove_file(to);
    }
    written?;
    Ok(())
}

/// プロセスの中だけの DB。最初に使うときに作る。中身は接続に付くので、接続は 1 本で、閉じない。
pub(crate) fn in_memory() -> SqlitePool {
    SqlitePoolOptions::new()
        .max_connections(1)
        .idle_timeout(None)
        .max_lifetime(None)
        .after_connect(|conn, _| {
            Box::pin(async move {
                attach(conn, ":memory:").await?;
                migrate(conn).await
            })
        })
        .connect_lazy_with(options())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_file_keeps_its_rows_and_rejects_a_newer_version() {
        let dir = tempfile::tempdir().unwrap();
        // ATTACH の文字列に入るので、引用符を含む名前でも開けること。
        let path = dir.path().join("it's/kotoyose.db");
        let pool = open(&path).await.unwrap();
        pool.execute("INSERT INTO kotoyose.tags VALUES ('project', 'a', 'b')")
            .await
            .unwrap();
        pool.close().await;
        let pool = open(&path).await.unwrap();
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM kotoyose.tags")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(rows, 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        pool.execute("PRAGMA kotoyose.user_version = 999")
            .await
            .unwrap();
        pool.close().await;
        assert!(open(&path).await.is_err());
    }

    #[tokio::test]
    async fn a_database_has_one_user_and_can_be_backed_up_while_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kotoyose.db");
        let pool = crate::StoragePool::sqlite(&path).await.unwrap();
        assert!(crate::StoragePool::sqlite(&path).await.is_err());
        let copy = dir.path().join("backups/copy.db");
        pool.backup(&copy).await.unwrap();
        assert!(pool.backup(&copy).await.is_err(), "never overwrites");
        // 書き出したものは、そのまま開ける。
        crate::StoragePool::sqlite(&copy).await.unwrap();
        drop(pool);
        crate::StoragePool::sqlite(&path).await.unwrap();
    }

    #[tokio::test]
    async fn metadata_columns_follow_the_json_types() {
        let pool = in_memory();
        for (id, metadata, expected) in [
            (
                "a",
                r#"{"is_subagent":true,"side_of":"x"}"#,
                (true, None, true),
            ),
            (
                "b",
                r#"{"agent_origin":"subagent","import_by_tool":false}"#,
                (true, Some(false), false),
            ),
            (
                "c",
                r#"{"is_subagent":"true","import_by_tool":1,"side_of":3}"#,
                (false, None, false),
            ),
            ("d", "{}", (false, None, false)),
        ] {
            sqlx::query("INSERT INTO kotoyose.interactions(request_id,model,prompt,prompt_chars,status,metadata) VALUES($1,'m','p',1,'completed',$2)")
                .bind(id).bind(metadata).execute(&pool).await.unwrap();
            let row: (bool, Option<bool>, bool) = sqlx::query_as("SELECT is_subagent,import_by_tool,is_side FROM kotoyose.interactions WHERE request_id=$1")
                .bind(id).fetch_one(&pool).await.unwrap();
            assert_eq!(row, expected, "{metadata}");
        }
    }
}
