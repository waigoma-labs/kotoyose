//! Host の HTTP MCP の一覧 (`host_mcp_catalog`)。`host-mcp-relay/1` を持つ Child にだけ、hello の後と
//! 一覧の digest が変わったときに送る。値・パス・クエリは出さない。
use super::child_mtls::{Socket, TestHost, WAIT, identity, record, send};
use kotoyose_domain::{ConfigV2, PromptFile};
use kotoyose_protocol::{HOST_MCP_CATALOG, HOST_MCP_RELAY_FEATURE};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::timeout;

fn config(mcps: Value) -> ConfigV2 {
    let config = ConfigV2 {
        mcps: serde_json::from_value(mcps).unwrap(),
        ..ConfigV2::default()
    };
    config.validate().unwrap();
    config
}

fn remote() -> Value {
    json!({
        "remote": {"type": "http", "url": "https://user:pw@mcp.example.com:8443/secret/path?token=abc",
            "headers": {"X-Plain": "visible-value", "Authorization": "secret:tok"}},
        "local": {"type": "stdio", "command": "mcp-local", "env": {"API_KEY": "secret:env"}},
        "legacy": {"type": "sse", "url": "https://sse.example.com/events"}
    })
}

/// 動かす前の配信の回数。動かした後に `collect` で、配信の判定が終わるのを待って届いた分だけ読む。
struct Watch {
    runs: u64,
    sends: u64,
}

impl Watch {
    fn start(host: &TestHost) -> Self {
        Self {
            runs: host.state.host_mcp_catalog_runs(),
            sends: host.state.host_mcp_catalog_sends(),
        }
    }

    /// 配信の判定が `deliveries` 回終わるのを待ち、その間に送られた `host_mcp_catalog` を届いた順に返す。
    async fn collect(self, host: &TestHost, ws: &mut Socket, deliveries: u64) -> Vec<Value> {
        timeout(WAIT, async {
            while host.state.host_mcp_catalog_runs() < self.runs + deliveries {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("catalog delivery did not finish");
        let sent = host.state.host_mcp_catalog_sends() - self.sends;
        let mut found = Vec::new();
        while (found.len() as u64) < sent {
            let frame = super::child_mtls::recv(ws).await;
            if frame.kind == HOST_MCP_CATALOG {
                found.push(frame.payload);
            }
        }
        found
    }
}

async fn hello(ws: &mut Socket, features: &[&str]) {
    send(
        ws,
        0,
        "hello",
        json!({"protocol": 2, "features": features, "adapters": [], "mcp": []}),
    )
    .await;
    assert_eq!(super::child_mtls::recv(ws).await.kind, "hello_ok");
}

async fn started(config: ConfigV2) -> (TestHost, rcgen::CertifiedKey<rcgen::KeyPair>) {
    let child = identity();
    let host = TestHost::start_with(
        Some(json!({"children":[record(&child, false)],"codes":[]})),
        config,
    )
    .await;
    (host, child)
}

#[tokio::test]
async fn only_a_child_with_the_feature_gets_the_catalog_and_it_shows_no_values() {
    let (host, child) = started(config(remote())).await;
    let mut plain = host.connect(Some(&child)).await;
    let watch = Watch::start(&host);
    hello(&mut plain, &[]).await;
    assert!(watch.collect(&host, &mut plain, 1).await.is_empty());
    drop(plain);

    let mut ws = host.connect(Some(&child)).await;
    let watch = Watch::start(&host);
    hello(&mut ws, &[HOST_MCP_RELAY_FEATURE]).await;
    let received = watch.collect(&host, &mut ws, 1).await;
    assert_eq!(received.len(), 1, "{received:?}");
    let catalog = &received[0];
    assert_eq!(catalog["fingerprint"], host.registry().host_fingerprint);
    // stdio と旧 SSE は対象外。HTTP の 1 件だけ。
    let offers = catalog["offers"].as_array().unwrap();
    assert_eq!(offers.len(), 1);
    let offer = &offers[0];
    assert_eq!(offer["name"], "remote");
    assert_eq!(offer["origin"], "https://mcp.example.com:8443");
    assert_eq!(offer["header_names"], json!(["Authorization", "X-Plain"]));
    assert_eq!(offer["tools"], json!([]));
    assert_eq!(offer["all_tools"], true);
    assert!(offer["description"].is_string());
    let version = offer["version"].as_str().unwrap();
    assert!(version.len() == 64 && version.bytes().all(|b| b.is_ascii_hexdigit()));
    let text = catalog.to_string();
    for leaked in [
        "visible-value",
        "secret:tok",
        "secret:env",
        "/secret/path",
        "token=abc",
        "pw@",
        "user:",
        "mcp-local",
        "sse.example.com",
    ] {
        assert!(!text.contains(leaked), "{leaked} leaked: {text}");
    }
    drop(ws);
    host.finish().await;
}

#[tokio::test]
async fn a_config_change_resends_only_when_the_catalog_changes() {
    let (host, child) = started(config(remote())).await;
    let mut ws = host.connect(Some(&child)).await;
    let watch = Watch::start(&host);
    hello(&mut ws, &[HOST_MCP_RELAY_FEATURE]).await;
    let first = watch.collect(&host, &mut ws, 1).await;
    assert_eq!(first.len(), 1);
    let version = first[0]["offers"][0]["version"].clone();

    // MCP と関係の無い変更、ヘッダーの値だけの変更、パスだけの変更は、一覧が変わらないので送らない。
    let watch = Watch::start(&host);
    {
        let mut guard = host.state.config.write().await;
        guard.prompts.insert("p".into(), PromptFile::default());
        drop(guard);
        host.state.persist_config().await.unwrap();
    }
    assert!(
        watch.collect(&host, &mut ws, 1).await.is_empty(),
        "unrelated change"
    );
    let watch = Watch::start(&host);
    set_mcps(
        &host,
        json!({"remote": {"type": "http", "url": "https://user:pw@mcp.example.com:8443/other?x=1",
            "headers": {"X-Plain": "another-value", "Authorization": "secret:other"}}}),
    )
    .await;
    assert!(
        watch.collect(&host, &mut ws, 1).await.is_empty(),
        "values and paths only"
    );

    // ヘッダー名が変わると version が変わって、もう一度送る。
    let watch = Watch::start(&host);
    set_mcps(
        &host,
        json!({"remote": {"type": "http", "url": "https://mcp.example.com:8443/x",
            "headers": {"X-Other": "v"}}}),
    )
    .await;
    let second = watch.collect(&host, &mut ws, 1).await;
    assert_eq!(second.len(), 1);
    assert_eq!(second[0]["offers"][0]["header_names"], json!(["X-Other"]));
    assert_ne!(second[0]["offers"][0]["version"], version);

    // 消すと空の一覧を送る。
    let watch = Watch::start(&host);
    set_mcps(&host, json!({})).await;
    let third = watch.collect(&host, &mut ws, 1).await;
    assert_eq!(third.len(), 1);
    assert_eq!(third[0]["offers"], json!([]));
    drop(ws);
    host.finish().await;
}

async fn set_mcps(host: &TestHost, mcps: Value) {
    let mut guard = host.state.config.write().await;
    guard.mcps = serde_json::from_value(mcps).unwrap();
    drop(guard);
    host.state.persist_config().await.unwrap();
}

#[tokio::test]
async fn reload_sends_the_catalog_too() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yml");
    let first = config(remote());
    std::fs::write(&path, first.to_yaml_string().unwrap()).unwrap();
    let child = identity();
    let host = TestHost::start_at(
        Some(json!({"children":[record(&child, false)],"codes":[]})),
        first,
        Some(path.clone()),
    )
    .await;
    let mut ws = host.connect(Some(&child)).await;
    let watch = Watch::start(&host);
    hello(&mut ws, &[HOST_MCP_RELAY_FEATURE]).await;
    assert_eq!(watch.collect(&host, &mut ws, 1).await.len(), 1);

    let edited = config(json!({
        "remote": {"type": "http", "url": "https://mcp.example.com:8443/x"},
        "extra": {"type": "http", "url": "http://127.0.0.1:9000/mcp"}
    }));
    std::fs::write(&path, edited.to_yaml_string().unwrap()).unwrap();
    let watch = Watch::start(&host);
    super::child_mtls::admin_for_tests(&host, "POST", "/admin/reload").await;
    let received = watch.collect(&host, &mut ws, 1).await;
    assert_eq!(received.len(), 1, "{received:?}");
    let names: Vec<_> = received[0]["offers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|offer| offer["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["extra", "remote"]);
    assert_eq!(received[0]["offers"][0]["origin"], "http://127.0.0.1:9000");
    drop(ws);
    host.finish().await;
}

#[tokio::test]
async fn hello_mcp_names_are_kept_for_the_relay_routing() {
    let (host, child) = started(ConfigV2::default()).await;
    let mut ws = host.connect(Some(&child)).await;
    send(
        &mut ws,
        0,
        "hello",
        json!({"protocol": 2, "features": [], "mcp": [{"name": "docs", "description": "d"}, "plain", {"description": "no name"}, 7]}),
    )
    .await;
    assert_eq!(super::child_mtls::recv(&mut ws).await.kind, "hello_ok");
    let info = host.state.child_hub.child_info("win").unwrap();
    assert_eq!(info.mcp, ["docs", "plain"]);
    drop(ws);
    host.finish().await;
}
