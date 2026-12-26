//! タグ (種類・項目名・タグ) の保存。規則の検査はドメインが行い、ここは受け取った値を保存する。
//! 返す一覧は各項目内で文字列順に並べる。
use crate::nul::reject_nul;
use crate::{
    StoragePool,
    error::Result,
    sql::{Tx, sql},
};
use kotoyose_domain::{TAG_MAX_COUNT, TagKind};
use std::collections::{BTreeMap, BTreeSet};

/// 改名先の既存タグを先に並べ、移動するタグを後ろにつける。同じタグ (綴りだけ違うもの) は
/// 最初の綴りを残して一つにまとめる。統合後が上限 (16 件) を超えたら、先頭から 16 件だけ残す。
/// 改名は設定の改名の後に行う付随処理で取り消せないため、ここでは失敗させない。
fn merge_tags(existing: Vec<String>, moved: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    existing
        .into_iter()
        .chain(moved)
        .map(|tag| tag.trim().to_owned())
        .filter(|tag| seen.insert(tag.to_lowercase()))
        .take(TAG_MAX_COUNT)
        .collect()
}

/// 種類ごとに、項目名から並べ替え済みのタグ一覧へ写す。
pub type TagMap = BTreeMap<TagKind, BTreeMap<String, Vec<String>>>;

#[derive(Clone)]
pub struct TagStore {
    pool: StoragePool,
}

async fn tags_of(tx: &mut Tx, kind: TagKind, name: &str) -> Result<Vec<String>> {
    let rows: Vec<(String,)> = sql(
        r#"SELECT tag FROM kotoyose.tags WHERE kind = $1 AND name = $2
           ORDER BY tag COLLATE "C" FOR UPDATE"#,
    )
    .bind(kind.as_str())
    .bind(name)
    .all(tx)
    .await?;
    Ok(rows.into_iter().map(|(tag,)| tag).collect())
}

async fn insert_tags(tx: &mut Tx, kind: TagKind, name: &str, tags: &[String]) -> Result<()> {
    for tag in tags {
        sql(
            "INSERT INTO kotoyose.tags(kind, name, tag) VALUES ($1, $2, $3)
             ON CONFLICT (kind, name, tag) DO NOTHING",
        )
        .bind(kind.as_str())
        .bind(name)
        .bind(tag)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

async fn delete_tags(tx: &mut Tx, kind: TagKind, name: &str) -> Result<()> {
    sql("DELETE FROM kotoyose.tags WHERE kind = $1 AND name = $2")
        .bind(kind.as_str())
        .bind(name)
        .execute(tx)
        .await?;
    Ok(())
}

impl TagStore {
    pub fn new(pool: impl Into<StoragePool>) -> Self {
        Self { pool: pool.into() }
    }

    /// タグを持つ項目だけを返す。
    pub async fn all(&self) -> Result<TagMap> {
        let mut map = TagMap::new();
        let rows: Vec<(String, String, String)> = sql("SELECT kind, name, tag FROM kotoyose.tags")
            .all(self.pool.db())
            .await?;
        for (kind, name, tag) in rows {
            // 新しい版が足した種類は飛ばす。版を戻したときに、ほかの種類のタグまで読めなくしない。
            let Some(kind) = TagKind::from_name(&kind) else {
                continue;
            };
            map.entry(kind)
                .or_default()
                .entry(name)
                .or_default()
                .push(tag);
        }
        for names in map.values_mut() {
            for tags in names.values_mut() {
                tags.sort();
            }
        }
        Ok(map)
    }

    /// 項目のタグを丸ごと置き換える。空の一覧は項目を消すのと同じ。
    pub async fn replace(&self, kind: TagKind, name: &str, tags: &[String]) -> Result<()> {
        reject_nul(name)?;
        tags.iter().try_for_each(|tag| reject_nul(tag))?;
        let mut tx = self.pool.begin().await?;
        delete_tags(&mut tx, kind, name).await?;
        insert_tags(&mut tx, kind, name, tags).await?;
        tx.commit().await
    }

    /// 項目にタグを 1 件足す。同じタグ (綴りだけ違うものを含む) があるか、上限 (16 件) に
    /// 達していれば何もしない。既存のタグは変えない。
    pub async fn add(&self, kind: TagKind, name: &str, tag: &str) -> Result<()> {
        reject_nul(name)?;
        reject_nul(tag)?;
        let mut tx = self.pool.begin().await?;
        let existing = tags_of(&mut tx, kind, name).await?;
        let known = existing
            .iter()
            .any(|other| other.to_lowercase() == tag.to_lowercase());
        if existing.len() < TAG_MAX_COUNT && !known {
            insert_tags(&mut tx, kind, name, &[tag.to_owned()]).await?;
        }
        tx.commit().await
    }

    /// 項目とそのタグを消す。存在しなくてもエラーにしない。
    pub async fn delete_entity(&self, kind: TagKind, name: &str) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        delete_tags(&mut tx, kind, name).await?;
        tx.commit().await
    }

    /// 改名先が既にタグを持つときは統合する (同じタグは最初の綴りを残し、統合後は先頭 16 件まで)。同じ名前なら何もしない。
    pub async fn rename_entity(&self, kind: TagKind, from: &str, to: &str) -> Result<()> {
        reject_nul(from)?;
        reject_nul(to)?;
        if from == to {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        let moved = tags_of(&mut tx, kind, from).await?;
        if moved.is_empty() {
            return Ok(());
        }
        let merged = merge_tags(tags_of(&mut tx, kind, to).await?, moved);
        delete_tags(&mut tx, kind, from).await?;
        delete_tags(&mut tx, kind, to).await?;
        insert_tags(&mut tx, kind, to, &merged).await?;
        tx.commit().await
    }
}
