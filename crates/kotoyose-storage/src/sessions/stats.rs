//! 管理画面の集計。会話本文を読み出さず、受信時刻を UTC の時間帯に分ける。
use super::{InteractionRecord, Result, SessionRepository, StorageError};
use chrono::{DateTime, Duration, Timelike, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize, sqlx::FromRow)]
pub struct StatsSummary {
    #[serde(default)]
    pub duration_sum_ms: i64,
    #[serde(default)]
    pub duration_count: i64,
    #[sqlx(try_from = "i64")]
    pub interactions: usize,
    #[sqlx(try_from = "i64")]
    pub completed: usize,
    #[sqlx(try_from = "i64")]
    pub failed: usize,
    pub tokens_in: i64,
    pub tokens_out: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct HourlyBucket {
    pub hour: DateTime<Utc>,
    #[sqlx(flatten)]
    pub stats: StatsSummary,
}

const TOTALS: &str = "
    count(*) AS interactions,
    count(*) FILTER (WHERE status = 'completed') AS completed,
    count(*) FILTER (WHERE status = 'failed') AS failed,
    coalesce(sum(tokens_in), 0) AS tokens_in,
    coalesce(sum(tokens_out), 0) AS tokens_out,
    coalesce(sum(duration_ms), 0) AS duration_sum_ms,
    count(duration_ms) AS duration_count";

impl StatsSummary {
    fn add(&mut self, row: &InteractionRecord) {
        self.interactions += 1;
        self.completed += usize::from(row.status == "completed");
        self.failed += usize::from(row.status == "failed");
        self.tokens_in += i64::from(row.tokens_in.unwrap_or(0));
        self.tokens_out += i64::from(row.tokens_out.unwrap_or(0));
        if let Some(duration) = row.duration_ms {
            self.duration_sum_ms += i64::from(duration);
            self.duration_count += 1;
        }
    }
}

impl SessionRepository {
    /// 論理削除した行を除く、全キーの管理用集計。
    pub async fn compute_stats(&self) -> Result<StatsSummary> {
        if let Some(pool) = self.pool.postgres() {
            let query =
                format!("SELECT {TOTALS} FROM kotoyose.interactions WHERE deleted_at IS NULL");
            return Ok(sqlx::query_as(&query).fetch_one(pool).await?);
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let mut total = StatsSummary::default();
        for row in memory
            .interactions
            .iter()
            .filter(|row| row.deleted_at.is_none())
        {
            total.add(row);
        }
        Ok(total)
    }

    /// 現在の時間帯まで、空の時間帯も含めて古い順に返す。
    pub async fn compute_hourly_stats(&self, hours: u32) -> Result<Vec<HourlyBucket>> {
        let hour = Utc::now()
            .with_minute(0)
            .unwrap()
            .with_second(0)
            .unwrap()
            .with_nanosecond(0)
            .unwrap();
        self.hourly_stats_ending_at(hour, hours).await
    }

    async fn hourly_stats_ending_at(
        &self,
        hour: DateTime<Utc>,
        hours: u32,
    ) -> Result<Vec<HourlyBucket>> {
        if hours == 0 {
            return Ok(Vec::new());
        }
        let end = hour + Duration::hours(1);
        let start = end
            .checked_sub_signed(Duration::hours(hours.into()))
            .ok_or(StorageError::Invalid("hourly stats range out of bounds"))?;
        let mut buckets: Vec<_> = (0..hours)
            .map(|index| HourlyBucket {
                hour: start + Duration::hours(index.into()),
                stats: StatsSummary::default(),
            })
            .collect();
        let index = |at: DateTime<Utc>| (at - start).num_hours() as usize;
        if let Some(pool) = self.pool.postgres() {
            let query = format!("SELECT date_trunc('hour', received_at AT TIME ZONE 'UTC') AT TIME ZONE 'UTC' AS hour,
                {TOTALS}
                FROM kotoyose.interactions
                WHERE deleted_at IS NULL AND received_at >= $1 AND received_at < $2
                GROUP BY 1");
            let rows: Vec<HourlyBucket> = sqlx::query_as(&query)
                .bind(start)
                .bind(end)
                .fetch_all(pool)
                .await?;
            for row in rows {
                buckets[index(row.hour)].stats = row.stats;
            }
        } else {
            let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
            for row in &memory.interactions {
                if row.deleted_at.is_none() && (start..end).contains(&row.received_at) {
                    buckets[index(row.received_at)].stats.add(row);
                }
            }
        }
        Ok(buckets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn check_hour_boundaries(repo: SessionRepository) {
        let hour = DateTime::from_timestamp(1_000_000_800, 0).unwrap();
        assert!(
            repo.hourly_stats_ending_at(hour, 0)
                .await
                .unwrap()
                .is_empty()
        );
        let key = uuid::Uuid::new_v4().to_string();
        for seconds in [-7201, -7200, -3601, 0, 3599, 3600] {
            let id = repo
                .record_received(InteractionRecord {
                    conversation_key: Some(key.clone()),
                    received_at: hour + Duration::seconds(seconds),
                    ..Default::default()
                })
                .await
                .unwrap();
            if seconds < 0 {
                repo.record_completed(id, "done", Some(2), Some(3))
                    .await
                    .unwrap();
            } else if seconds == 0 {
                repo.record_failed(id, "fixture").await.unwrap();
            }
        }
        let buckets = repo.hourly_stats_ending_at(hour, 3).await.unwrap();
        assert_eq!(buckets.len(), 3);
        assert_eq!(buckets[0].hour, hour - Duration::hours(2));
        assert_eq!(buckets[0].stats.completed, 2);
        assert_eq!(buckets[0].stats.tokens_in, 4);
        assert_eq!(buckets[0].stats.tokens_out, 6);
        assert_eq!(buckets[1].stats.interactions, 0);
        assert_eq!(buckets[2].stats.interactions, 2);
        assert_eq!(buckets[2].stats.failed, 1);
        assert_eq!(buckets[2].stats.duration_count, 0);
        repo.soft_delete_session(&key, None, None, None)
            .await
            .unwrap();
        let empty = repo.hourly_stats_ending_at(hour, 3).await.unwrap();
        assert!(empty.iter().all(|row| row.stats.interactions == 0));
        repo.delete_session(&key).await.unwrap();
    }

    #[tokio::test]
    async fn hourly_buckets_include_start_exclude_end_and_skip_deleted_rows() {
        check_hour_boundaries(SessionRepository::default()).await;
        if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
            let pool = crate::StoragePool::connect(Some(&url)).await.unwrap();
            check_hour_boundaries(SessionRepository::new(pool)).await;
        }
    }
}
