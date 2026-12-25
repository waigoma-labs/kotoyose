//! どの DB に保存するかの選択。DB の中には置けないので、`storage.json` に持つ。
//!
//! 切り替えは次の起動で行う。移れなかったら元の保存先のまま起動し、理由を画面に出す
//! (間違った接続先を選んでも、設定の画面から直せる)。
use anyhow::Context;
use kotoyose_storage::{StoragePool, db::resolve_database_url_from_env};
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

/// 接続できるかを確かめる時間の上限。
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Choice {
    Sqlite,
    Postgres {
        /// None なら環境変数 (`DATABASE_URL` か `POSTGRES_*`) の接続先。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
}

/// 次の起動で行う切り替え。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Switch {
    pub to: Choice,
    /// 今のデータを写してから移る。
    pub copy: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// 画面で選んだ保存先。None なら、環境変数があれば PostgreSQL、無ければ SQLite。
    #[serde(skip_serializing_if = "Option::is_none")]
    current: Option<Choice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending: Option<Switch>,
    /// 前の切り替えに失敗した理由。
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// 動いている Host の保存先と、切り替えの予約。
pub struct StorageChoice {
    file: PathBuf,
    sqlite: PathBuf,
    current: Choice,
    saved: Mutex<Saved>,
}

/// 環境変数の接続先。空なら None。
pub(crate) fn env_url() -> anyhow::Result<Option<String>> {
    Ok(resolve_database_url_from_env()?)
}

fn sqlite_path() -> anyhow::Result<PathBuf> {
    if let Some(path) = std::env::var_os("KOTOYOSE_SQLITE_PATH").filter(|v| !v.is_empty()) {
        return Ok(path.into());
    }
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .context("HOME is not set; set KOTOYOSE_SQLITE_PATH to choose where to store data")?;
    Ok(PathBuf::from(home).join(".local/share/kotoyose/kotoyose.db"))
}

fn read(file: &Path) -> anyhow::Result<Saved> {
    match std::fs::read(file) {
        Ok(text) => {
            serde_json::from_slice(&text).with_context(|| format!("invalid {}", file.display()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Saved::default()),
        Err(error) => Err(error).with_context(|| format!("failed to read {}", file.display())),
    }
}

/// 接続先の URL にはパスワードが入るので、自分だけが読める形で置き換える。
fn write(file: &Path, saved: &Saved) -> anyhow::Result<()> {
    let folder = file.parent().context("storage settings path")?;
    std::fs::create_dir_all(folder)?;
    let mut next = tempfile::NamedTempFile::new_in(folder)?;
    next.write_all(&serde_json::to_vec_pretty(saved)?)?;
    next.as_file().sync_all()?;
    next.persist(file)?;
    Ok(())
}

async fn open(choice: &Choice, sqlite: &Path) -> anyhow::Result<StoragePool> {
    match choice {
        Choice::Sqlite => StoragePool::sqlite(sqlite)
            .await
            .with_context(|| format!("failed to open {}", sqlite.display())),
        Choice::Postgres { url } => {
            let url = match url {
                Some(url) => url.clone(),
                None => env_url()?.context("DATABASE_URL is not set")?,
            };
            Ok(StoragePool::connect(Some(&url)).await?)
        }
    }
}

/// 書き出し先。SQLite のファイルの隣の `backups` に、時刻を付けて置く。
pub(crate) fn backup_path(sqlite: &Path) -> PathBuf {
    let name = format!("kotoyose-{}.db", chrono::Utc::now().format("%Y%m%d-%H%M%S"));
    sqlite.with_file_name("backups").join(name)
}

async fn switch(from: &StoragePool, switch: &Switch, sqlite: &Path) -> anyhow::Result<StoragePool> {
    let next = tokio::time::timeout(CONNECT_TIMEOUT, open(&switch.to, sqlite))
        .await
        .context("the database did not answer in time")??;
    if switch.copy {
        // SQLite は、前に使っていた中身を書き出してから置き換えられる。
        let backup = (switch.to == Choice::Sqlite).then(|| backup_path(sqlite));
        let rows = next.copy_from(from, backup.as_deref()).await?;
        tracing::info!(rows, "copied the data to the new storage");
    }
    Ok(next)
}

/// 起動時に保存先を開く。`KOTOYOSE_STORAGE=memory` なら何も残さない (試すときと試験のため)。
pub async fn start() -> anyhow::Result<(StoragePool, Option<Arc<StorageChoice>>)> {
    match std::env::var("KOTOYOSE_STORAGE").as_deref() {
        Ok("memory") => return Ok((StoragePool::memory(), None)),
        Ok("") | Err(_) => {}
        Ok(_) => anyhow::bail!("KOTOYOSE_STORAGE accepts only \"memory\""),
    }
    let sqlite = sqlite_path()?;
    let default = match env_url()? {
        Some(_) => Choice::Postgres { url: None },
        None => Choice::Sqlite,
    };
    let (pool, choice) = start_with(sqlite, default).await?;
    Ok((pool, Some(Arc::new(choice))))
}

async fn start_with(
    sqlite: PathBuf,
    default: Choice,
) -> anyhow::Result<(StoragePool, StorageChoice)> {
    let file = sqlite.with_file_name("storage.json");
    let mut saved = read(&file)?;
    let mut current = saved.current.clone().unwrap_or(default);
    let mut pool = None;
    if let Some(pending) = saved.pending.take() {
        // 写さない切り替えは、元の保存先が壊れていても行える。
        let moved = match open(&current, &sqlite).await {
            Ok(from) => {
                let moved = switch(&from, &pending, &sqlite).await;
                pool = Some(from);
                moved
            }
            Err(error) if pending.copy => Err(error.context("the current storage did not open")),
            Err(_) => open(&pending.to, &sqlite).await,
        };
        match moved {
            Ok(next) => {
                pool = Some(next);
                current = pending.to;
                saved.current = Some(current.clone());
                saved.error = None;
            }
            Err(error) => {
                tracing::error!(error = %format!("{error:#}"), "switching the storage failed; keeping the current one");
                saved.error = Some(format!("{error:#}"));
            }
        }
        write(&file, &saved)?;
    }
    let pool = match pool {
        Some(pool) => pool,
        None => open(&current, &sqlite).await.with_context(|| {
            format!(
                "the storage did not open; its settings are in {}",
                file.display()
            )
        })?,
    };
    let choice = StorageChoice {
        file,
        sqlite,
        current,
        saved: Mutex::new(saved),
    };
    Ok((pool, choice))
}

impl StorageChoice {
    pub(crate) fn current(&self) -> &Choice {
        &self.current
    }

    pub(crate) fn sqlite_path(&self) -> &Path {
        &self.sqlite
    }

    pub(crate) fn pending(&self) -> Option<Switch> {
        self.saved.lock().unwrap().pending.clone()
    }

    pub(crate) fn last_error(&self) -> Option<String> {
        self.saved.lock().unwrap().error.clone()
    }

    /// 次の起動での切り替えを予約する。None なら予約を取り消す。
    pub(crate) fn plan(&self, pending: Option<Switch>) -> anyhow::Result<()> {
        let mut saved = self.saved.lock().unwrap();
        let next = Saved {
            pending,
            error: None,
            ..saved.clone()
        };
        write(&self.file, &next)?;
        *saved = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kotoyose_storage::StorageKind;

    fn unreachable() -> Choice {
        Choice::Postgres {
            url: Some("postgres://u:p@127.0.0.1:1/none".into()),
        }
    }

    #[tokio::test]
    async fn a_failed_switch_keeps_the_current_storage_and_reports_why() {
        let dir = tempfile::tempdir().unwrap();
        let sqlite = dir.path().join("kotoyose.db");
        let (pool, choice) = start_with(sqlite.clone(), Choice::Sqlite).await.unwrap();
        assert_eq!(pool.kind(), StorageKind::Sqlite);
        assert!(!choice.file.exists(), "the default is not written down");
        choice
            .plan(Some(Switch {
                to: unreachable(),
                copy: true,
            }))
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&choice.file)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "the URL holds a password");
        }
        drop((pool, choice));

        let (pool, choice) = start_with(sqlite.clone(), Choice::Sqlite).await.unwrap();
        assert_eq!(pool.kind(), StorageKind::Sqlite);
        assert_eq!(choice.pending(), None, "a failed switch is not repeated");
        assert!(choice.last_error().is_some());
        // 予約し直すか取り消すと、前の失敗は消える。
        choice.plan(None).unwrap();
        assert_eq!(choice.last_error(), None);
    }

    #[tokio::test]
    async fn a_saved_choice_wins_over_the_environment_and_can_leave_a_broken_storage() {
        let dir = tempfile::tempdir().unwrap();
        let sqlite = dir.path().join("kotoyose.db");
        let file = dir.path().join("storage.json");
        let saved = |copy| Saved {
            current: Some(unreachable()),
            pending: Some(Switch {
                to: Choice::Sqlite,
                copy,
            }),
            error: None,
        };
        write(&file, &saved(false)).unwrap();
        let (pool, choice) = start_with(sqlite.clone(), unreachable()).await.unwrap();
        assert_eq!(pool.kind(), StorageKind::Sqlite);
        drop((pool, choice));
        // 移った後は、環境変数があっても選んだ方を使う。
        let (pool, _choice) = start_with(sqlite, unreachable()).await.unwrap();
        assert_eq!(pool.kind(), StorageKind::Sqlite);
    }
}
