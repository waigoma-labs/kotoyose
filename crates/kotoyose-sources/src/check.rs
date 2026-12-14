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

/// 確認は逐次なので、取得中も鎖を持ち続けて同じ鍵の重複取得を防ぐ。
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
