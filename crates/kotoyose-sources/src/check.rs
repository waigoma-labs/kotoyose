//! 更新確認の束の間だけ使う、GitHub 読み取りのメモ。

use std::{collections::HashMap, future::Future, hash::Hash};

use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::{
    error::{SourceError, Token},
    marketplace::Catalog,
    model::Pin,
};

/// Token の値そのものを持たずに別の Token を区別する鍵。
type TokenKey = Option<[u8; 32]>;

fn token_key(token: Option<&Token>) -> TokenKey {
    token.map(|token| Sha256::digest(token.expose().as_bytes()).into())
}

/// リポジトリ、パス、参照、Token の鍵。
type CatalogKey = (String, Option<String>, Option<String>, TokenKey);

type Memoized<K, V> = Mutex<HashMap<K, Result<V, SourceError>>>;

/// 同じ束の確認で結果が変わらない GitHub の読み取り (カタログ、既定ブランチ、ブランチの先頭) を覚える。
/// 失敗も覚え、上限到達のときに同じ束で何度も問い合わせない。確認の束ごとに作り、使い回さない。
#[derive(Default)]
pub struct CheckMemo {
    catalogs: Memoized<CatalogKey, (Catalog, Pin)>,
    default_branches: Memoized<(String, TokenKey), String>,
    heads: Memoized<(String, String, TokenKey), String>,
}

impl CheckMemo {
    /// 何も覚えていないメモを作る。
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) async fn catalog<F>(
        &self,
        repo: &str,
        path: Option<&str>,
        reference: Option<&str>,
        token: Option<&Token>,
        fetch: F,
    ) -> Result<(Catalog, Pin), SourceError>
    where
        F: Future<Output = Result<(Catalog, Pin), SourceError>>,
    {
        let key = (
            repo.to_owned(),
            path.map(str::to_owned),
            reference.map(str::to_owned),
            token_key(token),
        );
        remember(&self.catalogs, key, fetch).await
    }

    pub(crate) async fn default_branch<F>(
        &self,
        repo: &str,
        token: Option<&Token>,
        fetch: F,
    ) -> Result<String, SourceError>
    where
        F: Future<Output = Result<String, SourceError>>,
    {
        remember(
            &self.default_branches,
            (repo.to_owned(), token_key(token)),
            fetch,
        )
        .await
    }

    pub(crate) async fn branch_head<F>(
        &self,
        repo: &str,
        branch: &str,
        token: Option<&Token>,
        fetch: F,
    ) -> Result<String, SourceError>
    where
        F: Future<Output = Result<String, SourceError>>,
    {
        remember(
            &self.heads,
            (repo.to_owned(), branch.to_owned(), token_key(token)),
            fetch,
        )
        .await
    }
}

/// 取得中も鎖を持ち続けて同じ鍵の重複取得を防ぐ。そのため並行に使うと同じ表の全ての鍵が直列になる。
/// 逐次の `check_all` 向けで、並列化するなら鍵ごとの待ち合わせに作り替える。
async fn remember<K, V, F>(map: &Memoized<K, V>, key: K, fetch: F) -> Result<V, SourceError>
where
    K: Hash + Eq,
    V: Clone,
    F: Future<Output = Result<V, SourceError>>,
{
    let mut map = map.lock().await;
    if let Some(found) = map.get(&key) {
        return found.clone();
    }
    let result = fetch.await;
    map.insert(key, result.clone());
    result
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    async fn catalog_fetches(
        memo: &CheckMemo,
        path: Option<&str>,
        reference: Option<&str>,
        calls: &AtomicUsize,
    ) {
        let _ = memo
            .catalog("o/r", path, reference, None, async {
                calls.fetch_add(1, Ordering::SeqCst);
                Err(SourceError::Mismatch)
            })
            .await;
    }

    #[tokio::test]
    async fn path_and_reference_make_separate_catalog_entries() {
        let (memo, calls) = (CheckMemo::new(), AtomicUsize::new(0));
        for (path, reference) in [
            (None, None),
            (Some("a"), None),
            (Some("b"), None),
            (None, Some("main")),
            (None, Some("dev")),
        ] {
            catalog_fetches(&memo, path, reference, &calls).await;
            catalog_fetches(&memo, path, reference, &calls).await;
        }
        assert_eq!(calls.load(Ordering::SeqCst), 5);
    }

    #[tokio::test]
    async fn a_new_memo_fetches_again() {
        let calls = AtomicUsize::new(0);
        for _ in 0..2 {
            catalog_fetches(&CheckMemo::new(), None, None, &calls).await;
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_memo_served_error_is_still_redacted_by_the_caller() {
        let memo = CheckMemo::new();
        let token = Token::new("super-secret".into());
        for _ in 0..2 {
            let error = memo
                .default_branch("o/r", Some(&token), async {
                    Err(SourceError::Invalid("bad super-secret".into()))
                })
                .await
                .unwrap_err()
                .redacted(Some(&token));
            assert_eq!(error.to_string(), "bad [redacted]");
        }
    }
}
