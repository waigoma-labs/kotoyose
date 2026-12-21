//! プロジェクト (名前付きの作業場所) の保存。PostgreSQL 未設定時はメモリに保持する。
//! 削除は紐付いたセッションの project を外す。PostgreSQL では同じ transaction で行う。
use crate::{
    error::{Result, StorageError},
    nul::{reject_nul, scrub_nul_opt, scrub_nul_string},
    sessions::SessionRepository,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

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
    memory: Arc<Mutex<BTreeMap<String, Project>>>,
}

impl ProjectStore {
    /// セッション設定と同じ接続先を使う。削除時の紐付け解除もこの接続先に従う。
    pub fn new(sessions: SessionRepository) -> Self {
        Self {
            sessions,
            memory: Arc::default(),
        }
    }

    /// 固定を先頭にし、その中とそれ以外をそれぞれ position、名前の順で返す。
    pub async fn list(&self) -> Result<Vec<Project>> {
        if let Some(pool) = self.sessions.storage().postgres() {
            return Ok(sqlx::query_as(
                "SELECT name, label, place, folder, model, effort, toolset, approval, pinned, position
                 FROM kotoyose.projects
                 ORDER BY pinned DESC, position, name",
            )
            .fetch_all(pool)
            .await?);
        }
        let memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        let mut rows: Vec<Project> = memory.values().cloned().collect();
        rows.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then(a.position.cmp(&b.position))
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(rows)
    }

    /// 同じ名前があれば置き換える。
    pub async fn upsert(&self, project: &Project) -> Result<()> {
        reject_nul(&project.name)?;
        let project = &*project.scrubbed();
        if let Some(pool) = self.sessions.storage().postgres() {
            sqlx::query(
                "INSERT INTO kotoyose.projects
                   (name, label, place, folder, model, effort, toolset, approval, pinned, position)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
                 ON CONFLICT (name) DO UPDATE SET
                   label = EXCLUDED.label, place = EXCLUDED.place, folder = EXCLUDED.folder,
                   model = EXCLUDED.model, effort = EXCLUDED.effort, toolset = EXCLUDED.toolset,
                   approval = EXCLUDED.approval, pinned = EXCLUDED.pinned,
                   position = EXCLUDED.position, updated_at = NOW()",
            )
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
            .execute(pool)
            .await?;
            return Ok(());
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        memory.insert(project.name.clone(), project.clone());
        Ok(())
    }

    /// 並び順を 1 回で保存する。`names[i]` の `position` を `i` にし、他の項目は変えない。
    /// 未知の名前があれば何も変えず false を返す。PostgreSQL では 1 つの transaction で行う。
    /// 名前の重複は呼び出し側で除いておく。
    pub async fn reorder(&self, names: &[String]) -> Result<bool> {
        if let Some(pool) = self.sessions.storage().postgres() {
            let mut tx = pool.begin().await?;
            let updated = sqlx::query(
                "UPDATE kotoyose.projects AS p
                 SET position = (o.ord - 1)::int, updated_at = NOW()
                 FROM unnest($1::text[]) WITH ORDINALITY AS o(name, ord)
                 WHERE p.name = o.name",
            )
            .bind(names)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if updated != names.len() as u64 {
                tx.rollback().await?;
                return Ok(false);
            }
            tx.commit().await?;
            return Ok(true);
        }
        let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
        if !names.iter().all(|name| memory.contains_key(name)) {
            return Ok(false);
        }
        for (index, name) in names.iter().enumerate() {
            if let Some(project) = memory.get_mut(name) {
                project.position = i32::try_from(index).unwrap_or(i32::MAX);
            }
        }
        Ok(true)
    }

    /// 項目を消し、紐付いたセッションの project を外す。存在していたら true。
    pub async fn delete(&self, name: &str) -> Result<bool> {
        if let Some(pool) = self.sessions.storage().postgres() {
            let mut tx = pool.begin().await?;
            sqlx::query(
                "UPDATE kotoyose.session_settings
                 SET project = NULL, updated_at = NOW()
                 WHERE project = $1",
            )
            .bind(name)
            .execute(&mut *tx)
            .await?;
            let removed = sqlx::query("DELETE FROM kotoyose.projects WHERE name = $1")
                .bind(name)
                .execute(&mut *tx)
                .await?
                .rows_affected();
            tx.commit().await?;
            return Ok(removed > 0);
        }
        let removed = {
            let mut memory = self.memory.lock().map_err(|_| StorageError::Lock)?;
            memory.remove(name).is_some()
        };
        self.sessions.unlink_project_memory(name)?;
        Ok(removed)
    }
}
