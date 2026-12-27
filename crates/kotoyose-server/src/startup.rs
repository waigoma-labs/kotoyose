//! 手で用意したファイルが無くても使い始められるようにする、起動時の既定。
use anyhow::Context;
use base64::{Engine, prelude::BASE64_STANDARD};
use kotoyose_runtime::home;
use kotoyose_storage::{SecretStore, StorageKind, StoragePool};
use std::{
    ffi::OsString,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

/// 設定ファイルの場所。`explicit` (`KOTOYOSE_CONFIG`)、作業フォルダの `config.yml`、
/// `~/.config/kotoyose/config.yml` (Windows では状態と同じフォルダの `config.yml`) の順に選ぶ。最後の場所にファイルが無いときは、画面で最初に保存したときに作る。
pub fn config_path(
    explicit: Option<OsString>,
    working: &Path,
    config_home: Option<OsString>,
) -> PathBuf {
    let default = if cfg!(windows) {
        home::state_dir()
    } else {
        home::user_home().map(|home| home.join(".config/kotoyose"))
    };
    config_path_in(explicit, working, config_home, default)
}

/// `default` は、XDG の指定が無いときに `config.yml` を置くフォルダ。
fn config_path_in(
    explicit: Option<OsString>,
    working: &Path,
    config_home: Option<OsString>,
    default: Option<PathBuf>,
) -> PathBuf {
    if let Some(path) = explicit.filter(|value| !value.is_empty()) {
        return PathBuf::from(path);
    }
    let local = working.join("config.yml");
    if local.exists() {
        return local;
    }
    config_home
        .map(PathBuf::from)
        // XDG の決まりで、相対パスは無かったものとして扱う。
        .filter(|path| path.is_absolute())
        .map(|config| config.join("kotoyose"))
        .or(default)
        .map_or(local, |folder| folder.join("config.yml"))
}

/// 鍵がまだ無い Host で、鍵を作って秘密の保存を使えるようにする。
///
/// 前の鍵で暗号化した秘密が残っているときは作らない (鍵を無くしたことが分からなくなるため)。
pub async fn create_secrets(
    pool: &StoragePool,
    key_file: &Path,
    legacy: &Path,
) -> anyhow::Result<Option<SecretStore>> {
    if pool.kind() == StorageKind::Memory || legacy.exists() {
        return Ok(None);
    }
    let mut key = [0_u8; 32];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut key)
        .map_err(|_| anyhow::anyhow!("could not generate a master key"))?;
    let store = SecretStore::new_database(pool.clone(), key);
    store.ensure_schema().await?;
    if !store.list_metadata_async().await?.is_empty() {
        tracing::warn!(
            "secrets are stored, but their master key is missing; restore {}",
            key_file.display()
        );
        return Ok(None);
    }
    write_new(key_file, BASE64_STANDARD.encode(key).as_bytes())
        .with_context(|| format!("could not create {}", key_file.display()))?;
    tracing::info!(path = %key_file.display(), "created the master key for secrets");
    Ok(Some(store))
}

/// 本人だけが読めるファイルを、書き切ってから置く。既にあれば失敗する。
fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or(ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_config_is_looked_up_from_the_most_explicit_place() {
        let dir = tempfile::tempdir().unwrap();
        let working = dir.path();
        let some = |value: &str| Some(OsString::from(value));
        let find = |explicit, xdg| {
            config_path_in(
                explicit,
                working,
                xdg,
                Some("/srv/user/.config/kotoyose".into()),
            )
        };

        let default = PathBuf::from("/srv/user/.config/kotoyose/config.yml");
        assert_eq!(find(None, None), default);
        assert_eq!(find(some(""), some("relative")), default);
        assert_eq!(
            find(None, some("/srv/xdg")),
            PathBuf::from("/srv/xdg/kotoyose/config.yml")
        );
        std::fs::write(working.join("config.yml"), "version: 2").unwrap();
        assert_eq!(find(None, None), working.join("config.yml"));
        assert_eq!(
            find(some("/srv/own.yml"), None),
            PathBuf::from("/srv/own.yml")
        );
    }

    #[tokio::test]
    async fn a_master_key_is_created_once_and_never_replaces_a_lost_one() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("state/master.key");
        let legacy = dir.path().join("secrets.json");
        let pool = StoragePool::sqlite(&dir.path().join("test.db"))
            .await
            .unwrap();

        let store = create_secrets(&pool, &key, &legacy).await.unwrap().unwrap();
        store.set_async("token", "value", None).await.unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&key).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // 次の起動は、同じ鍵ファイルから読む。
        let reopened = SecretStore::from_env_or_file("unused", "KOTOYOSE_TEST_NO_KEY", &key)
            .unwrap()
            .with_database(pool.clone());
        assert_eq!(
            reopened.get_async("token").await.unwrap().as_deref(),
            Some("value")
        );

        std::fs::remove_file(&key).unwrap();
        assert!(
            create_secrets(&pool, &key, &legacy)
                .await
                .unwrap()
                .is_none()
        );
        assert!(!key.exists());
    }

    #[tokio::test]
    async fn no_key_is_created_beside_a_secrets_file_or_for_memory() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("master.key");
        let legacy = dir.path().join("secrets.json");
        let memory = StoragePool::memory();
        assert!(
            create_secrets(&memory, &key, &legacy)
                .await
                .unwrap()
                .is_none()
        );
        std::fs::write(&legacy, "{}").unwrap();
        let pool = StoragePool::sqlite(&dir.path().join("test.db"))
            .await
            .unwrap();
        assert!(
            create_secrets(&pool, &key, &legacy)
                .await
                .unwrap()
                .is_none()
        );
        assert!(!key.exists());
    }
}
