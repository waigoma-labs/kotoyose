//! Web Push の購読 (`push_subscriptions`)。端末ごとに 1 件で、上限は `PUSH_SUBSCRIPTIONS_MAX`。
//!
//! endpoint と鍵はその端末へ送るための秘密なので、API には返さない。

use crate::StoragePool;
use crate::error::{Result, StorageError};
use crate::nul::reject_nul;
use chrono::{DateTime, SubsecRound, Utc};
use std::sync::{Arc, Mutex};

pub const PUSH_SUBSCRIPTIONS_MAX: usize = 20;

#[derive(Clone, sqlx::FromRow)]
pub struct PushSubscription {
    pub id: String,
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    /// 端末の表示名。
    pub device: String,
    pub created_at: DateTime<Utc>,
    /// 最後に push サービスが受け付けた時刻。
    pub last_success_at: Option<DateTime<Utc>>,
}

pub struct NewPushSubscription {
    pub id: String,
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    pub device: String,
}

const COLUMNS: &str = "id,endpoint,p256dh,auth,device,created_at,last_success_at";

#[derive(Clone, Default)]
/// clone 間でメモリ状態を共有する。
pub struct PushSubscriptionStore {
    pool: StoragePool,
    /// 登録の古い順。
    memory: Arc<Mutex<Vec<PushSubscription>>>,
}

impl PushSubscriptionStore {
    pub fn new(pool: impl Into<StoragePool>) -> Self {
        Self {
            pool: pool.into(),
            memory: Arc::default(),
        }
    }

    fn memory(&self) -> Result<std::sync::MutexGuard<'_, Vec<PushSubscription>>> {
        self.memory.lock().map_err(|_| StorageError::Lock)
    }

    /// 全件。登録の古い順。
    pub async fn list(&self) -> Result<Vec<PushSubscription>> {
        if let Some(pool) = self.pool.postgres() {
            return Ok(sqlx::query_as(&format!(
                "SELECT {COLUMNS} FROM kotoyose.push_subscriptions ORDER BY created_at, id"
            ))
            .fetch_all(pool)
            .await?);
        }
        Ok(self.memory()?.clone())
    }

    pub async fn get(&self, id: &str) -> Result<Option<PushSubscription>> {
        reject_nul(id)?;
        if let Some(pool) = self.pool.postgres() {
            return Ok(sqlx::query_as(&format!(
                "SELECT {COLUMNS} FROM kotoyose.push_subscriptions WHERE id=$1"
            ))
            .bind(id)
            .fetch_optional(pool)
            .await?);
        }
        Ok(self.memory()?.iter().find(|row| row.id == id).cloned())
    }

    pub async fn count(&self) -> Result<usize> {
        if let Some(pool) = self.pool.postgres() {
            let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM kotoyose.push_subscriptions")
                .fetch_one(pool)
                .await?;
            return Ok(count as usize);
        }
        Ok(self.memory()?.len())
    }

    /// 登録する。同じ `id` は鍵と表示名を上書きする。新しい端末で上限を超えるなら None。
    pub async fn register(&self, new: NewPushSubscription) -> Result<Option<PushSubscription>> {
        for value in [&new.id, &new.endpoint, &new.p256dh, &new.auth, &new.device] {
            reject_nul(value)?;
        }
        // PostgreSQL の timestamptz の精度に揃える。
        let now = Utc::now().trunc_subsecs(6);
        if let Some(pool) = self.pool.postgres() {
            let mut tx = pool.begin().await?;
            // 同時の登録が上限を超えないように、件数の確認と追加を直列にする。
            sqlx::query(
                "SELECT pg_advisory_xact_lock(hashtextextended('kotoyose.push_subscriptions', 0))",
            )
            .execute(&mut *tx)
            .await?;
            let others: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM kotoyose.push_subscriptions WHERE id<>$1")
                    .bind(&new.id)
                    .fetch_one(&mut *tx)
                    .await?;
            let known: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM kotoyose.push_subscriptions WHERE id=$1)",
            )
            .bind(&new.id)
            .fetch_one(&mut *tx)
            .await?;
            if !known && others as usize >= PUSH_SUBSCRIPTIONS_MAX {
                return Ok(None);
            }
            let row = sqlx::query_as(&format!(
                "INSERT INTO kotoyose.push_subscriptions (id,endpoint,p256dh,auth,device,created_at)
                 VALUES ($1,$2,$3,$4,$5,$6)
                 ON CONFLICT (id) DO UPDATE SET p256dh=EXCLUDED.p256dh, auth=EXCLUDED.auth,
                     device=EXCLUDED.device
                 RETURNING {COLUMNS}"
            ))
            .bind(&new.id)
            .bind(&new.endpoint)
            .bind(&new.p256dh)
            .bind(&new.auth)
            .bind(&new.device)
            .bind(now)
            .fetch_one(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(Some(row));
        }
        let mut memory = self.memory()?;
        if let Some(row) = memory.iter_mut().find(|row| row.id == new.id) {
            row.p256dh = new.p256dh;
            row.auth = new.auth;
            row.device = new.device;
            return Ok(Some(row.clone()));
        }
        if memory.len() >= PUSH_SUBSCRIPTIONS_MAX {
            return Ok(None);
        }
        let row = PushSubscription {
            id: new.id,
            endpoint: new.endpoint,
            p256dh: new.p256dh,
            auth: new.auth,
            device: new.device,
            created_at: now,
            last_success_at: None,
        };
        memory.push(row.clone());
        Ok(Some(row))
    }

    /// 削除し、存在していたかを返す。
    pub async fn delete(&self, id: &str) -> Result<bool> {
        reject_nul(id)?;
        if let Some(pool) = self.pool.postgres() {
            return Ok(
                sqlx::query("DELETE FROM kotoyose.push_subscriptions WHERE id=$1")
                    .bind(id)
                    .execute(pool)
                    .await?
                    .rows_affected()
                    > 0,
            );
        }
        let mut memory = self.memory()?;
        let before = memory.len();
        memory.retain(|row| row.id != id);
        Ok(memory.len() != before)
    }

    pub async fn mark_success(&self, id: &str) -> Result<()> {
        let now = Utc::now().trunc_subsecs(6);
        if let Some(pool) = self.pool.postgres() {
            sqlx::query("UPDATE kotoyose.push_subscriptions SET last_success_at=$2 WHERE id=$1")
                .bind(id)
                .bind(now)
                .execute(pool)
                .await?;
            return Ok(());
        }
        if let Some(row) = self.memory()?.iter_mut().find(|row| row.id == id) {
            row.last_success_at = Some(now);
        }
        Ok(())
    }
}
