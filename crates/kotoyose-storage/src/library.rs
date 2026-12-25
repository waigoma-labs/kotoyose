//! 管理型 Prompt / Skill の本文を `kotoyose.library_documents` に保存する。
use crate::{
    StoragePool,
    error::{Result, StorageError},
    sql::{Target, Tx, sql},
};
use chrono::{DateTime, SubsecRound, Utc};
use kotoyose_domain::{SkillContent, SkillLimits};
use serde::Serialize;
use std::collections::BTreeMap;

fn reject_path_conflicts<'a>(path: &str, others: impl Iterator<Item = &'a str>) -> Result<()> {
    if others.into_iter().any(|other| {
        path.strip_prefix(other)
            .is_some_and(|suffix| suffix.starts_with('/'))
            || other
                .strip_prefix(path)
                .is_some_and(|suffix| suffix.starts_with('/'))
    }) {
        return Err(StorageError::Invalid(
            "file path conflicts with a directory",
        ));
    }
    Ok(())
}

/// 1 ファイルの既定の上限 (バイト)。設定 `skill_limits` で変えられる。
pub const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
/// 1 つの Skill が持てるファイル数の上限。
pub const MAX_FILES_PER_ENTRY: usize = 256;
/// Skill 内の相対パスの最大階層数。
pub const MAX_PATH_DEPTH: usize = 8;
/// Skill 内の相対パスの最大長 (バイト)。
pub const MAX_PATH_BYTES: usize = 512;
/// Skill の主文書のパス。
pub const SKILL_MAIN: &str = "SKILL.md";

/// 文書の種類。保存時の `kind` 列と管理 API の URL に同じ綴りを使う。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LibraryKind {
    Prompts,
    Skills,
}

impl LibraryKind {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "prompts" => Some(Self::Prompts),
            "skills" => Some(Self::Skills),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prompts => "prompts",
            Self::Skills => "skills",
        }
    }
    /// 主文書のパス。Prompt は単一文書のため空文字。
    pub fn main_path(self) -> &'static str {
        match self {
            Self::Prompts => "",
            Self::Skills => SKILL_MAIN,
        }
    }
}

/// 本文を含まない一覧用の情報。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryFile {
    pub path: String,
    pub size: u64,
    /// バイナリ (UTF-8 テキストでない) ファイルなら true。
    pub binary: bool,
    pub updated_at: DateTime<Utc>,
}

/// 本文を含む 1 文書。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryDocument {
    pub path: String,
    pub content: SkillContent,
    pub updated_at: DateTime<Utc>,
}

/// 文書のパスを検証する。Prompt は空文字だけ、Skill は安全な相対パスだけを許可する。
///
/// Skill のパスは `/` 区切りで、絶対パス・`..`・`.`・空の区切り・バックスラッシュ・
/// ドライブ指定 (`:`)・制御文字を拒否する。
pub fn validate_document_path(kind: LibraryKind, path: &str) -> Result<()> {
    match kind {
        LibraryKind::Prompts if path.is_empty() => Ok(()),
        LibraryKind::Prompts => Err(StorageError::Invalid("prompt documents have no path")),
        LibraryKind::Skills => validate_relative_path(path),
    }
}

/// Skill 内の相対パスを検証する。
pub fn validate_relative_path(path: &str) -> Result<()> {
    let invalid = || StorageError::Invalid("invalid relative path");
    if path.is_empty() || path.len() > MAX_PATH_BYTES || path.starts_with('/') {
        return Err(invalid());
    }
    if path
        .chars()
        .any(|c| c == '\\' || c == ':' || c.is_control())
    {
        return Err(invalid());
    }
    let segments: Vec<_> = path.split('/').collect();
    if segments.len() > MAX_PATH_DEPTH
        || segments
            .iter()
            .any(|s| s.is_empty() || *s == "." || *s == ".." || s.trim() != *s)
    {
        return Err(invalid());
    }
    Ok(())
}

fn validate_content(content: &SkillContent, limits: &SkillLimits) -> Result<()> {
    if content.as_text().is_some_and(|text| text.contains('\0')) {
        return Err(StorageError::Invalid(
            "content must not contain NUL characters",
        ));
    }
    if content.len() > limits.file_bytes {
        return Err(StorageError::Invalid("file too large"));
    }
    Ok(())
}

fn check_total(total: u64, limits: &SkillLimits) -> Result<()> {
    if total > limits.skill_bytes as u64 {
        return Err(StorageError::Invalid("skill too large"));
    }
    Ok(())
}

const DOCUMENT_COLUMNS: &str = "path, content, content_bytes, updated_at";

#[derive(sqlx::FromRow)]
struct DocumentRow {
    path: String,
    content: String,
    content_bytes: Option<Vec<u8>>,
    updated_at: DateTime<Utc>,
}

impl From<DocumentRow> for LibraryDocument {
    fn from(row: DocumentRow) -> Self {
        Self {
            path: row.path,
            content: match row.content_bytes {
                Some(bytes) => SkillContent::Binary(bytes),
                None => SkillContent::Text(row.content),
            },
            updated_at: row.updated_at,
        }
    }
}

/// 文書 1 件のバイト数。
const SIZE: &str = "COALESCE(octet_length(content_bytes), octet_length(content))";

/// テキストは `content` 列、バイナリは `content_bytes` 列 (`content` は空文字) に保存する。
fn binds(content: &SkillContent) -> (&str, Option<&[u8]>) {
    match content {
        SkillContent::Text(text) => (text, None),
        SkillContent::Binary(bytes) => ("", Some(bytes)),
    }
}

#[derive(Clone, Default)]
/// 管理型の本文ストア。
pub struct LibraryStore {
    pool: StoragePool,
}

impl LibraryStore {
    pub fn new(pool: impl Into<StoragePool>) -> Self {
        Self { pool: pool.into() }
    }

    /// 保存先の種類。`memory` は再起動で消える。
    pub fn backend(&self) -> &'static str {
        self.pool.kind().as_str()
    }

    pub async fn get(
        &self,
        kind: LibraryKind,
        name: &str,
        path: &str,
    ) -> Result<Option<LibraryDocument>> {
        let row: Option<DocumentRow> = sql(format!(
            "SELECT {DOCUMENT_COLUMNS} FROM kotoyose.library_documents
             WHERE kind=$1 AND name=$2 AND path=$3"
        ))
        .bind(kind.as_str())
        .bind(name)
        .bind(path)
        .optional(self.pool.db())
        .await?;
        Ok(row.map(Into::into))
    }

    /// 項目の全文書を本文付きでパス順に返す。
    pub async fn get_all(&self, kind: LibraryKind, name: &str) -> Result<Vec<LibraryDocument>> {
        let rows: Vec<DocumentRow> = sql(format!(
            r#"SELECT {DOCUMENT_COLUMNS} FROM kotoyose.library_documents
             WHERE kind=$1 AND name=$2 ORDER BY path COLLATE "C""#
        ))
        .bind(kind.as_str())
        .bind(name)
        .all(self.pool.db())
        .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// 種別内の名前ごとに (主文書の有無, ファイル数) を本文なしで一括取得する。
    /// 文書のない名前は結果に含まれない。
    pub async fn summaries(&self, kind: LibraryKind) -> Result<BTreeMap<String, (bool, usize)>> {
        let rows: Vec<(String, bool, i64)> = sql(
            "SELECT name, SUM(CASE WHEN path=$2 THEN 1 ELSE 0 END) > 0, count(*)
             FROM kotoyose.library_documents WHERE kind=$1 GROUP BY name",
        )
        .bind(kind.as_str())
        .bind(kind.main_path())
        .all(self.pool.db())
        .await?;
        Ok(rows
            .into_iter()
            .map(|(name, has_main, count)| (name, (has_main, usize::try_from(count).unwrap_or(0))))
            .collect())
    }

    /// 文書一覧をパス順に返す。本文は含めない。
    pub async fn list_files(&self, kind: LibraryKind, name: &str) -> Result<Vec<LibraryFile>> {
        let rows: Vec<(String, i64, bool, DateTime<Utc>)> = sql(format!(
            r#"SELECT path, CAST({SIZE} AS bigint), content_bytes IS NOT NULL, updated_at
             FROM kotoyose.library_documents WHERE kind=$1 AND name=$2 ORDER BY path COLLATE "C""#
        ))
        .bind(kind.as_str())
        .bind(name)
        .all(self.pool.db())
        .await?;
        Ok(rows
            .into_iter()
            .map(|(path, size, binary, updated_at)| LibraryFile {
                path,
                size: u64::try_from(size).unwrap_or(0),
                binary,
                updated_at,
            })
            .collect())
    }

    /// テキスト文書を既定の上限で作成または上書きする。
    pub async fn put(
        &self,
        kind: LibraryKind,
        name: &str,
        path: &str,
        content: &str,
    ) -> Result<LibraryFile> {
        self.put_with(kind, name, path, &content.into(), &SkillLimits::DEFAULT)
            .await
    }

    /// 文書を作成または上書きする。パス・サイズ・ファイル数の上限を検証する。
    /// Skill は 1 ファイルの上限に加えて、全ファイル合計の上限も検証する。
    pub async fn put_with(
        &self,
        kind: LibraryKind,
        name: &str,
        path: &str,
        content: &SkillContent,
        limits: &SkillLimits,
    ) -> Result<LibraryFile> {
        validate_name(name)?;
        validate_document_path(kind, path)?;
        validate_content(content, limits)?;
        let size = content.len() as u64;
        let mut tx = self.pool.begin().await?;
        lock_entry(&mut tx, kind, name).await?;
        let files: Vec<(String, i64)> = sql(format!(
            "SELECT path, CAST({SIZE} AS bigint) FROM kotoyose.library_documents
             WHERE kind=$1 AND name=$2"
        ))
        .bind(kind.as_str())
        .bind(name)
        .all(&mut tx)
        .await?;
        reject_path_conflicts(path, files.iter().map(|(other, _)| other.as_str()))?;
        let others = files.iter().filter(|(other, _)| other != path);
        if others.clone().count() >= MAX_FILES_PER_ENTRY {
            return Err(StorageError::Invalid("too many files"));
        }
        if kind == LibraryKind::Skills {
            let others_bytes: u64 = others
                .map(|(_, size)| u64::try_from(*size).unwrap_or(0))
                .sum();
            check_total(others_bytes + size, limits)?;
        }
        let updated_at = Utc::now().trunc_subsecs(6);
        write_document(&mut tx, kind, name, path, content, updated_at).await?;
        tx.commit().await?;
        Ok(LibraryFile {
            path: path.to_owned(),
            size,
            binary: content.is_binary(),
            updated_at,
        })
    }

    /// 既存の文書をすべて既定の上限で置き換える。
    pub async fn replace_all(
        &self,
        kind: LibraryKind,
        name: &str,
        files: &[(String, SkillContent)],
    ) -> Result<()> {
        self.replace_all_with(kind, name, files, &SkillLimits::DEFAULT)
            .await
    }

    /// 既存の文書をすべて置き換える。検証に失敗した場合は何も変更しない。
    pub async fn replace_all_with(
        &self,
        kind: LibraryKind,
        name: &str,
        files: &[(String, SkillContent)],
        limits: &SkillLimits,
    ) -> Result<()> {
        validate_name(name)?;
        if files.len() > MAX_FILES_PER_ENTRY {
            return Err(StorageError::Invalid("too many files"));
        }
        for (path, content) in files {
            validate_document_path(kind, path)?;
            validate_content(content, limits)?;
        }
        if kind == LibraryKind::Skills {
            check_total(
                files.iter().map(|(_, content)| content.len() as u64).sum(),
                limits,
            )?;
        }
        for (path, _) in files {
            reject_path_conflicts(path, files.iter().map(|(p, _)| p.as_str()))?;
        }
        let mut seen = std::collections::BTreeSet::new();
        if !files.iter().all(|(path, _)| seen.insert(path.as_str())) {
            return Err(StorageError::Invalid("duplicate file path"));
        }
        let mut tx = self.pool.begin().await?;
        lock_entry(&mut tx, kind, name).await?;
        delete_entry(&mut tx, kind, name).await?;
        let now = Utc::now().trunc_subsecs(6);
        for (path, content) in files {
            write_document(&mut tx, kind, name, path, content, now).await?;
        }
        tx.commit().await
    }

    /// 1 文書を削除し、存在していたかを返す。
    pub async fn delete_file(&self, kind: LibraryKind, name: &str, path: &str) -> Result<bool> {
        let deleted =
            sql("DELETE FROM kotoyose.library_documents WHERE kind=$1 AND name=$2 AND path=$3")
                .bind(kind.as_str())
                .bind(name)
                .bind(path)
                .execute(self.pool.db())
                .await?;
        Ok(deleted > 0)
    }

    /// 項目の全文書を削除し、削除件数を返す。
    pub async fn delete_all(&self, kind: LibraryKind, name: &str) -> Result<u64> {
        delete_entry(self.pool.db(), kind, name).await
    }

    /// 項目名を変更し、移動した件数を返す。移動先に文書があれば何も変更せず拒否する。
    pub async fn rename(&self, kind: LibraryKind, old: &str, new: &str) -> Result<u64> {
        validate_name(new)?;
        if old == new {
            return Ok(0);
        }
        let mut tx = self.pool.begin().await?;
        // 逆方向の同時 rename で待ち合わないよう、名前順にロックする。
        lock_entry(&mut tx, kind, old.min(new)).await?;
        lock_entry(&mut tx, kind, old.max(new)).await?;
        let (existing,): (i64,) =
            sql("SELECT count(*) FROM kotoyose.library_documents WHERE kind=$1 AND name=$2")
                .bind(kind.as_str())
                .bind(new)
                .one(&mut tx)
                .await?;
        if existing > 0 {
            return Err(StorageError::Invalid("target name already has documents"));
        }
        let moved = sql("UPDATE kotoyose.library_documents SET name=$3 WHERE kind=$1 AND name=$2")
            .bind(kind.as_str())
            .bind(old)
            .bind(new)
            .execute(&mut tx)
            .await?;
        tx.commit().await?;
        Ok(moved)
    }
}

async fn write_document(
    tx: &mut Tx,
    kind: LibraryKind,
    name: &str,
    path: &str,
    content: &SkillContent,
    updated_at: DateTime<Utc>,
) -> Result<()> {
    let (text, bytes) = binds(content);
    sql("INSERT INTO kotoyose.library_documents
             (kind, name, path, content, content_bytes, updated_at) VALUES ($1,$2,$3,$4,$5,$6)
         ON CONFLICT (kind, name, path) DO UPDATE SET content=EXCLUDED.content,
             content_bytes=EXCLUDED.content_bytes, updated_at=EXCLUDED.updated_at")
    .bind(kind.as_str())
    .bind(name)
    .bind(path)
    .bind(text)
    .bind(bytes)
    .bind(updated_at)
    .execute(tx)
    .await?;
    Ok(())
}

async fn delete_entry(target: impl Into<Target<'_>>, kind: LibraryKind, name: &str) -> Result<u64> {
    sql("DELETE FROM kotoyose.library_documents WHERE kind=$1 AND name=$2")
        .bind(kind.as_str())
        .bind(name)
        .execute(target)
        .await
}

fn validate_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name == "."
        || name.contains("..")
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    {
        return Err(StorageError::Invalid("invalid library entry name"));
    }
    Ok(())
}

async fn lock_entry(tx: &mut Tx, kind: LibraryKind, name: &str) -> Result<()> {
    tx.lock(&format!("library:{}:{name}", kind.as_str())).await
}

#[cfg(test)]
mod regression_tests {
    use super::*;
    #[tokio::test]
    async fn nul_content_is_rejected_without_modification() {
        let store = LibraryStore::default();
        store
            .put(LibraryKind::Prompts, "p", "", "original")
            .await
            .unwrap();
        assert!(
            store
                .put(LibraryKind::Prompts, "p", "", "a\0b")
                .await
                .is_err()
        );
        assert!(
            store
                .replace_all(LibraryKind::Prompts, "p", &[("".into(), "\0".into())])
                .await
                .is_err()
        );
        assert_eq!(
            store
                .get(LibraryKind::Prompts, "p", "")
                .await
                .unwrap()
                .unwrap()
                .content,
            "original"
        );
    }

    #[tokio::test]
    async fn summaries_group_names_and_kinds_without_requiring_main_documents() {
        let store = LibraryStore::default();
        for (kind, name, path) in [
            (LibraryKind::Prompts, "a", ""),
            (LibraryKind::Skills, "a", "SKILL.md"),
            (LibraryKind::Skills, "a", "refs/a"),
            (LibraryKind::Skills, "missing", "refs/a"),
        ] {
            store.put(kind, name, path, "").await.unwrap();
        }
        assert_eq!(
            store.summaries(LibraryKind::Skills).await.unwrap(),
            BTreeMap::from([("a".into(), (true, 2)), ("missing".into(), (false, 1)),])
        );
        assert_eq!(
            store.summaries(LibraryKind::Prompts).await.unwrap(),
            BTreeMap::from([("a".into(), (true, 1))])
        );
    }

    #[tokio::test]
    async fn file_directory_conflicts_are_rejected_in_both_orders() {
        let store = LibraryStore::new(StoragePool::memory());
        for (name, first, second) in [
            ("parent", "references", "references/a.md"),
            ("child", "references/a.md", "references"),
        ] {
            store
                .put(LibraryKind::Skills, name, first, "original")
                .await
                .unwrap();
            assert!(
                store
                    .put(LibraryKind::Skills, name, second, "bad")
                    .await
                    .is_err()
            );
            store
                .put(LibraryKind::Skills, name, first, "updated")
                .await
                .unwrap();
            store
                .put(LibraryKind::Skills, name, "references-extra", "okay")
                .await
                .unwrap();
            assert_eq!(
                store
                    .get(LibraryKind::Skills, name, first)
                    .await
                    .unwrap()
                    .unwrap()
                    .content,
                "updated"
            );
        }
        assert!(
            store
                .replace_all(
                    LibraryKind::Skills,
                    "replace",
                    &[("a".into(), "x".into()), ("a/b".into(), "y".into())]
                )
                .await
                .is_err()
        );
    }
}
