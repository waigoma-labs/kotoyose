//! Host の HTTP MCP の一覧 (`host_mcp_catalog`) を、`host-mcp-relay/1` を持つ Child にだけ送る。
//!
//! 送るのは hello の後と、設定が変わって一覧の digest が変わったとき。設定を書く経路は
//! `AppState::commit_config` と admin の reload の 2 つだけで、どちらも `AppState::publish_host_mcp_catalog`
//! を呼ぶ (経路ごとに判定を散らさない)。送った (接続の世代, digest) は Child ごとに覚え、同じ内容は送り直さない。
//!
//! 一覧には URL のスキーム・ホスト (と既定でないポート) とヘッダーの名前だけを載せる。
//! パス・クエリ・ユーザー情報・ヘッダーの値・秘密の参照は出さない。
use crate::child_hub::ChildHub;
use kotoyose_domain::{ConfigV2, McpServer, delegation::RESERVED_MCP, valid_slug};
use kotoyose_protocol::{
    Frame, HOST_MCP_CATALOG, HOST_MCP_RELAY_FEATURE, HostMcpCatalog, HostMcpOffer,
    MAX_HOST_MCP_HEADER_NAME_BYTES, MAX_HOST_MCP_HEADER_NAMES, MAX_HOST_MCP_NAME_BYTES,
    MAX_HOST_MCP_OFFERS, MAX_HOST_MCP_ORIGIN_BYTES, encode_frame,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

/// 1 件の送信 (その Child の送信口が埋まっている間) を待つ上限。他の Child の配信は待たせない。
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

/// Child が受け付ける名前か。`/host-mcp/<name>` の経路に使える slug で、長さの上限内、予約名ではない。
fn name_fits(name: &str) -> bool {
    name.len() <= MAX_HOST_MCP_NAME_BYTES && valid_slug(name) && name != RESERVED_MCP
}

/// Child が受け付ける origin とヘッダー名か (件数と長さの上限、制御文字なし)。
/// 超えるものを送ると Child がその 1 件を捨てるので、Host も最初から送らない。
fn fields_fit(origin: &str, header_names: &[String]) -> bool {
    origin.len() <= MAX_HOST_MCP_ORIGIN_BYTES
        && !origin.chars().any(char::is_control)
        && header_names.len() <= MAX_HOST_MCP_HEADER_NAMES
        && header_names.iter().all(|name| {
            !name.is_empty()
                && name.len() <= MAX_HOST_MCP_HEADER_NAME_BYTES
                && !name.chars().any(char::is_control)
        })
}

/// 1 つの MCP を一覧の 1 件にする。HTTP MCP で、origin が取れ、名前・origin・ヘッダー名が Child の上限に
/// 収まるときだけ `Some`。`None` の MCP は Child に offer されないので、中継もできない。
pub(crate) fn offer(name: &str, server: &McpServer) -> Option<HostMcpOffer> {
    let McpServer::Http { url, headers } = server else {
        return None;
    };
    if !name_fits(name) {
        return None;
    }
    let origin = origin(url)?;
    // BTreeMap なので名前順。
    let header_names: Vec<String> = headers.keys().cloned().collect();
    if !fields_fit(&origin, &header_names) {
        return None;
    }
    Some(HostMcpOffer {
        version: version(name, &origin, &header_names),
        name: name.to_owned(),
        // MCP の定義に説明は無い。Child の画面は origin とヘッダー名で確かめる。
        description: String::new(),
        origin,
        header_names,
        tools: Vec::new(),
        all_tools: true,
    })
}

/// `config.mcps` の `McpServer::Http` のうち Child の上限に収まるものだけを、名前順に
/// `MAX_HOST_MCP_OFFERS` 件まで一覧にする。
pub(crate) fn offers(config: &ConfigV2) -> Vec<HostMcpOffer> {
    config
        .mcps
        .iter()
        .filter_map(|(name, server)| offer(name, server))
        .take(MAX_HOST_MCP_OFFERS)
        .collect()
}

/// 一覧の内容の digest。Host の fingerprint を含め、Host が変わった Child には送り直す。
fn digest(fingerprint: &str, offers: &[HostMcpOffer]) -> String {
    let body = serde_json::to_vec(&(fingerprint, offers)).expect("catalog is json");
    hex::encode(Sha256::digest(body))
}

/// 一覧のフレーム。1 レコードの上限 (`MAX_RECORD`) に収まらないときは、同じ fingerprint の空の一覧にする。
/// 空の一覧は Child の保存済みの一覧を置き換えるので、収まらない MCP は全部拒否側になる (古い一覧は残らない)。
fn catalog_frame(fingerprint: &str, offers: Vec<HostMcpOffer>) -> Frame {
    let frame = |offers| Frame {
        stream: 0,
        kind: HOST_MCP_CATALOG.into(),
        payload: serde_json::to_value(HostMcpCatalog {
            fingerprint: fingerprint.to_owned(),
            offers,
        })
        .expect("catalog is json"),
    };
    let full = frame(offers);
    if encode_frame(full.stream, &full.kind, &full.payload).is_ok() {
        return full;
    }
    tracing::warn!("host MCP catalog is too large to send; sending an empty one");
    frame(Vec::new())
}

/// Child ごとの送信済みの印 (接続の世代 ID, 送った digest)。送信はこの Child の分だけを直列にする。
type Mark = Arc<tokio::sync::Mutex<Option<(String, String)>>>;

/// 直近に公開された一覧と、Child ごとの送信済みの印。
#[derive(Default)]
pub(crate) struct HostMcpCatalogs {
    latest: Mutex<Vec<HostMcpOffer>>,
    /// Child 名 → 印。表のロックは引くときと掃除のときだけで、送信の間は持たない。
    marks: Mutex<HashMap<String, Mark>>,
    /// 配信の判定が終わった回数 (送らなかった場合も数える)。テストが完了を待つのに使う。
    runs: AtomicU64,
    /// 実際に送れた回数。
    sends: AtomicU64,
}

impl HostMcpCatalogs {
    /// 起動時の設定から作る。hello がどの設定変更よりも先に来ても、今の設定の一覧を送れる。
    pub(crate) fn new(config: &ConfigV2) -> Self {
        Self {
            latest: Mutex::new(offers(config)),
            ..Self::default()
        }
    }

    /// 結合テスト用: 配信の判定が終わった回数。
    pub(crate) fn runs(&self) -> u64 {
        self.runs.load(Ordering::SeqCst)
    }

    /// 結合テスト用: 一覧を送れた回数。
    pub(crate) fn sends(&self) -> u64 {
        self.sends.load(Ordering::SeqCst)
    }

    /// 設定が確定したあとに呼ぶ。一覧を更新し、接続中で feature を持つ Child へ裏で配る (Child ごとの task)。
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
        let children = hub.names();
        self.marks
            .lock()
            .expect("host mcp marks")
            .retain(|child, _| children.contains(child));
        for child in children {
            self.hello(hub, &child, &fingerprint);
        }
    }

    /// hello の後に呼ぶ。この Child だけに裏で送る。
    pub(crate) fn hello(self: &Arc<Self>, hub: &Arc<ChildHub>, child: &str, fingerprint: &str) {
        let (catalogs, hub) = (self.clone(), hub.clone());
        let (child, fingerprint) = (child.to_owned(), fingerprint.to_owned());
        tokio::spawn(async move {
            catalogs.deliver(&hub, &child, &fingerprint).await;
            catalogs.runs.fetch_add(1, Ordering::SeqCst);
        });
    }

    /// feature を持つ接続中の Child に、直近の一覧を (送り済みでなければ) 送る。
    async fn deliver(&self, hub: &ChildHub, child: &str, fingerprint: &str) {
        let Some((id, outbox)) = hub.feature_target(child, HOST_MCP_RELAY_FEATURE) else {
            return;
        };
        let mark = self
            .marks
            .lock()
            .expect("host mcp marks")
            .entry(child.to_owned())
            .or_default()
            .clone();
        // この Child の送信だけを直列にする。詰まった Child が待たせるのは、その Child の次の配信だけ。
        // 古い一覧を持った配信が新しい一覧の後に届かないよう、一覧はロックを取ってから読む。
        let mut sent = mark.lock().await;
        let offers = self.latest.lock().expect("host mcp catalog").clone();
        let now = (id, digest(fingerprint, &offers));
        if sent.as_ref() == Some(&now) {
            return;
        }
        let frame = catalog_frame(fingerprint, offers);
        // 送れなかったときは印を付けない。次の hello・設定変更でもう一度送る。
        if matches!(
            tokio::time::timeout(SEND_TIMEOUT, outbox.send(frame)).await,
            Ok(Ok(()))
        ) {
            *sent = Some(now);
            self.sends.fetch_add(1, Ordering::SeqCst);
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
            ("HTTPS://MCP.Example.COM/x", Some("https://mcp.example.com")),
            (
                "https://mcp.example.com:443/x",
                Some("https://mcp.example.com"),
            ),
            ("http://u:p@[::1]:80/", Some("http://[::1]")),
            (
                "https://münchen.example/x",
                Some("https://xn--mnchen-3ya.example"),
            ),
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

    #[test]
    fn version_matches_the_fixed_sha256_the_child_also_checks() {
        // Child の `host_mcp_tests.rs` にも同じ値がある。式を変えたら両方が落ちる。
        assert_eq!(
            version("docs", "https://example.com", &["Authorization".to_owned()]),
            "0b6593a31c3e308fdff3365da98de319eea7d68a67acf0ce271918295d9a934b"
        );
    }

    #[test]
    fn offers_leave_out_what_the_child_would_refuse() {
        let long_header = "H".repeat(MAX_HOST_MCP_HEADER_NAME_BYTES + 1);
        let many_headers: serde_json::Map<String, serde_json::Value> = (0
            ..=MAX_HOST_MCP_HEADER_NAMES)
            .map(|index| (format!("X-{index}"), json!("v")))
            .collect();
        let long_origin = format!(
            "https://{}.example.com/mcp",
            "a".repeat(MAX_HOST_MCP_ORIGIN_BYTES)
        );
        let exact_header = "H".repeat(MAX_HOST_MCP_HEADER_NAME_BYTES);
        let exact_headers: serde_json::Map<String, serde_json::Value> = (0
            ..MAX_HOST_MCP_HEADER_NAMES)
            .map(|index| (format!("X-{index}"), json!("v")))
            .collect();
        let mcps = json!({
            "ok": {"type": "http", "url": "https://ok.example.com/mcp"},
            "exact-name": {"type": "http", "url": "https://ok.example.com/mcp"},
            "headers-ok": {"type": "http", "url": "https://ok.example.com/mcp", "headers": exact_headers},
            "header-ok": {"type": "http", "url": "https://ok.example.com/mcp", "headers": {exact_header: "v"}},
            "long-header": {"type": "http", "url": "https://ok.example.com/mcp", "headers": {long_header: "v"}},
            "many-headers": {"type": "http", "url": "https://ok.example.com/mcp", "headers": many_headers},
            "long-origin": {"type": "http", "url": long_origin},
            "bad name": {"type": "http", "url": "https://ok.example.com/mcp"},
            "a..b": {"type": "http", "url": "https://ok.example.com/mcp"},
            "..": {"type": "http", "url": "https://ok.example.com/mcp"},
            "n".repeat(MAX_HOST_MCP_NAME_BYTES + 1): {"type": "http", "url": "https://ok.example.com/mcp"},
            "m".repeat(MAX_HOST_MCP_NAME_BYTES): {"type": "http", "url": "https://ok.example.com/mcp"},
        });
        let names: Vec<String> = offers(&config(mcps)).into_iter().map(|o| o.name).collect();
        assert_eq!(
            names,
            [
                "exact-name".to_owned(),
                "header-ok".to_owned(),
                "headers-ok".to_owned(),
                "m".repeat(MAX_HOST_MCP_NAME_BYTES),
                "ok".to_owned(),
            ]
        );
    }

    use crate::child_hub::ChildHelloInfo;
    use kotoyose_protocol::Frame as ProtocolFrame;
    use tokio::sync::mpsc;

    const FINGERPRINT: &str = "ab";

    fn connect(
        hub: &ChildHub,
        features: &[&str],
        capacity: usize,
    ) -> mpsc::Receiver<ProtocolFrame> {
        let (tx, rx) = mpsc::channel(capacity);
        hub.register_child_with_info(
            "win",
            tx,
            Some(ChildHelloInfo {
                features: features.iter().map(|f| (*f).into()).collect(),
                ..ChildHelloInfo::default()
            }),
        );
        rx
    }

    fn with_remote() -> ConfigV2 {
        config(json!({"remote": {"type": "http", "url": "https://mcp.example.com/mcp"}}))
    }

    #[tokio::test]
    async fn a_reconnecting_child_gets_the_same_catalog_again() {
        let catalogs = HostMcpCatalogs::new(&with_remote());
        let hub = ChildHub::default();
        let mut rx = connect(&hub, &[HOST_MCP_RELAY_FEATURE], 8);
        catalogs.deliver(&hub, "win", FINGERPRINT).await;
        assert_eq!(rx.try_recv().unwrap().kind, HOST_MCP_CATALOG);
        // 同じ接続には同じ内容を送り直さない。
        catalogs.deliver(&hub, "win", FINGERPRINT).await;
        assert!(rx.try_recv().is_err());
        // 再接続 (新しい世代) には、digest が同じでも送る。
        let mut rx = connect(&hub, &[HOST_MCP_RELAY_FEATURE], 8);
        catalogs.deliver(&hub, "win", FINGERPRINT).await;
        assert_eq!(rx.try_recv().unwrap().kind, HOST_MCP_CATALOG);
        assert_eq!(catalogs.sends(), 2);
    }

    /// 64 件それぞれが、上限ちょうどの長さのヘッダー名を上限の数だけ持つ設定。
    fn oversized() -> ConfigV2 {
        let mcps: serde_json::Map<String, serde_json::Value> = (0..MAX_HOST_MCP_OFFERS)
            .map(|index| {
                let headers: serde_json::Map<String, serde_json::Value> = (0..MAX_HOST_MCP_HEADER_NAMES)
                    .map(|header| {
                        let name = format!("{header:03}-{}", "H".repeat(MAX_HOST_MCP_HEADER_NAME_BYTES - 4));
                        (name, json!("v"))
                    })
                    .collect();
                (
                    format!("mcp-{index:03}"),
                    json!({"type": "http", "url": format!("https://h{index}.example.com/mcp"), "headers": headers}),
                )
            })
            .collect();
        config(mcps.into())
    }

    #[test]
    fn every_offer_fits_the_limits_yet_the_whole_catalog_can_exceed_one_record() {
        let all = offers(&oversized());
        assert_eq!(all.len(), MAX_HOST_MCP_OFFERS);
        let payload = serde_json::to_value(HostMcpCatalog {
            fingerprint: FINGERPRINT.into(),
            offers: all,
        })
        .unwrap();
        assert!(encode_frame(0, HOST_MCP_CATALOG, &payload).is_err());
    }

    #[tokio::test]
    async fn a_catalog_over_one_record_is_sent_as_an_empty_one_and_marked_sent() {
        let catalogs = HostMcpCatalogs::new(&oversized());
        let hub = ChildHub::default();
        let mut rx = connect(&hub, &[HOST_MCP_RELAY_FEATURE], 8);
        catalogs.deliver(&hub, "win", FINGERPRINT).await;
        let frame = rx.try_recv().unwrap();
        assert_eq!(frame.kind, HOST_MCP_CATALOG);
        // 同じ fingerprint の空の一覧 (Child の古い一覧を置き換える)。
        assert_eq!(frame.payload["fingerprint"], FINGERPRINT);
        assert_eq!(frame.payload["offers"], json!([]));
        assert!(encode_frame(frame.stream, &frame.kind, &frame.payload).is_ok());
        assert_eq!(catalogs.sends(), 1);
        // 送ったと記録するので、同じ内容は毎回送り直さない。
        catalogs.deliver(&hub, "win", FINGERPRINT).await;
        assert!(rx.try_recv().is_err());
        assert_eq!(catalogs.sends(), 1);
        // 収まる設定に直すと、一覧が送られる。
        let catalogs = HostMcpCatalogs::new(&with_remote());
        catalogs.deliver(&hub, "win", FINGERPRINT).await;
        let frame = rx.try_recv().unwrap();
        assert_eq!(frame.payload["offers"][0]["name"], "remote");
    }

    #[tokio::test]
    async fn a_child_without_the_feature_gets_nothing_even_after_a_config_change() {
        let catalogs = Arc::new(HostMcpCatalogs::new(&ConfigV2::default()));
        let hub = Arc::new(ChildHub::default());
        let mut rx = connect(&hub, &[], 8);
        catalogs.hello(&hub, "win", FINGERPRINT);
        catalogs.publish(&hub, Some(FINGERPRINT.into()), &with_remote());
        // hello の配信と、publish が起こした配信の 2 つが、送らずに終わるまで待つ。
        while catalogs.runs() < 2 {
            tokio::task::yield_now().await;
        }
        assert!(rx.try_recv().is_err());
        assert_eq!(catalogs.sends(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_send_leaves_no_mark_so_the_next_trigger_sends() {
        let catalogs = HostMcpCatalogs::new(&with_remote());
        let hub = ChildHub::default();
        // 送信口が埋まっていて、待ち時間の中で空かない。
        let mut rx = connect(&hub, &[HOST_MCP_RELAY_FEATURE], 1);
        hub.send(
            "win",
            ProtocolFrame {
                stream: 0,
                kind: "filler".into(),
                payload: json!({}),
            },
        )
        .await
        .unwrap();
        catalogs.deliver(&hub, "win", FINGERPRINT).await;
        assert_eq!(catalogs.sends(), 0);
        assert_eq!(rx.try_recv().unwrap().kind, "filler");
        // 印が無いので、次の配信は同じ接続にもう一度送る。
        catalogs.deliver(&hub, "win", FINGERPRINT).await;
        assert_eq!(rx.try_recv().unwrap().kind, HOST_MCP_CATALOG);
        assert_eq!(catalogs.sends(), 1);
        // 閉じた送信口への失敗でも印を付けない。
        let rx = connect(&hub, &[HOST_MCP_RELAY_FEATURE], 1);
        drop(rx);
        catalogs.deliver(&hub, "win", FINGERPRINT).await;
        assert_eq!(catalogs.sends(), 1);
    }

    #[tokio::test]
    async fn a_stuck_child_does_not_hold_back_another_child() {
        let catalogs = Arc::new(HostMcpCatalogs::new(&with_remote()));
        let hub = Arc::new(ChildHub::default());
        let (stuck_tx, _stuck_rx) = mpsc::channel(1);
        let (fine_tx, mut fine_rx) = mpsc::channel(8);
        let info = || {
            Some(ChildHelloInfo {
                features: vec![HOST_MCP_RELAY_FEATURE.into()],
                ..ChildHelloInfo::default()
            })
        };
        hub.register_child_with_info("stuck", stuck_tx, info());
        hub.register_child_with_info("fine", fine_tx, info());
        hub.send(
            "stuck",
            ProtocolFrame {
                stream: 0,
                kind: "filler".into(),
                payload: json!({}),
            },
        )
        .await
        .unwrap();
        catalogs.publish(&hub, Some(FINGERPRINT.into()), &with_remote());
        // 詰まった Child の 5 秒の待ちより前に、もう一方へ届く。
        let frame = tokio::time::timeout(Duration::from_secs(2), fine_rx.recv())
            .await
            .expect("not held back by the stuck child")
            .unwrap();
        assert_eq!(frame.kind, HOST_MCP_CATALOG);
    }

    #[tokio::test]
    async fn publish_without_a_fingerprint_only_updates_the_list() {
        let catalogs = Arc::new(HostMcpCatalogs::new(&ConfigV2::default()));
        let hub = Arc::new(ChildHub::default());
        let mut rx = connect(&hub, &[HOST_MCP_RELAY_FEATURE], 8);
        catalogs.publish(&hub, None, &with_remote());
        assert_eq!(catalogs.runs(), 0);
        assert!(rx.try_recv().is_err());
        // 次の配信 (hello など) は更新後の一覧を送る。
        catalogs.deliver(&hub, "win", FINGERPRINT).await;
        let frame = rx.try_recv().unwrap();
        assert_eq!(frame.payload["offers"][0]["name"], "remote");
    }

    fn state_with_registry(
        config_path: Option<std::path::PathBuf>,
    ) -> (Arc<crate::AppState>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(
            ConfigV2::default(),
            config_path,
            kotoyose_storage::StoragePool::memory(),
            crate::AdminAuthConfig::new("admin", None),
            None,
        );
        *state.child_registry.write().unwrap() = Some(Arc::new(
            crate::child_registry::ChildRegistry::open(dir.path().into(), FINGERPRINT.into())
                .unwrap(),
        ));
        (state, dir)
    }

    #[tokio::test]
    async fn a_failed_commit_does_not_publish_and_a_successful_one_does() {
        let missing = std::env::temp_dir()
            .join(format!("kotoyose-missing-{}", std::process::id()))
            .join("config.yml");
        let (state, _dir) = state_with_registry(Some(missing));
        let mut rx = connect(&state.child_hub, &[HOST_MCP_RELAY_FEATURE], 8);
        assert!(state.commit_config(with_remote()).await.is_err());
        assert!(state.host_mcp_catalogs.latest.lock().unwrap().is_empty());
        assert_eq!(state.host_mcp_catalogs.runs(), 0);
        assert!(rx.try_recv().is_err());

        let (state, _dir) = state_with_registry(None);
        let mut rx = connect(&state.child_hub, &[HOST_MCP_RELAY_FEATURE], 8);
        state.commit_config(with_remote()).await.unwrap();
        let frame = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame.kind, HOST_MCP_CATALOG);
        assert_eq!(frame.payload["fingerprint"], FINGERPRINT);
    }
}
