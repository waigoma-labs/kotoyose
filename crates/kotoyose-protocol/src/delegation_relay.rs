//! Child の委譲 MCP 専用フレーム。要求 ID は接続内で照合する。
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const FEATURE: &str = "delegation-relay/1";
pub const REQUEST: &str = "mcp_relay";
pub const RESULT: &str = "mcp_relay_result";
pub const CANCEL: &str = "mcp_relay_cancel";

/// Host の Axum Bytes デフォルト上限に合わせる。
pub const MAX_BODY: usize = 2 * 1024 * 1024;
/// Base64 化した本文とフレームのメタデータを収める。メタデータには、JSON エスケープで 2 倍になる最大長の
/// 応答ヘッダー (`content_type` と `headers` の 2 つの content-type、mcp-session-id) を含む。
pub const MAX_RELAY_RECORD: usize = MAX_BODY.div_ceil(3) * 4 + 8192;
pub const MAX_IN_FLIGHT: usize = 16;

/// 委譲の grant (`kyd_`) のトークン接頭辞。`mcp` を持たない要求だけに使える。
pub const DELEGATION_TOKEN_PREFIX: &str = "kyd_";
/// `kyh_` トークンの長さの上限 (バイト)。Host が発行するのは 68 バイトで、Child はこれを超えるトークンを
/// 受け付けない。`MAX_RELAY_RECORD` の余白の計算も、この長さのトークンを前提にする。
pub const MAX_HOST_MCP_TOKEN_BYTES: usize = 256;
/// Host MCP の中継のトークン (`kyh_`) の接頭辞。`mcp` を持つ要求だけに使える。伏せ字の対象にもする。
pub const HOST_MCP_TOKEN_PREFIX: &str = "kyh_";
/// turn の payload で Host MCP の中継を渡す項目名。
pub const HOST_MCPS_KEY: &str = "host_mcps";
/// turn の payload で、Claude CLI 自身の裏実行を止めるよう伝える項目名 (値は true)。無ければ止めない。
/// この項目を知らない Child は読み飛ばし、今までどおり動く。
pub const DISABLE_BACKGROUND_TASKS_KEY: &str = "disable_background_tasks";
/// `RelayRequest.method` の既定値と、Host が中継するもう 1 つのメソッド。
pub const METHOD_POST: &str = "POST";
pub const METHOD_DELETE: &str = "DELETE";
/// `RelayRequest.headers` に載せられる名前 (小文字)。Host はこれ以外を捨て、設定 (Host) に同名があれば使わない。
pub const REQUEST_HEADERS: [&str; 4] = [
    "content-type",
    "accept",
    "mcp-session-id",
    "mcp-protocol-version",
];
/// Child → 上流の要求ヘッダーの値の長さの上限 (バイト)。超える値は捨てる。
pub const MAX_REQUEST_HEADER_VALUE: usize = 256;
/// 上流 → Child の応答ヘッダー (`mcp-session-id` は JWT 形式のこともある) の値の長さの上限 (バイト)。超える値は返さない。
/// 結果のフレームが `MAX_RELAY_RECORD` に収まる最悪値の計算に使う。
pub const MAX_RESULT_HEADER_VALUE: usize = 1024;
/// 要求ヘッダー `name` (小文字) の値の長さの上限。`mcp-session-id` だけは応答側と同じ長さまで許す
/// (上流が JWT 形式の session id を発行することがあり、そのまま送り返す必要がある)。
pub fn max_request_header_value(name: &str) -> usize {
    if name.eq_ignore_ascii_case("mcp-session-id") {
        MAX_RESULT_HEADER_VALUE
    } else {
        MAX_REQUEST_HEADER_VALUE
    }
}
/// `RelayResult.headers` に載る名前 (小文字)。
pub const RESULT_HEADERS: [&str; 2] = ["content-type", "mcp-session-id"];

pub fn carries_body(kind: &str) -> bool {
    matches!(kind, REQUEST | RESULT)
}

#[derive(Serialize, Deserialize)]
pub struct TurnDelegation {
    pub token: String,
}

/// turn の payload の `host_mcps`。Host が turn ごとに発行した `kyh_` トークンと、中継を許す Host の MCP の名前。
/// `host-mcp-relay/1` を持たない Child には送らない。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnHostMcps {
    pub token: String,
    pub names: Vec<String>,
}

fn default_method() -> String {
    METHOD_POST.into()
}

fn is_post(method: &String) -> bool {
    method == METHOD_POST
}

/// Child から Host への中継要求。新しい項目はすべて省略でき、古い相手とは従来の形のまま読み書きできる。
#[derive(Serialize, Deserialize)]
pub struct RelayRequest {
    pub id: u64,
    pub token: String,
    pub body: String,
    /// 中継先の Host の MCP の名前。あれば `kyh_` トークンの要求、無ければ `kyd_` の委譲の要求。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<String>,
    /// `POST` (既定) か `DELETE`。それ以外 (GET を含む) は Host が 405 にする。
    #[serde(default = "default_method", skip_serializing_if = "is_post")]
    pub method: String,
    /// 許可リスト (`REQUEST_HEADERS`) の名前だけを Host が使う。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
}

impl RelayRequest {
    /// 委譲の要求 (`kyd_`、`mcp` なし、POST)。
    pub fn new(id: u64, token: String, body: String) -> Self {
        Self {
            id,
            token,
            body,
            mcp: None,
            method: default_method(),
            headers: BTreeMap::new(),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct RelayResult {
    pub id: u64,
    pub status: u16,
    pub body: String,
    pub content_type: Option<String>,
    /// `RESULT_HEADERS` の名前だけ (`content-type` は `content_type` と同じ値)。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize)]
pub struct RelayCancel {
    pub id: u64,
}

pub fn encode_body(body: &[u8]) -> String {
    STANDARD.encode(body)
}

pub fn decode_body(body: &str) -> Option<Vec<u8>> {
    if body.len() > MAX_BODY.div_ceil(3) * 4 {
        return None;
    }
    STANDARD
        .decode(body)
        .ok()
        .filter(|bytes| bytes.len() <= MAX_BODY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode_frame, encode_frame};

    #[test]
    fn binary_body_round_trips_at_the_limit() {
        let body = vec![0xff; MAX_BODY];
        let payload = serde_json::json!(RelayRequest::new(
            1,
            "kyd_fixture".into(),
            encode_body(&body)
        ));
        let bytes = encode_frame(0, REQUEST, &payload).unwrap();
        let frame = decode_frame(&bytes).unwrap();
        assert_eq!(
            decode_body(frame.payload["body"].as_str().unwrap()),
            Some(body)
        );
        assert!(encode_frame(0, "unrelated", &payload).is_err());
        assert!(decode_body(&encode_body(&vec![0; MAX_BODY + 1])).is_none());
        assert!(decode_body("invalid base64").is_none());
    }

    #[test]
    fn only_the_session_id_may_be_longer_than_the_other_request_headers() {
        assert_eq!(
            max_request_header_value("mcp-session-id"),
            MAX_RESULT_HEADER_VALUE
        );
        assert_eq!(
            max_request_header_value("Mcp-Session-Id"),
            MAX_RESULT_HEADER_VALUE
        );
        for name in ["content-type", "accept", "mcp-protocol-version"] {
            assert_eq!(max_request_header_value(name), MAX_REQUEST_HEADER_VALUE);
        }
        assert!(REQUEST_HEADERS.contains(&"mcp-session-id"));
    }

    #[test]
    fn a_full_body_with_worst_case_request_headers_fits_the_record() {
        // `"` is escaped to `\"` in JSON, so it doubles. The names and token are at their longest too.
        let mut request = RelayRequest::new(
            u64::MAX,
            format!(
                "{HOST_MCP_TOKEN_PREFIX}{}",
                "\\".repeat(MAX_HOST_MCP_TOKEN_BYTES - HOST_MCP_TOKEN_PREFIX.len())
            ),
            encode_body(&vec![0xff; MAX_BODY]),
        );
        request.mcp = Some("m".repeat(128));
        request.method = METHOD_DELETE.into();
        for name in REQUEST_HEADERS {
            request
                .headers
                .insert(name.into(), "\"".repeat(max_request_header_value(name)));
        }
        let payload = serde_json::json!(request);
        let bytes = encode_frame(0, REQUEST, &payload).unwrap();
        assert!(bytes.len() <= MAX_RELAY_RECORD, "{}", bytes.len());
        assert!(decode_frame(&bytes).is_ok());
    }

    #[test]
    fn frames_without_the_new_fields_still_read_and_write() {
        let old: RelayRequest =
            serde_json::from_str(r#"{"id":3,"token":"kyd_x","body":""}"#).unwrap();
        assert_eq!(
            (old.mcp.as_deref(), old.method.as_str(), old.headers.len()),
            (None, "POST", 0)
        );
        // 委譲の要求は従来と同じ形で書き出す。
        assert_eq!(
            serde_json::to_value(RelayRequest::new(3, "kyd_x".into(), String::new())).unwrap(),
            serde_json::json!({"id":3,"token":"kyd_x","body":""})
        );
        let result: RelayResult =
            serde_json::from_str(r#"{"id":3,"status":200,"body":"","content_type":null}"#).unwrap();
        assert!(result.headers.is_empty());
        assert_eq!(
            serde_json::to_value(&result).unwrap(),
            serde_json::json!({"id":3,"status":200,"body":"","content_type":null})
        );
        let relay: RelayRequest = serde_json::from_str(
            r#"{"id":4,"token":"kyh_x","body":"","mcp":"docs","method":"DELETE","headers":{"accept":"a"}}"#,
        )
        .unwrap();
        assert_eq!(relay.mcp.as_deref(), Some("docs"));
        assert_eq!(relay.method, "DELETE");
        assert_eq!(relay.headers["accept"], "a");
    }
}
