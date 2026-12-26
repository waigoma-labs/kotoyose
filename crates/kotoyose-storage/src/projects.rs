//! プロジェクト (名前付きの作業場所) の保存。
//! 削除は紐付いたセッションの project を外す。同じ transaction で行う。
use crate::{
    error::Result,
    nul::{reject_nul, scrub_nul_opt, scrub_nul_string},
    sessions::SessionRepository,
    sql::sql,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct Project {
    pub name: String,
    pub label: String,
    pub place: String,
    pub folder: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub toolset: Option<String>,
    pub approval: Option<String>,
    pub pinned: bool,
    pub position: i32,
}

impl Project {
    /// PostgreSQL に書けない NUL を置き換えた写し。NUL が無ければ複製しない。
    fn scrubbed(&self) -> std::borrow::Cow<'_, Self> {
        let texts = [&self.label, &self.place, &self.folder];
        let options = [&self.model, &self.effort, &self.toolset, &self.approval];
        let dirty = texts.iter().any(|text| text.contains('\0'))
            || options
                .iter()
                .any(|text| text.as_deref().is_some_and(|text| text.contains('\0')));
        if !dirty {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut copy = self.clone();
        for text in [&mut copy.label, &mut copy.place, &mut copy.folder] {
            scrub_nul_string(text);
        }
        for text in [
            &mut copy.model,
            &mut copy.effort,
            &mut copy.toolset,
            &mut copy.approval,
        ] {
            scrub_nul_opt(text);
        }
        std::borrow::Cow::Owned(copy)
    }
}

#[derive(Clone)]
pub struct ProjectStore {
    sessions: SessionRepository,
}

impl ProjectStore {
    /// セッション設定と同じ接続先を使う。削除時の紐付け解除もこの接続先に従う。
    pub fn new(sessions: SessionRepository) -> Self {
        Self { sessions }
    }

    /// 固定を先頭にし、その中とそれ以外をそれぞれ position、名前の順で返す。
    pub async fn list(&self) -> Result<Vec<Project>> {
        sql(
            "SELECT name, label, place, folder, model, effort, toolset, approval, pinned, position
             FROM kotoyose.projects
             ORDER BY pinned DESC, position, name",
        )
        .all(self.sessions.storage().db())
        .await
    }

    /// 同じ名前があれば置き換える。
    pub async fn upsert(&self, project: &Project) -> Result<()> {
        reject_nul(&project.name)?;
        let project = &*project.scrubbed();
        sql("INSERT INTO kotoyose.projects
               (name, label, place, folder, model, effort, toolset, approval, pinned, position,
                created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11)
             ON CONFLICT (name) DO UPDATE SET
               label = EXCLUDED.label, place = EXCLUDED.place, folder = EXCLUDED.folder,
               model = EXCLUDED.model, effort = EXCLUDED.effort, toolset = EXCLUDED.toolset,
               approval = EXCLUDED.approval, pinned = EXCLUDED.pinned,
               position = EXCLUDED.position, updated_at = EXCLUDED.updated_at")
        .bind(&project.name)
        .bind(&project.label)
        .bind(&project.place)
        .bind(&project.folder)
        .bind(&project.model)
        .bind(&project.effort)
        .bind(&project.toolset)
        .bind(&project.approval)
        .bind(project.pinned)
        .bind(project.position)
        .bind(Utc::now())
        .execute(self.sessions.storage().db())
        .await?;
        Ok(())
    }

    /// 並び順を 1 回で保存する。`names[i]` の `position` を `i` にし、他の項目は変えない。
    /// 未知の名前があれば何も変えず false を返す。1 つの transaction で行う。
    /// 名前の重複は呼び出し側で除いておく。
    pub async fn reorder(&self, names: &[String]) -> Result<bool> {
        let mut tx = self.sessions.storage().begin().await?;
        let now = Utc::now();
        for (index, name) in names.iter().enumerate() {
            let updated =
                sql("UPDATE kotoyose.projects SET position = $2, updated_at = $3 WHERE name = $1")
                    .bind(name)
                    .bind(i32::try_from(index).unwrap_or(i32::MAX))
                    .bind(now)
                    .execute(&mut tx)
                    .await?;
            if updated == 0 {
                return Ok(false);
            }
        }
        tx.commit().await?;
        Ok(true)
    }

    /// 項目を消し、紐付いたセッションの project を外す。存在していたら true。
    pub async fn delete(&self, name: &str) -> Result<bool> {
        let mut tx = self.sessions.storage().begin().await?;
        sql("UPDATE kotoyose.session_settings SET project = NULL, updated_at = $2 WHERE project = $1")
            .bind(name)
            .bind(Utc::now())
            .execute(&mut tx)
            .await?;
        let removed = sql("DELETE FROM kotoyose.projects WHERE name = $1")
            .bind(name)
            .execute(&mut tx)
            .await?;
        tx.commit().await?;
        Ok(removed > 0)
    }
}
