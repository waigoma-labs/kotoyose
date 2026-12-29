use crate::{
    StoragePool,
    error::{Result, StorageError},
    sql::sql,
};
use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use chrono::{DateTime, SubsecRound, Utc};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};
#[derive(Clone, Debug, Serialize, Deserialize)]
/// 値を含まない秘密情報の一覧要素。
pub struct SecretMetadata {
    pub name: String,
    pub purpose: Option<String>,
    pub version: u64,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub key_id: Option<String>,
    #[serde(default)]
    pub last4: Option<String>,
    #[serde(default = "default_true")]
    pub decryptable: bool,
}
fn default_true() -> bool {
    true
}

enum Backend {
    File(PathBuf),
    Database(StoragePool),
}

#[derive(Serialize, Deserialize)]
struct Secret {
    metadata: SecretMetadata,
    value: String,
}
#[derive(Serialize, Deserialize)]
struct Envelope {
    format: u32,
    nonce: String,
    ciphertext: String,
}
/// `kotoyose.secrets` の行のうち、暗号文を除いた部分。
#[derive(sqlx::FromRow)]
struct MetadataRow {
    name: String,
    purpose: String,
    version: i32,
    updated_at: DateTime<Utc>,
    key_id: String,
    last4: String,
}
const METADATA_COLUMNS: &str = "name,purpose,version,updated_at,key_id,last4";
#[derive(sqlx::FromRow)]
struct CipherRow {
    ciphertext: Vec<u8>,
    nonce: Vec<u8>,
    key_id: String,
    version: i32,
}
/// ファイル全体または DB の行を AES-256-GCM で保護する。鍵や平文の Debug 出力は提供しない。
pub struct SecretStore {
    backend: Backend,
    key: [u8; 32],
    lock: Mutex<()>,
}
impl SecretStore {
    pub fn new(path: impl Into<PathBuf>, key: [u8; 32]) -> Self {
        Self {
            backend: Backend::File(path.into()),
            key,
            lock: Mutex::new(()),
        }
    }
    /// 32 bytes の鍵を標準 Base64 または 64 桁の hex から読み取る。
    pub fn from_encoded_key(path: impl Into<PathBuf>, encoded: &str) -> Result<Self> {
        let encoded = encoded.trim();
        let bytes = if encoded.len() == 64 {
            hex::decode(encoded).map_err(|_| StorageError::Invalid("master key encoding"))?
        } else {
            BASE64_STANDARD
                .decode(encoded)
                .map_err(|_| StorageError::Invalid("master key encoding"))?
        };
        Ok(Self::new(
            path,
            bytes
                .try_into()
                .map_err(|_| StorageError::Invalid("master key length"))?,
        ))
    }
    /// 指定環境変数を優先し、未設定なら鍵ファイルを読む。鍵の自動生成は行わない。
    pub fn from_env_or_file(
        path: impl Into<PathBuf>,
        variable: &str,
        key_file: &Path,
    ) -> Result<Self> {
        let encoded = match std::env::var(variable) {
            Ok(v) if !v.is_empty() => v,
            Ok(_) | Err(std::env::VarError::NotPresent) => {
                let raw = std::fs::read(key_file)?;
                if let Ok(key) = <[u8; 32]>::try_from(raw.as_slice()) {
                    return Ok(Self::new(path, key));
                }
                String::from_utf8(raw).map_err(|_| StorageError::Invalid("master key encoding"))?
            }
            Err(_) => return Err(StorageError::Invalid("master key encoding")),
        };
        Self::from_encoded_key(path, &encoded)
    }
    fn path(&self) -> Result<&Path> {
        match &self.backend {
            Backend::File(path) => Ok(path),
            Backend::Database(_) => Err(StorageError::Invalid(
                "database secrets require async methods",
            )),
        }
    }
    fn file_lock(&self) -> Result<std::fs::File> {
        let mut path = self.path()?.as_os_str().to_owned();
        path.push(".lock");
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(PathBuf::from(path))?;
        file.lock()?;
        Ok(file)
    }
    fn read(&self) -> Result<BTreeMap<String, Secret>> {
        let bytes = match std::fs::read(self.path()?) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => return Err(e.into()),
        };
        let envelope: Envelope = serde_json::from_slice(&bytes)?;
        if envelope.format != 1 {
            return Err(StorageError::Invalid("secret file version"));
        }
        let nonce = BASE64_STANDARD
            .decode(envelope.nonce)
            .map_err(|_| StorageError::Crypto)?;
        if nonce.len() != 12 {
            return Err(StorageError::Crypto);
        }
        let ciphertext = BASE64_STANDARD
            .decode(envelope.ciphertext)
            .map_err(|_| StorageError::Crypto)?;
        let cipher = Aes256Gcm::new_from_slice(&self.key).map_err(|_| StorageError::Crypto)?;
        let plaintext = cipher
            .decrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &ciphertext,
                    aad: b"kotoyose-secrets-v1",
                },
            )
            .map_err(|_| StorageError::Crypto)?;
        Ok(serde_json::from_slice(&plaintext)?)
    }
    fn write(&self, secrets: &BTreeMap<String, Secret>) -> Result<()> {
        let mut nonce = [0; 12];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| StorageError::Crypto)?;
        let cipher = Aes256Gcm::new_from_slice(&self.key).map_err(|_| StorageError::Crypto)?;
        let plaintext = serde_json::to_vec(secrets)?;
        let ciphertext = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &plaintext,
                    aad: b"kotoyose-secrets-v1",
                },
            )
            .map_err(|_| StorageError::Crypto)?;
        let parent = self
            .path()?
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let temporary = parent.join(format!(".kotoyose-secrets-{}", uuid::Uuid::new_v4()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let result = (|| {
            let mut file = options.open(&temporary)?;
            file.write_all(&serde_json::to_vec(&Envelope {
                format: 1,
                nonce: BASE64_STANDARD.encode(nonce),
                ciphertext: BASE64_STANDARD.encode(ciphertext),
            })?)?;
            file.sync_all()?;
            std::fs::rename(&temporary, self.path()?)?;
            // Windows では、フォルダをファイルとして開けない。
            #[cfg(unix)]
            std::fs::File::open(parent)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(temporary);
        }
        result
    }
    /// 更新ごとに version を増加し、同一ディレクトリ内の一時ファイルから原子的に置換する。
    pub fn set(&self, name: &str, value: &str, purpose: Option<&str>) -> Result<SecretMetadata> {
        if name.trim().is_empty() {
            return Err(StorageError::Invalid("empty secret name"));
        }
        crate::nul::reject_nul(name)?;
        crate::nul::reject_nul_opt(purpose)?;
        let _guard = self.lock.lock().map_err(|_| StorageError::Lock)?;
        let _file_guard = self.file_lock()?;
        let mut secrets = self.read()?;
        let version = secrets.get(name).map_or(Ok(1), |s| {
            s.metadata
                .version
                .checked_add(1)
                .ok_or(StorageError::Invalid("secret version overflow"))
        })?;
        let metadata = SecretMetadata {
            name: name.into(),
            purpose: purpose.map(str::to_owned),
            version,
            updated_at: Utc::now(),
            key_id: Some(self.key_id()),
            last4: Some(last4(value)),
            decryptable: true,
        };
        secrets.insert(
            name.into(),
            Secret {
                metadata: metadata.clone(),
                value: value.into(),
            },
        );
        self.write(&secrets)?;
        Ok(metadata)
    }
    /// 存在しなければ None。鍵の不一致・改ざん・不正な形式はエラーにする。
    pub fn get(&self, name: &str) -> Result<Option<String>> {
        let _guard = self.lock.lock().map_err(|_| StorageError::Lock)?;
        let _file_guard = self.file_lock()?;
        Ok(self.read()?.remove(name).map(|s| s.value))
    }
    pub fn delete(&self, name: &str) -> Result<bool> {
        let _guard = self.lock.lock().map_err(|_| StorageError::Lock)?;
        let _file_guard = self.file_lock()?;
        let mut secrets = self.read()?;
        let found = secrets.remove(name).is_some();
        if found {
            self.write(&secrets)?;
        }
        Ok(found)
    }
    /// 暗号化ファイルを検証し、秘密値を含まないメタデータだけを返す。
    pub fn list_metadata(&self) -> Result<Vec<SecretMetadata>> {
        let _guard = self.lock.lock().map_err(|_| StorageError::Lock)?;
        let _file_guard = self.file_lock()?;
        Ok(self
            .read()?
            .into_values()
            .map(|mut s| {
                s.metadata.last4 = Some(last4(&s.value));
                s.metadata.decryptable = true;
                s.metadata
            })
            .collect())
    }
}

/// PostgreSQL の表を、無ければ作る。
pub(crate) async fn create_table(pool: &sqlx::PgPool) -> Result<()> {
    sqlx::raw_sql(
        "CREATE SCHEMA IF NOT EXISTS kotoyose;
        CREATE TABLE IF NOT EXISTS kotoyose.secrets (
        name TEXT PRIMARY KEY, purpose TEXT NOT NULL, ciphertext BYTEA NOT NULL,
        nonce BYTEA NOT NULL, key_id TEXT NOT NULL, last4 TEXT NOT NULL,
        created_at TIMESTAMPTZ NOT NULL, updated_at TIMESTAMPTZ NOT NULL,
        updated_by TEXT NULL, version INTEGER NOT NULL)",
    )
    .execute(pool)
    .await?;
    Ok(())
}

fn last4(value: &str) -> String {
    let chars: Vec<_> = value.chars().collect();
    if chars.len() < 4 {
        String::new()
    } else {
        chars[chars.len() - 4..].iter().collect()
    }
}

impl SecretStore {
    /// v1 の行単位暗号化形式を扱う DB ストアを作成する。
    pub fn new_database(pool: impl Into<StoragePool>, key: [u8; 32]) -> Self {
        Self {
            backend: Backend::Database(pool.into()),
            key,
            lock: Mutex::new(()),
        }
    }
    /// 同じマスター鍵で DB へ切り替える。
    pub fn with_database(self, pool: impl Into<StoragePool>) -> Self {
        Self::new_database(pool, self.key)
    }
    /// マスター鍵の SHA-256 の先頭 8 桁 (小文字 hex) を返す。
    pub fn key_id(&self) -> String {
        hex::encode(Sha256::digest(self.key))[..8].to_owned()
    }
    /// PostgreSQL の v1 テーブルを作成する。SQLite は開くときに作るので、ほかでは何もしない。
    pub async fn ensure_schema(&self) -> Result<()> {
        if let Backend::Database(pool) = &self.backend
            && let Some(pool) = pool.postgres()
        {
            create_table(pool).await?;
        }
        Ok(())
    }
    /// 行の暗号化に使う追加データ。名前・版・鍵のどれかが入れ替わると復号に失敗する。
    fn row_aad(&self, name: &str, version: i32) -> String {
        format!("{name}|{version}|{}", self.key_id())
    }
    fn encrypt_row(&self, name: &str, version: i32, value: &str) -> Result<(Vec<u8>, [u8; 12])> {
        let mut nonce = [0; 12];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| StorageError::Crypto)?;
        let ciphertext = Aes256Gcm::new_from_slice(&self.key)
            .map_err(|_| StorageError::Crypto)?
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: value.as_bytes(),
                    aad: self.row_aad(name, version).as_bytes(),
                },
            )
            .map_err(|_| StorageError::Crypto)?;
        Ok((ciphertext, nonce))
    }
    /// 秘密値を復号する。鍵の不一致や改ざんはエラーにする。
    pub async fn get_async(&self, name: &str) -> Result<Option<String>> {
        let Backend::Database(pool) = &self.backend else {
            return self.get(name);
        };
        let row: Option<CipherRow> =
            sql("SELECT ciphertext, nonce, key_id, version FROM kotoyose.secrets WHERE name=$1")
                .bind(name)
                .optional(pool.db())
                .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        if row.key_id != self.key_id() || row.nonce.len() != 12 {
            return Err(StorageError::Crypto);
        }
        let plaintext = Aes256Gcm::new_from_slice(&self.key)
            .map_err(|_| StorageError::Crypto)?
            .decrypt(
                Nonce::from_slice(&row.nonce),
                Payload {
                    msg: &row.ciphertext,
                    aad: self.row_aad(name, row.version).as_bytes(),
                },
            )
            .map_err(|_| StorageError::Crypto)?;
        Ok(Some(
            String::from_utf8(plaintext).map_err(|_| StorageError::Crypto)?,
        ))
    }
    /// 更新を直列化し、v1 AAD に含める version と保存する version を一致させる。
    pub async fn set_async(
        &self,
        name: &str,
        value: &str,
        purpose: Option<&str>,
    ) -> Result<SecretMetadata> {
        let Backend::Database(pool) = &self.backend else {
            return self.set(name, value, purpose);
        };
        if name.trim().is_empty() {
            return Err(StorageError::Invalid("empty secret name"));
        }
        crate::nul::reject_nul(name)?;
        crate::nul::reject_nul_opt(purpose)?;
        let mut tx = pool.begin().await?;
        // 存在しない行への同時 INSERT も保護するため、行ロックではなく名前単位のロックを使う。
        tx.lock(name).await?;
        let previous: Option<(i32,)> =
            sql("SELECT version FROM kotoyose.secrets WHERE name=$1 FOR UPDATE")
                .bind(name)
                .optional(&mut tx)
                .await?;
        let version = previous
            .map_or(0, |(version,)| version)
            .checked_add(1)
            .ok_or(StorageError::Invalid("secret version overflow"))?;
        let (ciphertext, nonce) = self.encrypt_row(name, version, value)?;
        let row: MetadataRow = sql(format!(
            "INSERT INTO kotoyose.secrets
                 (name,purpose,ciphertext,nonce,key_id,last4,created_at,updated_at,version)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$7,$8) ON CONFLICT (name) DO UPDATE SET
                 purpose=EXCLUDED.purpose,ciphertext=EXCLUDED.ciphertext,nonce=EXCLUDED.nonce,
                 key_id=EXCLUDED.key_id,last4=EXCLUDED.last4,updated_at=EXCLUDED.updated_at,
                 version=EXCLUDED.version
             RETURNING {METADATA_COLUMNS}"
        ))
        .bind(name)
        .bind(purpose.unwrap_or(""))
        .bind(ciphertext)
        .bind(nonce.as_slice())
        .bind(self.key_id())
        .bind(last4(value))
        .bind(Utc::now().trunc_subsecs(6))
        .bind(version)
        .one(&mut tx)
        .await?;
        let metadata = self.row_metadata(row)?;
        tx.commit().await?;
        Ok(metadata)
    }
    /// 同名の秘密値がない場合だけ作成する。競合時は既存値を変更せず None。
    pub async fn create_async(
        &self,
        name: &str,
        value: &str,
        purpose: Option<&str>,
    ) -> Result<Option<SecretMetadata>> {
        if name.trim().is_empty() {
            return Err(StorageError::Invalid("empty secret name"));
        }
        crate::nul::reject_nul(name)?;
        crate::nul::reject_nul_opt(purpose)?;
        let Backend::Database(pool) = &self.backend else {
            let _guard = self.lock.lock().map_err(|_| StorageError::Lock)?;
            let _file_guard = self.file_lock()?;
            let mut secrets = self.read()?;
            if secrets.contains_key(name) {
                return Ok(None);
            }
            let metadata = SecretMetadata {
                name: name.into(),
                purpose: purpose.map(str::to_owned),
                version: 1,
                updated_at: Utc::now(),
                key_id: Some(self.key_id()),
                last4: Some(last4(value)),
                decryptable: true,
            };
            secrets.insert(
                name.into(),
                Secret {
                    metadata: metadata.clone(),
                    value: value.into(),
                },
            );
            self.write(&secrets)?;
            return Ok(Some(metadata));
        };
        let (ciphertext, nonce) = self.encrypt_row(name, 1, value)?;
        let row: Option<MetadataRow> = sql(format!(
            "INSERT INTO kotoyose.secrets
                 (name,purpose,ciphertext,nonce,key_id,last4,created_at,updated_at,version)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$7,1) ON CONFLICT (name) DO NOTHING
             RETURNING {METADATA_COLUMNS}"
        ))
        .bind(name)
        .bind(purpose.unwrap_or(""))
        .bind(ciphertext)
        .bind(nonce.as_slice())
        .bind(self.key_id())
        .bind(last4(value))
        .bind(Utc::now().trunc_subsecs(6))
        .optional(pool.db())
        .await?;
        row.map(|row| self.row_metadata(row)).transpose()
    }

    /// 作成時のメタデータが現在も一致する行だけをロールバックする。他の更新は消さない。
    pub async fn delete_created_async(&self, created: &SecretMetadata) -> Result<bool> {
        let Backend::Database(pool) = &self.backend else {
            let _guard = self.lock.lock().map_err(|_| StorageError::Lock)?;
            let _file_guard = self.file_lock()?;
            let mut secrets = self.read()?;
            let matches = secrets.get(&created.name).is_some_and(|s| {
                s.metadata.version == created.version
                    && s.metadata.updated_at == created.updated_at
                    && s.metadata.key_id == created.key_id
            });
            if matches {
                secrets.remove(&created.name);
                self.write(&secrets)?;
            }
            return Ok(matches);
        };
        let version =
            i32::try_from(created.version).map_err(|_| StorageError::Invalid("secret version"))?;
        let deleted = sql("DELETE FROM kotoyose.secrets
             WHERE name=$1 AND version=$2 AND updated_at=$3 AND key_id=$4")
        .bind(&created.name)
        .bind(version)
        .bind(created.updated_at)
        .bind(&created.key_id)
        .execute(pool.db())
        .await?;
        Ok(deleted > 0)
    }

    /// 秘密値を削除し、存在していたかを返す。
    pub async fn delete_async(&self, name: &str) -> Result<bool> {
        let Backend::Database(pool) = &self.backend else {
            return self.delete(name);
        };
        let deleted = sql("DELETE FROM kotoyose.secrets WHERE name=$1")
            .bind(name)
            .execute(pool.db())
            .await?;
        Ok(deleted > 0)
    }
    /// 復号せず全行を列挙する。異なる鍵の行は decryptable=false とする。
    pub async fn list_metadata_async(&self) -> Result<Vec<SecretMetadata>> {
        let Backend::Database(pool) = &self.backend else {
            return self.list_metadata();
        };
        let rows: Vec<MetadataRow> = sql(format!(
            "SELECT {METADATA_COLUMNS} FROM kotoyose.secrets ORDER BY name"
        ))
        .all(pool.db())
        .await?;
        rows.into_iter().map(|row| self.row_metadata(row)).collect()
    }
    fn row_metadata(&self, row: MetadataRow) -> Result<SecretMetadata> {
        Ok(SecretMetadata {
            name: row.name,
            purpose: Some(row.purpose),
            version: u64::try_from(row.version)
                .map_err(|_| StorageError::Invalid("secret version"))?,
            updated_at: row.updated_at,
            decryptable: row.key_id == self.key_id(),
            key_id: Some(row.key_id),
            last4: Some(row.last4),
        })
    }
}

#[cfg(test)]
mod create_tests {
    use super::*;
    #[tokio::test]
    async fn sqlite_rows_encrypt_update_and_roll_back() {
        let pool = StoragePool::memory();
        let store = SecretStore::new_database(pool.clone(), [7; 32]);
        let created = store
            .create_async("n", "first", None)
            .await
            .unwrap()
            .unwrap();
        assert!(store.create_async("n", "x", None).await.unwrap().is_none());
        let updated = store.set_async("n", "second", Some("api")).await.unwrap();
        assert_eq!((created.version, updated.version), (1, 2));
        assert!(!store.delete_created_async(&created).await.unwrap());
        assert_eq!(
            store.get_async("n").await.unwrap().as_deref(),
            Some("second")
        );
        let other = SecretStore::new_database(pool, [8; 32]);
        assert!(!other.list_metadata_async().await.unwrap()[0].decryptable);
        assert!(other.get_async("n").await.is_err());
        assert!(store.delete_created_async(&updated).await.unwrap());
        assert!(!store.delete_async("n").await.unwrap());
    }
    #[tokio::test]
    async fn create_only_and_rollback_preserve_foreign_updates() {
        let dir = tempfile::tempdir().unwrap();
        let store = SecretStore::new(dir.path().join("secrets"), [7; 32]);
        let created = store
            .create_async("name", "ours", None)
            .await
            .unwrap()
            .unwrap();
        assert!(
            store
                .create_async("name", "other", None)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(store.get("name").unwrap().as_deref(), Some("ours"));
        store.set("name", "foreign", None).unwrap();
        assert!(!store.delete_created_async(&created).await.unwrap());
        assert_eq!(store.get("name").unwrap().as_deref(), Some("foreign"));
        let created = store
            .create_async("new", "ours", None)
            .await
            .unwrap()
            .unwrap();
        assert!(store.delete_created_async(&created).await.unwrap());
        assert!(store.get("new").unwrap().is_none());
    }

    #[tokio::test]
    async fn concurrent_file_stores_have_one_creator() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                let store = SecretStore::new(&path, [7; 32]);
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    tokio::runtime::Builder::new_current_thread()
                        .build()
                        .unwrap()
                        .block_on(store.create_async("shared", "value", None))
                        .unwrap()
                        .is_some()
                })
            })
            .collect();
        assert_eq!(
            tasks
                .into_iter()
                .map(|t| usize::from(t.join().unwrap()))
                .sum::<usize>(),
            1
        );
    }
}
