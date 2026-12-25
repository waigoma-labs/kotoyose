use crate::{
    StoragePool,
    error::{Result, StorageError},
    sql::sql,
};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
/// トークン本体とハッシュを含まない公開メタデータ。
pub struct ApiKeyMetadata {
    pub id: i64,
    pub name: String,
    pub caller: Option<String>,
    pub prefix: String,
    pub last4: String,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}
#[derive(Clone, sqlx::FromRow)]
struct StoredKey {
    #[sqlx(flatten)]
    metadata: ApiKeyMetadata,
    key_hash: String,
}
#[derive(Clone, Default)]
/// 認証ストア。永続化する値は SHA-256 ダイジェストのみ。
pub struct ApiKeyStore {
    pool: StoragePool,
}
impl ApiKeyStore {
    pub fn new(pool: impl Into<StoragePool>) -> Self {
        Self { pool: pool.into() }
    }
    /// 名前は空文字・重複不可。返却トークンの平文はこの発行時だけ取得できる。
    pub async fn create(
        &self,
        name: &str,
        client: Option<&str>,
    ) -> Result<(ApiKeyMetadata, String)> {
        if name.trim().is_empty() {
            return Err(StorageError::Invalid("empty key name"));
        }
        crate::nul::reject_nul(name)?;
        crate::nul::reject_nul_opt(client)?;
        let mut random = [0; 32];
        SystemRandom::new()
            .fill(&mut random)
            .map_err(|_| StorageError::Crypto)?;
        let token = format!("kys_{}", BASE64_URL_SAFE_NO_PAD.encode(random));
        let digest = hex::encode(Sha256::digest(token.as_bytes()));
        let prefix = &token[..8];
        let last4 = &token[token.len() - 4..];
        let metadata = sql(
            "INSERT INTO kotoyose.api_keys(name,caller,key_hash,prefix,last4,created_at)
             VALUES($1,$2,$3,$4,$5,$6) RETURNING *",
        )
        .bind(name)
        .bind(client)
        .bind(&digest)
        .bind(prefix)
        .bind(last4)
        .bind(Utc::now())
        .one(self.pool.db())
        .await?;
        Ok((metadata, token))
    }
    pub async fn list(&self) -> Result<Vec<ApiKeyMetadata>> {
        sql("SELECT * FROM kotoyose.api_keys ORDER BY id")
            .all(self.pool.db())
            .await
    }
    /// 未知・失効済みのキーは None。成功時には最終利用時刻を更新する。
    pub async fn authenticate(&self, token: &str) -> Result<Option<ApiKeyMetadata>> {
        if !token.starts_with("kys_") {
            return Ok(None);
        }
        let digest = hex::encode(Sha256::digest(token.as_bytes()));
        let row: Option<StoredKey> = sql("UPDATE kotoyose.api_keys SET last_used_at=$2
             WHERE key_hash=$1 AND revoked_at IS NULL RETURNING *")
        .bind(&digest)
        .bind(Utc::now())
        .optional(self.pool.db())
        .await?;
        Ok(row
            .filter(|row| bool::from(row.key_hash.as_bytes().ct_eq(digest.as_bytes())))
            .map(|row| row.metadata))
    }
    pub async fn revoke(&self, name: &str) -> Result<Option<ApiKeyMetadata>> {
        sql("UPDATE kotoyose.api_keys SET revoked_at=COALESCE(revoked_at,$2) WHERE name=$1 RETURNING *")
            .bind(name)
            .bind(Utc::now())
            .optional(self.pool.db())
            .await
    }
    /// 失効済みのキーだけを削除する。未失効・存在しない場合は false。
    pub async fn delete(&self, name: &str) -> Result<bool> {
        let deleted = sql("DELETE FROM kotoyose.api_keys WHERE name=$1 AND revoked_at IS NOT NULL")
            .bind(name)
            .execute(self.pool.db())
            .await?;
        Ok(deleted > 0)
    }
}
