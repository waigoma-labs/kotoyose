//! Child の turn から Host の HTTP MCP を呼ぶ中継 (`kyh_` トークン)。
//!
//! 委譲の中継 (`child_delegation`) と同じ `mcp_relay` フレームに乗り、`mcp` を持つ要求だけがここへ来る。
//! 毎回、トークンが `kyh_` で、要求元の Child・接続の世代と一致し、`mcp` がその turn に許した名前であることを確かめる。
//! 外れたら 403 で、上流 (Host の MCP) には何も送らない。
//!
//! 上流へは Host で解決したヘッダー (`secret:` 込み) と、許可リストのヘッダーだけを付けて POST / DELETE を転送する。
//! GET (サーバーからの通知の待ち受け) は中継しない。応答が SSE のときは、要求の JSON-RPC `id` に対応する応答が
//! すべて届いた時点で 1 つの JSON にまとめて返す。エラー文には URL もヘッダーの値も入れない。
//! 上流の応答の本文からは、その MCP の明示した秘密値 (`secret:` の解決値・ヘッダーの直接値) だけを伏せてから返す。
use crate::{mcp, state::AppState};
use axum::http::StatusCode;
use kotoyose_domain::McpServer;
use kotoyose_protocol::delegation_relay::*;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::watch;

/// 上流への接続の上限。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// 上流へ要求を送ってから応答がまとまるまでの上限 (道具の実行を含む)。
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// 1 つのトークン (1 turn) が同時に持てる要求の数。超えた要求は 429 で返す (リンクは切らない)。
const MAX_PER_TOKEN: usize = 4;
/// JSON-RPC のバッチの件数の上限。超えたら 400。
const MAX_BATCH: usize = 32;
/// 伏せる秘密値の最短の長さ (文字数)。出力の伏せ字 (`Redactor`) と同じ。
const MIN_SECRET_CHARS: usize = 8;
/// 伏せた箇所の置換文字列。
const REDACTED: &str = "[REDACTED]";
/// 出力から伏せる対象に入れないヘッダー名 (値が公開の定型文で、伏せると出力が壊れる)。
const PUBLIC_HEADERS: [&str; 4] = [
    "accept",
    "content-type",
    "mcp-protocol-version",
    "user-agent",
];

// ---------------------------------------------------------------------------
// トークンの表

/// turn ごとの `kyh_` トークンの表 (委譲の `Bindings` とは別)。
#[derive(Default, Clone)]
pub(crate) struct HostMcpTokens(Arc<Mutex<HashMap<String, Binding>>>);

struct Binding {
    child: String,
    generation: String,
    allowed_mcps: BTreeSet<String>,
    ended: watch::Receiver<()>,
    in_flight: Arc<AtomicUsize>,
}

/// 認可された要求 1 件。持っている間だけ、そのトークンの同時実行の枠を使う。
pub(crate) struct Access {
    ended: watch::Receiver<()>,
    _slot: Slot,
}

struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// turn の出力ストリームと寿命を揃える札。drop でトークンが無効になり、実行中の要求も止まる。
pub(crate) struct HostMcpBinding {
    tokens: HostMcpTokens,
    token: String,
    _lifetime: watch::Sender<()>,
}

impl HostMcpTokens {
    pub(crate) fn bind(
        &self,
        token: &str,
        child: &str,
        generation: &str,
        allowed_mcps: BTreeSet<String>,
    ) -> HostMcpBinding {
        let (lifetime, ended) = watch::channel(());
        self.0.lock().unwrap().insert(
            token.into(),
            Binding {
                child: child.into(),
                generation: generation.into(),
                allowed_mcps,
                ended,
                in_flight: Arc::default(),
            },
        );
        HostMcpBinding {
            tokens: self.clone(),
            token: token.into(),
            _lifetime: lifetime,
        }
    }

    /// トークン・Child・接続の世代・MCP の名前がすべて結び付きと一致するときだけ通す (外れたら 403)。
    /// 1 トークンの同時実行が `MAX_PER_TOKEN` を超える要求は 429。
    pub(crate) fn authorize(
        &self,
        token: &str,
        child: &str,
        generation: &str,
        mcp: &str,
    ) -> Result<Access, StatusCode> {
        if !token.starts_with(HOST_MCP_TOKEN_PREFIX) {
            return Err(StatusCode::FORBIDDEN);
        }
        let tokens = self.0.lock().unwrap();
        let binding = tokens
            .get(token)
            .filter(|binding| {
                binding.child == child
                    && binding.generation == generation
                    && binding.allowed_mcps.contains(mcp)
            })
            .ok_or(StatusCode::FORBIDDEN)?;
        if binding.in_flight.fetch_add(1, Ordering::SeqCst) >= MAX_PER_TOKEN {
            binding.in_flight.fetch_sub(1, Ordering::SeqCst);
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        Ok(Access {
            ended: binding.ended.clone(),
            _slot: Slot(binding.in_flight.clone()),
        })
    }
}

impl Drop for HostMcpBinding {
    fn drop(&mut self) {
        self.tokens.0.lock().unwrap().remove(&self.token);
    }
}

/// turn ごとの `kyh_` トークンを作る。
pub(crate) fn new_token() -> String {
    format!(
        "{HOST_MCP_TOKEN_PREFIX}{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

// ---------------------------------------------------------------------------
// 要求の処理

/// 上流の時間切れと応答の大きさの上限。
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    pub timeout: Duration,
    pub max_body: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            timeout: UPSTREAM_TIMEOUT,
            max_body: MAX_BODY,
        }
    }
}

/// 呼び出し側 (Child) に返す失敗。文は固定で、URL もヘッダーの値も含まない。
#[derive(Debug)]
pub(crate) struct Failure {
    status: StatusCode,
    message: &'static str,
}

impl Failure {
    const fn new(status: StatusCode, message: &'static str) -> Self {
        Self { status, message }
    }
}

/// `accept` の同期の判定結果 (`authorization`) を受けて 1 件の要求を処理する。
/// 認可されなければその状態 (403 / 429) を返し、上流へは何も送らない。
pub(crate) async fn dispatch(
    state: Arc<AppState>,
    request: RelayRequest,
    authorization: Result<Access, StatusCode>,
    limits: Limits,
) -> RelayResult {
    let id = request.id;
    let access = match authorization {
        Ok(access) if request.token.starts_with(HOST_MCP_TOKEN_PREFIX) => access,
        Ok(_) => return status_only(id, StatusCode::FORBIDDEN),
        Err(status) => return status_only(id, status),
    };
    let mut ended = access.ended.clone();
    let Some(name) = request.mcp.as_deref() else {
        return status_only(id, StatusCode::FORBIDDEN);
    };
    if !matches!(request.method.as_str(), METHOD_POST | METHOD_DELETE) {
        return status_only(id, StatusCode::METHOD_NOT_ALLOWED);
    }
    let Some(body) = decode_body(&request.body) else {
        return status_only(id, StatusCode::BAD_REQUEST);
    };
    let rpc_id = single_request_id(&request.method, &body);
    tokio::select! {
        biased;
        _ = ended.changed() => failure(
            id,
            Failure::new(StatusCode::GONE, "Host MCP turn ended"),
            rpc_id,
        ),
        result = async {
            let upstream = match resolve(&state, name).await {
                Ok(upstream) => upstream,
                Err(error) => return failure(id, error, rpc_id.clone()),
            };
            forward(&upstream, id, &request.method, &request.headers, body, limits).await
        } => result,
    }
}

/// 設定の `name` を解決し (`secret:` を含む)、上流の URL とヘッダーを組む。
async fn resolve(state: &AppState, name: &str) -> Result<Upstream, Failure> {
    let server = state.config.read().await.mcps.get(name).cloned();
    let Some(mut server @ McpServer::Http { .. }) = server else {
        return Err(Failure::new(
            StatusCode::NOT_FOUND,
            "the MCP is not an HTTP MCP on the Host",
        ));
    };
    let resolved = mcp::resolve_secrets(state, name, &mut server)
        .await
        .map_err(|_| {
            Failure::new(
                StatusCode::BAD_GATEWAY,
                "the MCP's secrets could not be resolved",
            )
        })?;
    let McpServer::Http { url, headers } = &server else {
        unreachable!("checked above")
    };
    Ok(Upstream::new(url, headers)?
        .with_secrets(resolved.into_iter().chain(header_secrets(&server))))
}

/// 解決済みの MCP のヘッダーの値のうち、出力から伏せる対象 (公開の定型文のヘッダーは除く)。
/// 中継する turn の `output_secrets` と、上流の応答の本文の伏せ字の両方が使う。
///
/// 既知の制限: `output_secrets` は turn の準備のときの値で、turn の途中で秘密を入れ替えても
/// 新しい値は伏せられない (応答の本文は要求ごとに解決した新しい値で伏せる)。
pub(crate) fn header_secrets(server: &McpServer) -> Vec<String> {
    let McpServer::Http { headers, .. } = server else {
        return Vec::new();
    };
    headers
        .iter()
        .filter(|(name, _)| !PUBLIC_HEADERS.contains(&name.to_ascii_lowercase().as_str()))
        .map(|(_, value)| value.clone())
        .collect()
}

/// 解決済みの上流。URL は http / https だけ。
pub(crate) struct Upstream {
    url: reqwest::Url,
    headers: reqwest::header::HeaderMap,
    /// 応答の本文から伏せる、この MCP の明示した秘密値 (生の形と JSON エスケープした形)。長いものから。
    secrets: Vec<String>,
}

impl Upstream {
    pub(crate) fn new(url: &str, headers: &BTreeMap<String, String>) -> Result<Self, Failure> {
        let url = reqwest::Url::parse(url)
            .map_err(|_| Failure::new(StatusCode::BAD_GATEWAY, "the MCP URL is invalid"))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(Failure::new(
                StatusCode::BAD_GATEWAY,
                "the MCP URL must use http or https",
            ));
        }
        let invalid = || Failure::new(StatusCode::BAD_GATEWAY, "the MCP headers are invalid");
        let mut map = reqwest::header::HeaderMap::new();
        for (key, value) in headers {
            let name =
                reqwest::header::HeaderName::from_bytes(key.as_bytes()).map_err(|_| invalid())?;
            let mut value = reqwest::header::HeaderValue::from_str(value).map_err(|_| invalid())?;
            value.set_sensitive(true);
            map.insert(name, value);
        }
        Ok(Self {
            url,
            headers: map,
            secrets: Vec::new(),
        })
    }

    /// 応答の本文から伏せる、この MCP の明示した秘密値を決める。8 文字未満の値は対象にしない。
    /// 既知のトークン形式 (`sk-…` や `Bearer …`) までは伏せない (ツールの正常な結果を壊すため)。
    pub(crate) fn with_secrets(mut self, secrets: impl IntoIterator<Item = String>) -> Self {
        let mut variants = BTreeSet::new();
        for secret in secrets
            .into_iter()
            .filter(|s| s.chars().count() >= MIN_SECRET_CHARS)
        {
            let escaped = serde_json::to_string(&secret)
                .map(|quoted| quoted[1..quoted.len() - 1].to_owned())
                .unwrap_or_default();
            variants.insert(escaped.replace('/', "\\/"));
            variants.insert(escaped);
            variants.insert(secret);
        }
        variants.remove("");
        let mut variants: Vec<String> = variants.into_iter().collect();
        // 長いものから置き換え、短い値が長い値の一部を先に壊さないようにする。
        variants.sort_by_key(|value| std::cmp::Reverse(value.len()));
        self.secrets = variants;
        self
    }

    /// 本文から、明示した秘密値だけを `[REDACTED]` に置き換える。伏せる値が無ければ本文はそのまま。
    /// UTF-8 でない本文は、不正な部分を置き換えた上で伏せる。
    fn redact(&self, body: &[u8]) -> Vec<u8> {
        if self.secrets.is_empty() {
            return body.to_vec();
        }
        let mut text = String::from_utf8_lossy(body).into_owned();
        for secret in &self.secrets {
            if text.contains(secret.as_str()) {
                text = text.replace(secret.as_str(), REDACTED);
            }
        }
        text.into_bytes()
    }
}

static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        // 上流の転送先へ認証ヘッダーごと追従しない。
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        .expect("static HTTP client")
});

/// 上流へ 1 件転送し、Child へ返す結果にする。時間切れも失敗の結果にする。
pub(crate) async fn forward(
    upstream: &Upstream,
    id: u64,
    method: &str,
    request_headers: &BTreeMap<String, String>,
    body: Vec<u8>,
    limits: Limits,
) -> RelayResult {
    let rpc_id = single_request_id(method, &body);
    if method == METHOD_POST && pending_ids(&body).is_some_and(|pending| pending.len > MAX_BATCH) {
        return failure(
            id,
            Failure::new(
                StatusCode::BAD_REQUEST,
                "the JSON-RPC batch has too many requests",
            ),
            None,
        );
    }
    let outcome = tokio::time::timeout(
        limits.timeout,
        relay(upstream, id, method, request_headers, body, limits.max_body),
    )
    .await;
    match outcome {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => failure(id, error, rpc_id),
        Err(_) => failure(
            id,
            Failure::new(
                StatusCode::GATEWAY_TIMEOUT,
                "the MCP did not answer in time",
            ),
            rpc_id,
        ),
    }
}

async fn relay(
    upstream: &Upstream,
    id: u64,
    method: &str,
    request_headers: &BTreeMap<String, String>,
    body: Vec<u8>,
    max_body: usize,
) -> Result<RelayResult, Failure> {
    let post = method == METHOD_POST;
    let mut headers = upstream.headers.clone();
    for (name, value) in request_headers {
        let name = name.to_ascii_lowercase();
        if !REQUEST_HEADERS.contains(&name.as_str())
            || value.len() > max_request_header_value(&name)
        {
            continue;
        }
        // 設定 (Host) に同名があれば、Child の値は使わない。
        if let (Ok(name), Ok(value)) = (
            reqwest::header::HeaderName::from_bytes(name.as_bytes()),
            reqwest::header::HeaderValue::from_str(value),
        ) && !upstream.headers.contains_key(&name)
        {
            headers.entry(name).or_insert(value);
        }
    }
    if post {
        headers.entry(reqwest::header::CONTENT_TYPE).or_insert(
            reqwest::header::HeaderValue::from_static("application/json"),
        );
        headers.entry(reqwest::header::ACCEPT).or_insert(
            reqwest::header::HeaderValue::from_static("application/json, text/event-stream"),
        );
    }
    let mut call = CLIENT
        .request(
            if post {
                reqwest::Method::POST
            } else {
                reqwest::Method::DELETE
            },
            upstream.url.clone(),
        )
        .headers(headers);
    let pending = if post { pending_ids(&body) } else { None };
    if post {
        call = call.body(body);
    }
    let response = call.send().await.map_err(map_error)?;
    let status = response.status();
    let content_type = header_text(&response, reqwest::header::CONTENT_TYPE);
    let session = header_text(&response, "mcp-session-id");
    let event_stream = content_type.as_deref().is_some_and(|value| {
        value
            .trim_start()
            .to_ascii_lowercase()
            .starts_with("text/event-stream")
    });
    let reply = |status: StatusCode, body: &[u8], content_type: Option<String>| {
        // 秘密値を伏せた後の本文が上限を超えるなら失敗にする (置換で長くなりうる)。
        let body = upstream.redact(body);
        if body.len() > max_body {
            return Err(too_large());
        }
        let mut headers = BTreeMap::new();
        if let Some(value) = &content_type {
            headers.insert("content-type".to_owned(), value.clone());
        }
        if let Some(value) = &session {
            headers.insert("mcp-session-id".to_owned(), value.clone());
        }
        Ok(RelayResult {
            id,
            status: status.as_u16(),
            body: encode_body(&body),
            content_type,
            headers,
        })
    };
    // 成功した通知 (id の無い POST) と DELETE は、上流のステータスと空の本文を返す。
    // サーバーからの SSE は読まない。
    let waits = pending.as_ref().is_some_and(|ids| !ids.ids.is_empty());
    if status.is_success() && !waits {
        return reply(status, &[], None);
    }
    if event_stream && !status.is_success() {
        return reply(status, &[], None);
    }
    if event_stream {
        let pending = pending.expect("a streamed answer needs request ids");
        let combined = aggregate(response, &pending, max_body).await?;
        return reply(status, &combined, Some("application/json".to_owned()));
    }
    let bytes = read_limited(response, max_body).await?;
    reply(status, &bytes, content_type)
}

// ---------------------------------------------------------------------------
// JSON-RPC の id と SSE のまとめ込み

/// POST の本文にある、応答を待つ要求の id。
struct Pending {
    /// 重複を除いた、応答を待つ要求の id。
    ids: Vec<Value>,
    batch: bool,
    /// バッチの要素数 (単独の要求は 1)。
    len: usize,
}

/// id の照合に使う鍵。数値の 1 と文字列の "1" は別になる。
fn id_key(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_default()
}

/// 本文の JSON-RPC 要求 (`method` と `id` を持つもの) の id。JSON でなければ `None`。
fn pending_ids(body: &[u8]) -> Option<Pending> {
    fn request_id(message: &Value) -> Option<Value> {
        let object = message.as_object()?;
        object.get("method")?;
        object.get("id").filter(|id| !id.is_null()).cloned()
    }
    fn unique(ids: impl Iterator<Item = Value>) -> Vec<Value> {
        let mut seen = HashSet::new();
        ids.filter(|id| seen.insert(id_key(id))).collect()
    }
    match serde_json::from_slice::<Value>(body).ok()? {
        Value::Array(items) => Some(Pending {
            ids: unique(items.iter().filter_map(request_id)),
            batch: true,
            len: items.len(),
        }),
        message => Some(Pending {
            ids: request_id(&message).into_iter().collect(),
            batch: false,
            len: 1,
        }),
    }
}

/// 単独の要求の id。失敗の応答に載せ、呼び出し側が要求と対応付けられるようにする。
fn single_request_id(method: &str, body: &[u8]) -> Option<Value> {
    if method != METHOD_POST {
        return None;
    }
    pending_ids(body)
        .filter(|pending| !pending.batch)
        .and_then(|pending| pending.ids.into_iter().next())
}

/// SSE の応答から、要求の id すべてに対応する応答を集めて 1 つの JSON にする。
/// 途中のサーバーからの通知・要求は捨てる。集めた応答のバイト数が `max_body` を超えたら、その場で失敗にする。
async fn aggregate(
    response: reqwest::Response,
    pending: &Pending,
    max_body: usize,
) -> Result<Vec<u8>, Failure> {
    let index: HashMap<String, usize> = pending
        .ids
        .iter()
        .enumerate()
        .map(|(position, id)| (id_key(id), position))
        .collect();
    let mut slots: Vec<Option<Value>> = vec![None; pending.ids.len()];
    let mut collected = 0usize;
    let mut events = Events {
        response,
        buffer: Vec::new(),
        max: max_body,
    };
    while let Some(data) = events.next().await? {
        let Ok(message) = serde_json::from_str::<Value>(&data) else {
            continue;
        };
        let items = match message {
            Value::Array(items) => items,
            item => vec![item],
        };
        for item in items {
            take_answer(&index, &mut slots, item, &mut collected, max_body)?;
        }
        if slots.iter().all(Option::is_some) {
            let mut answers: Vec<Value> = slots.into_iter().flatten().collect();
            let combined = if pending.batch {
                Value::Array(answers)
            } else {
                answers.remove(0)
            };
            let bytes = serde_json::to_vec(&combined).map_err(|_| {
                Failure::new(
                    StatusCode::BAD_GATEWAY,
                    "the MCP answer could not be encoded",
                )
            })?;
            return if bytes.len() <= max_body {
                Ok(bytes)
            } else {
                Err(too_large())
            };
        }
    }
    Err(Failure::new(
        StatusCode::BAD_GATEWAY,
        "the MCP stream ended before every answer arrived",
    ))
}

/// 結果かエラーを持つ応答で、まだ受け取っていない要求の id に一致するものだけを入れる。
/// 入れた応答のバイト数を `collected` に足し、`max` を超えたら失敗にする。
fn take_answer(
    index: &HashMap<String, usize>,
    slots: &mut [Option<Value>],
    message: Value,
    collected: &mut usize,
    max: usize,
) -> Result<(), Failure> {
    let Some(object) = message.as_object() else {
        return Ok(());
    };
    if object.contains_key("method")
        || !(object.contains_key("result") || object.contains_key("error"))
    {
        return Ok(());
    }
    let Some(&position) = object.get("id").and_then(|id| index.get(&id_key(id))) else {
        return Ok(());
    };
    if slots[position].is_some() {
        return Ok(());
    }
    *collected += serde_json::to_vec(&message).map_err(|_| too_large())?.len();
    if *collected > max {
        return Err(too_large());
    }
    slots[position] = Some(message);
    Ok(())
}

/// `text/event-stream` の最小限の読み手。空行で 1 件とし、`data:` の行を連結して返す。
struct Events {
    response: reqwest::Response,
    buffer: Vec<u8>,
    max: usize,
}

impl Events {
    async fn next(&mut self) -> Result<Option<String>, Failure> {
        loop {
            if let Some(end) = self.buffer.windows(2).position(|pair| pair == b"\n\n") {
                let block: Vec<u8> = self.buffer.drain(..end + 2).collect();
                if let Some(data) = event_data(&block) {
                    return Ok(Some(data));
                }
                continue;
            }
            match self.response.chunk().await.map_err(map_error)? {
                Some(chunk) => {
                    self.buffer
                        .extend(chunk.iter().copied().filter(|byte| *byte != b'\r'));
                    if self.buffer.len() > self.max {
                        return Err(too_large());
                    }
                }
                None => {
                    // 最後の空行が無いまま終わった事象も 1 件として扱う。
                    let block = std::mem::take(&mut self.buffer);
                    return Ok(event_data(&block));
                }
            }
        }
    }
}

fn event_data(block: &[u8]) -> Option<String> {
    let block = std::str::from_utf8(block).ok()?;
    let data: Vec<&str> = block
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|value| value.strip_prefix(' ').unwrap_or(value))
        .collect();
    (!data.is_empty()).then(|| data.join("\n"))
}

// ---------------------------------------------------------------------------
// 結果の組み立て

async fn read_limited(mut response: reqwest::Response, max: usize) -> Result<Vec<u8>, Failure> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(map_error)? {
        body.extend_from_slice(&chunk);
        if body.len() > max {
            return Err(too_large());
        }
    }
    Ok(body)
}

fn too_large() -> Failure {
    Failure::new(StatusCode::BAD_GATEWAY, "the MCP answer is too large")
}

fn header_text(
    response: &reqwest::Response,
    name: impl reqwest::header::AsHeaderName,
) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .filter(|value| value.len() <= MAX_RESULT_HEADER_VALUE)
        .map(str::to_owned)
}

/// reqwest の失敗の文は URL を含みうるので、種類だけを固定の文にする。
fn map_error(error: reqwest::Error) -> Failure {
    if error.is_timeout() {
        Failure::new(
            StatusCode::GATEWAY_TIMEOUT,
            "the MCP did not answer in time",
        )
    } else if error.is_connect() {
        Failure::new(StatusCode::BAD_GATEWAY, "could not connect to the MCP")
    } else {
        Failure::new(StatusCode::BAD_GATEWAY, "the MCP request failed")
    }
}

fn status_only(id: u64, status: StatusCode) -> RelayResult {
    RelayResult {
        id,
        status: status.as_u16(),
        body: String::new(),
        content_type: None,
        headers: BTreeMap::new(),
    }
}

/// JSON-RPC のエラーとして返す。単独の要求なら id を載せる。
fn failure(id: u64, error: Failure, rpc_id: Option<Value>) -> RelayResult {
    let body = json!({
        "jsonrpc": "2.0",
        "id": rpc_id,
        "error": {"code": -32000, "message": error.message},
    });
    RelayResult {
        id,
        status: error.status.as_u16(),
        body: encode_body(body.to_string().as_bytes()),
        content_type: Some("application/json".into()),
        headers: BTreeMap::from([("content-type".into(), "application/json".into())]),
    }
}

#[cfg(test)]
#[path = "host_mcp_gateway_tests.rs"]
mod tests;
