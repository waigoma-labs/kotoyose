use super::SessionRepository;
use crate::error::{Result, StorageError};
use crate::nul::{reject_nul, reject_nul_opt, scrub_nul_string};
use crate::sql::{TextList, Tx, sql};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use std::borrow::Cow;

#[derive(Clone, Debug, Default, Deserialize, Serialize, sqlx::FromRow)]
#[serde(default)]
pub struct SessionSettings {
    pub cwd: Option<String>,
    pub reasoning_effort: Option<String>,
    pub project: Option<String>,
    pub alias: Option<String>,
    pub model: Option<String>,
    pub toolset: Option<String>,
    pub place: Option<String>,
    pub approval: Option<String>,
    pub connection: Option<String>,
    #[sqlx(try_from = "TextList")]
    pub approval_grants: Vec<String>,
}

/// 直近に使われた作業フォルダ。同じ path は最新の時刻の 1 件だけになる。
#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct RecentFolder {
    pub path: String,
    pub last_used_at: DateTime<Utc>,
}

/// 項目ごとに「送られていない (保持)」「null (消去)」「値 (設定)」を区別する部分更新。
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct SessionSettingsPatch {
    #[serde(default, deserialize_with = "present_or_null")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<Option<String>>,
    #[serde(default, deserialize_with = "present_or_null")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<Option<String>>,
    #[serde(default, deserialize_with = "present_or_null")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<Option<String>>,
    #[serde(default, deserialize_with = "present_or_null")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<Option<String>>,
    #[serde(default, deserialize_with = "present_or_null")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Option<String>>,
    #[serde(default, deserialize_with = "present_or_null")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toolset: Option<Option<String>>,
    #[serde(default, deserialize_with = "present_or_null")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<Option<String>>,
    #[serde(default, deserialize_with = "present_or_null")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval: Option<Option<String>>,
    #[serde(default, deserialize_with = "present_or_null")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection: Option<Option<String>>,
}

/// キーが存在すれば内側の Option (null を含む) を残す。省略時は外側が None になる。
fn present_or_null<'de, D>(deserializer: D) -> std::result::Result<Option<Option<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

impl SessionSettingsPatch {
    fn values_mut(&mut self) -> [&mut Option<Option<String>>; 9] {
        [
            &mut self.cwd,
            &mut self.reasoning_effort,
            &mut self.project,
            &mut self.alias,
            &mut self.model,
            &mut self.toolset,
            &mut self.place,
            &mut self.approval,
            &mut self.connection,
        ]
    }

    /// PostgreSQL に書けない NUL を置き換えた差分。NUL が無ければ複製しない。
    fn scrubbed(&self) -> Cow<'_, Self> {
        let dirty = |value: &Option<Option<String>>| {
            value
                .as_ref()
                .and_then(Option::as_deref)
                .is_some_and(|text| text.contains('\0'))
        };
        let values = [
            &self.cwd,
            &self.reasoning_effort,
            &self.project,
            &self.alias,
            &self.model,
            &self.toolset,
            &self.place,
            &self.approval,
            &self.connection,
        ];
        if !values.into_iter().any(dirty) {
            return Cow::Borrowed(self);
        }
        let mut copy = self.clone();
        for value in copy.values_mut() {
            if let Some(Some(text)) = value {
                scrub_nul_string(text);
            }
        }
        Cow::Owned(copy)
    }

    /// 現在の設定へ差分を適用する。承認値が変わったときだけグラントを消す。
    pub fn apply(&self, current: SessionSettings) -> SessionSettings {
        let approval_changed = self
            .approval
            .as_ref()
            .is_some_and(|next| *next != current.approval);
        let mut next = current;
        if let Some(value) = &self.cwd {
            next.cwd.clone_from(value);
        }
        if let Some(value) = &self.reasoning_effort {
            next.reasoning_effort.clone_from(value);
        }
        if let Some(value) = &self.project {
            next.project.clone_from(value);
        }
        if let Some(value) = &self.alias {
            next.alias.clone_from(value);
        }
        if let Some(value) = &self.model {
            next.model.clone_from(value);
        }
        if let Some(value) = &self.toolset {
            next.toolset.clone_from(value);
        }
        if let Some(value) = &self.place {
            next.place.clone_from(value);
        }
        if let Some(value) = &self.approval {
            next.approval.clone_from(value);
        }
        if let Some(value) = &self.connection {
            next.connection.clone_from(value);
        }
        if approval_changed {
            next.approval_grants.clear();
        }
        next
    }
}

const COLUMNS: &str = "cwd, reasoning_effort, project, alias, model, toolset, place, approval, connection, approval_grants";

/// 行が無ければ作り、transaction の終わりまで固定して読む。
async fn lock_settings(tx: &mut Tx, key: &str) -> Result<SessionSettings> {
    sql(
        "INSERT INTO kotoyose.session_settings(conversation_key) VALUES($1)
         ON CONFLICT(conversation_key) DO NOTHING",
    )
    .bind(key)
    .execute(&mut *tx)
    .await?;
    sql(format!(
        "SELECT {COLUMNS} FROM kotoyose.session_settings WHERE conversation_key=$1 FOR UPDATE"
    ))
    .bind(key)
    .one(tx)
    .await
}

impl SessionRepository {
    pub async fn get_session_settings(&self, key: &str) -> Result<SessionSettings> {
        return Ok(sql(format!(
            "SELECT {COLUMNS} FROM kotoyose.session_settings WHERE conversation_key=$1"
        ))
        .bind(key)
        .optional(self.pool.db())
        .await?
        .unwrap_or_default());
    }

    /// 行がなければ作り、差分を適用した結果を返す。
    pub async fn patch_session_settings(
        &self,
        key: &str,
        patch: &SessionSettingsPatch,
    ) -> Result<SessionSettings> {
        reject_nul(key)?;
        // 引き当てに使う名前 (project) は置き換えずに拒否する。
        reject_nul_opt(patch.project.as_ref().and_then(Option::as_deref))?;
        let patch = &*patch.scrubbed();

        let mut tx = self.pool.begin().await?;
        let next = patch.apply(lock_settings(&mut tx, key).await?);
        sql("UPDATE kotoyose.session_settings
                 SET cwd=$2, reasoning_effort=$3, project=$4, alias=$5, model=$6, toolset=$7,
                     place=$8, approval=$9, approval_grants=$10, connection=$11, updated_at=NOW(),
                     cwd_used_at = CASE WHEN cwd IS DISTINCT FROM $2 THEN NOW() ELSE cwd_used_at END
                 WHERE conversation_key=$1")
        .bind(key)
        .bind(&next.cwd)
        .bind(&next.reasoning_effort)
        .bind(&next.project)
        .bind(&next.alias)
        .bind(&next.model)
        .bind(&next.toolset)
        .bind(&next.place)
        .bind(&next.approval)
        .bind(&next.approval_grants)
        .bind(&next.connection)
        .execute(&mut tx)
        .await?;
        tx.commit().await?;
        Ok(next)
    }

    /// 承認グラントを追加する。同じ class は一度だけ保持する。
    pub async fn add_approval_grant(&self, key: &str, class: &str) -> Result<()> {
        reject_nul(key)?;
        reject_nul(class)?;

        let mut tx = self.pool.begin().await?;
        let mut grants = lock_settings(&mut tx, key).await?.approval_grants;
        if !grants.iter().any(|known| known == class) {
            grants.push(class.to_owned());
        }
        sql(
            "UPDATE kotoyose.session_settings SET approval_grants=$2, updated_at=now()
             WHERE conversation_key=$1",
        )
        .bind(key)
        .bind(&grants)
        .execute(&mut tx)
        .await?;
        tx.commit().await
    }

    /// 指定 place の作業フォルダを、cwd が最後に変わった時刻の新しい順に最大 limit 件返す。
    /// グラントや承認・project の更新では並びを動かさない。`cwd_used_at` を持たない既存の行は updated_at で並べる。
    pub async fn recent_folders(&self, place: &str, limit: usize) -> Result<Vec<RecentFolder>> {
        let limit = i64::try_from(limit).map_err(|_| StorageError::Invalid("recent limit"))?;
        return sql(
            "SELECT cwd AS path, MAX(COALESCE(cwd_used_at, updated_at)) AS last_used_at
             FROM kotoyose.session_settings
             WHERE place = $1 AND cwd IS NOT NULL AND cwd <> ''
             GROUP BY cwd ORDER BY last_used_at DESC, path LIMIT $2",
        )
        .bind(place)
        .bind(limit)
        .all(self.pool.db())
        .await;
    }
}
