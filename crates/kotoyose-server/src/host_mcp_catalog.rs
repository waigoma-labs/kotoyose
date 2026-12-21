//! Host の HTTP MCP の一覧 (`host_mcp_catalog`) を、`host-mcp-relay/1` を持つ Child にだけ送る。
//!
//! 送るのは hello の後と、設定が変わって一覧の digest が変わったとき。設定を書く経路は
//! `AppState::commit_config` と admin の reload の 2 つだけで、どちらも `AppState::publish_host_mcp_catalog`
//! を呼ぶ (経路ごとに判定を散らさない)。送った (接続の世代, digest) は Child ごとに覚え、同じ内容は送り直さない。
//!
//! 一覧には URL のスキーム・ホスト (と既定でないポート) とヘッダーの名前だけを載せる。
//! パス・クエリ・ユーザー情報・ヘッダーの値・秘密の参照は出さない。
use crate::child_hub::ChildHub;
use kotoyose_domain::{ConfigV2, McpServer};
use kotoyose_protocol::{
    Frame, HOST_MCP_CATALOG, HOST_MCP_RELAY_FEATURE, HostMcpCatalog, HostMcpOffer,
    MAX_HOST_MCP_OFFERS,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

/// 1 件の送信が詰まった Child に他の Child の配信を待たせない上限。
const SEND_TIMEOUT: Duration = Duration::from_secs(5);

/// URL のスキームとホスト (と既定でないポート)。http / https 以外やホストの無い URL は `None` (中継の対象外)。
pub(crate) fn origin(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str().filter(|host| !host.is_empty())?;
    Some(match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    })
}

/// Child の画面で確かめる項目 (name, origin, header_names) の SHA-256。
pub(crate) fn version(name: &str, origin: &str, header_names: &[String]) -> String {
    let body = serde_json::to_vec(&serde_json::json!([name, origin, header_names]))
        .expect("version input is json");
    hex::encode(Sha256::digest(body))
}

/// `config.mcps` の `McpServer::Http` だけを、名前順に `MAX_HOST_MCP_OFFERS` 件まで一覧にする。
pub(crate) fn offers(config: &ConfigV2) -> Vec<HostMcpOffer> {
    config
        .mcps
        .iter()
        .filter_map(|(name, server)| {
            let McpServer::Http { url, headers } = server else {
                return None;
            };
            let origin = origin(url)?;
            // BTreeMap なので名前順。
            let header_names: Vec<String> = headers.keys().cloned().collect();
            Some(HostMcpOffer {
                version: version(name, &origin, &header_names),
                name: name.clone(),
                // MCP の定義に説明は無い。Child の画面は origin とヘッダー名で確かめる。
                description: String::new(),
                origin,
                header_names,
                tools: Vec::new(),
                all_tools: true,
            })
        })
        .take(MAX_HOST_MCP_OFFERS)
        .collect()
}

/// 一覧の内容の digest。Host の fingerprint を含め、Host が変わった Child には送り直す。
fn digest(fingerprint: &str, offers: &[HostMcpOffer]) -> String {
    let body = serde_json::to_vec(&(fingerprint, offers)).expect("catalog is json");
    hex::encode(Sha256::digest(body))
}

/// 直近に公開された一覧と、Child ごとの送信済みの印。
#[derive(Default)]
pub(crate) struct HostMcpCatalogs {
    latest: Mutex<Vec<HostMcpOffer>>,
    /// Child 名 → (接続の世代 ID, 送った digest)。配信は 1 件ずつ直列にする。
    sent: tokio::sync::Mutex<HashMap<String, (String, String)>>,
}

impl HostMcpCatalogs {
    /// 起動時の設定から作る。hello がどの設定変更よりも先に来ても、今の設定の一覧を送れる。
    pub(crate) fn new(config: &ConfigV2) -> Self {
        Self {
            latest: Mutex::new(offers(config)),
            sent: Default::default(),
        }
    }

    /// 設定が確定したあとに呼ぶ。一覧を更新し、接続中で feature を持つ Child へ裏で配る。
    /// 同じ内容を受け取り済みの Child には送らない。fingerprint が無い (Child の受け付けが未起動) ときは配らない。
    pub(crate) fn publish(
        self: &Arc<Self>,
        hub: &Arc<ChildHub>,
        fingerprint: Option<String>,
        config: &ConfigV2,
    ) {
        *self.latest.lock().expect("host mcp catalog") = offers(config);
        let Some(fingerprint) = fingerprint else {
            return;
        };
        let (catalogs, hub) = (self.clone(), hub.clone());
        tokio::spawn(async move {
            let children = hub.names();
            catalogs
                .sent
                .lock()
                .await
                .retain(|child, _| children.contains(child));
            for child in children {
                catalogs.deliver(&hub, &child, &fingerprint).await;
            }
        });
    }

    /// hello の後に呼ぶ。この Child だけに裏で送る。
    pub(crate) fn hello(self: &Arc<Self>, hub: &Arc<ChildHub>, child: &str, fingerprint: &str) {
        let (catalogs, hub) = (self.clone(), hub.clone());
        let (child, fingerprint) = (child.to_owned(), fingerprint.to_owned());
        tokio::spawn(async move { catalogs.deliver(&hub, &child, &fingerprint).await });
    }

    /// feature を持つ接続中の Child に、直近の一覧を (送り済みでなければ) 送る。
    async fn deliver(&self, hub: &ChildHub, child: &str, fingerprint: &str) {
        let Some((id, outbox)) = hub.feature_target(child, HOST_MCP_RELAY_FEATURE) else {
            return;
        };
        // 直列の中で読む。古い一覧を持った配信が、新しい一覧の後に届かないようにする。
        let mut sent = self.sent.lock().await;
        let offers = self.latest.lock().expect("host mcp catalog").clone();
        let mark = (id, digest(fingerprint, &offers));
        if sent.get(child) == Some(&mark) {
            return;
        }
        let payload = serde_json::to_value(HostMcpCatalog {
            fingerprint: fingerprint.to_owned(),
            offers,
        })
        .expect("catalog is json");
        let frame = Frame {
            stream: 0,
            kind: HOST_MCP_CATALOG.into(),
            payload,
        };
        // 送れなかったときは印を付けない。次の hello・設定変更でもう一度送る。
        if matches!(
            tokio::time::timeout(SEND_TIMEOUT, outbox.send(frame)).await,
            Ok(Ok(()))
        ) {
            sent.insert(child.to_owned(), mark);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config(mcps: serde_json::Value) -> ConfigV2 {
        ConfigV2 {
            mcps: serde_json::from_value(mcps).unwrap(),
            ..ConfigV2::default()
        }
    }

    #[test]
    fn origin_keeps_only_scheme_host_and_a_non_default_port() {
        for (url, expected) in [
            (
                "https://mcp.example.com/a/b?q=1#f",
                Some("https://mcp.example.com"),
            ),
            (
                "https://u:p@mcp.example.com:8443/x",
                Some("https://mcp.example.com:8443"),
            ),
            ("http://127.0.0.1:80/x", Some("http://127.0.0.1")),
            ("http://[::1]:9000/x", Some("http://[::1]:9000")),
            ("ftp://example.com/x", None),
            ("file:///etc/passwd", None),
            ("not a url", None),
            ("https://", None),
        ] {
            assert_eq!(origin(url).as_deref(), expected, "{url}");
        }
    }

    #[test]
    fn version_depends_on_name_origin_and_header_names_only() {
        let names = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        let base = version("docs", "https://a.example.com", &names(&["Authorization"]));
        assert_eq!(base.len(), 64);
        assert_eq!(
            base,
            version("docs", "https://a.example.com", &names(&["Authorization"]))
        );
        for changed in [
            version("docs2", "https://a.example.com", &names(&["Authorization"])),
            version("docs", "https://b.example.com", &names(&["Authorization"])),
            version("docs", "https://a.example.com", &names(&["X-Key"])),
            version("docs", "https://a.example.com", &[]),
        ] {
            assert_ne!(base, changed);
        }
        // 名前と origin の境目を動かしても同じにならない。
        assert_ne!(version("ab", "c", &[]), version("a", "bc", &[]),);
    }

    #[test]
    fn offers_cut_at_the_shared_limit_in_name_order() {
        let mcps: serde_json::Map<String, serde_json::Value> = (0..MAX_HOST_MCP_OFFERS + 6)
            .map(|index| {
                (
                    format!("mcp-{index:03}"),
                    json!({"type": "http", "url": format!("https://h{index}.example.com/mcp")}),
                )
            })
            .collect();
        let offers = offers(&config(mcps.into()));
        assert_eq!(offers.len(), MAX_HOST_MCP_OFFERS);
        assert_eq!(offers[0].name, "mcp-000");
        assert_eq!(
            offers[MAX_HOST_MCP_OFFERS - 1].name,
            format!("mcp-{:03}", MAX_HOST_MCP_OFFERS - 1)
        );
    }

    #[test]
    fn only_http_servers_with_a_usable_url_are_offered() {
        let offers = offers(&config(json!({
            "http": {"type": "http", "url": "https://ok.example.com/mcp"},
            "stdio": {"type": "stdio", "command": "x"},
            "sse": {"type": "sse", "url": "https://sse.example.com/mcp"},
            "bad": {"type": "http", "url": "${SOME_URL}"},
        })));
        assert_eq!(
            offers.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(),
            ["http"]
        );
    }
}
