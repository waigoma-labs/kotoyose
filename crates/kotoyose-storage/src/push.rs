//! Web Push の購読 (`push_subscriptions`)。端末ごとに 1 件で、上限は `PUSH_SUBSCRIPTIONS_MAX`。
//!
//! endpoint と鍵はその端末へ送るための秘密なので、API には返さない。

use crate::StoragePool;
use crate::error::Result;
use crate::nul::reject_nul;
use crate::sql::sql;
use chrono::{DateTime, SubsecRound, Utc};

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
pub struct PushSubscriptionStore {
    pool: StoragePool,
}

impl PushSubscriptionStore {
    pub fn new(pool: impl Into<StoragePool>) -> Self {
        Self { pool: pool.into() }
    }

    /// 全件。登録の古い順。
    pub async fn list(&self) -> Result<Vec<PushSubscription>> {
        sql(format!(
            "SELECT {COLUMNS} FROM kotoyose.push_subscriptions ORDER BY created_at, id"
        ))
        .all(self.pool.db())
        .await
    }

    pub async fn get(&self, id: &str) -> Result<Option<PushSubscription>> {
        reject_nul(id)?;
        sql(format!(
            "SELECT {COLUMNS} FROM kotoyose.push_subscriptions WHERE id=$1"
        ))
        .bind(id)
        .optional(self.pool.db())
        .await
    }

    pub async fn count(&self) -> Result<usize> {
        let (count,): (i64,) = sql("SELECT COUNT(*) FROM kotoyose.push_subscriptions")
            .one(self.pool.db())
            .await?;
        Ok(count as usize)
    }

    /// 登録する。同じ `id` は鍵と表示名を上書きする。新しい端末で上限を超えるなら None。
    pub async fn register(&self, new: NewPushSubscription) -> Result<Option<PushSubscription>> {
        for value in [&new.id, &new.endpoint, &new.p256dh, &new.auth, &new.device] {
            reject_nul(value)?;
        }
        let mut tx = self.pool.begin().await?;
        // 同時の登録が上限を超えないように、件数の確認と追加を直列にする。
        tx.lock("kotoyose.push_subscriptions").await?;
        let ids: Vec<(String,)> = sql("SELECT id FROM kotoyose.push_subscriptions")
            .all(&mut tx)
            .await?;
        let known = ids.iter().any(|(id,)| *id == new.id);
        if !known && ids.len() >= PUSH_SUBSCRIPTIONS_MAX {
            return Ok(None);
        }
        let row = sql(format!(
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
        // PostgreSQL の timestamptz の精度に揃える。
        .bind(Utc::now().trunc_subsecs(6))
        .one(&mut tx)
        .await?;
        tx.commit().await?;
        Ok(Some(row))
    }

    /// 削除し、存在していたかを返す。
    pub async fn delete(&self, id: &str) -> Result<bool> {
        reject_nul(id)?;
        let deleted = sql("DELETE FROM kotoyose.push_subscriptions WHERE id=$1")
            .bind(id)
            .execute(self.pool.db())
            .await?;
        Ok(deleted > 0)
    }

    pub async fn mark_success(&self, id: &str) -> Result<()> {
        sql("UPDATE kotoyose.push_subscriptions SET last_success_at=$2 WHERE id=$1")
            .bind(id)
            .bind(Utc::now().trunc_subsecs(6))
            .execute(self.pool.db())
            .await?;
        Ok(())
    }
}
