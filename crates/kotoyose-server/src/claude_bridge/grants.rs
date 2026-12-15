//! turn ごとの bridge トークン (`kyb_`)。委譲の `TurnGrants` とは分け、候補の出力ストリームと寿命を揃える。
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

/// トークンの接頭辞。伏せ字の対象 (`kotoyose-runtime::redact`) と揃える。
pub(crate) const TOKEN_PREFIX: &str = "kyb_";

/// 1 turn に発行したトークンと、その行き先。行き先は変換口の経路 (次の作業) が読む。
#[allow(dead_code)]
#[derive(Debug)]
pub(crate) struct BridgeGrant {
    pub token: String,
    /// 変換先の接続名。
    pub upstream: String,
    /// turn のモデル ID。
    pub model: String,
}

/// 発行済みトークンの一覧。
#[derive(Debug, Default)]
pub(crate) struct BridgeGrants {
    grants: RwLock<HashMap<String, Arc<BridgeGrant>>>,
}

impl BridgeGrants {
    /// トークンを発行する。札を drop するとトークンは失効する。
    pub(crate) fn issue(self: &Arc<Self>, upstream: &str, model: &str) -> BridgeLease {
        let token = format!(
            "{TOKEN_PREFIX}{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let grant = Arc::new(BridgeGrant {
            token: token.clone(),
            upstream: upstream.to_owned(),
            model: model.to_owned(),
        });
        self.grants
            .write()
            .expect("bridge grants")
            .insert(token, grant.clone());
        BridgeLease {
            grant,
            store: self.clone(),
        }
    }

    pub(crate) fn lookup(&self, token: &str) -> Option<Arc<BridgeGrant>> {
        self.grants
            .read()
            .expect("bridge grants")
            .get(token)
            .cloned()
    }

    pub(crate) fn revoke(&self, token: &str) {
        self.grants.write().expect("bridge grants").remove(token);
    }
}

/// トークンの寿命を持つ札。drop で失効する。
#[derive(Debug)]
pub(crate) struct BridgeLease {
    grant: Arc<BridgeGrant>,
    store: Arc<BridgeGrants>,
}

impl BridgeLease {
    pub(crate) fn token(&self) -> &str {
        &self.grant.token
    }
}

impl Drop for BridgeLease {
    fn drop(&mut self) {
        self.store.revoke(&self.grant.token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_revokes_on_drop() {
        let grants = Arc::new(BridgeGrants::default());
        let lease = grants.issue("glm", "glm-5.4");
        let token = lease.token().to_owned();
        assert!(token.starts_with("kyb_") && token.len() == 4 + 64);
        let grant = grants.lookup(&token).expect("issued");
        assert_eq!(
            (grant.upstream.as_str(), grant.model.as_str()),
            ("glm", "glm-5.4")
        );
        drop(lease);
        assert!(grants.lookup(&token).is_none());
    }
}
