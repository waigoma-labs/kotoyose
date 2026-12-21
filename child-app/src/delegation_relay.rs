//! 実行中の turn からだけ利用できるループバック MCP。
//!
//! 口は 1 つで、トークンの種類で用途を分ける。`kyd_` は `/v1/mcp` (委譲の `kotoyose` MCP)、
//! `kyh_` は `/host-mcp/<name>` (Host の HTTP MCP の中継) だけに使える。
use crate::{frame::Frame, outbox::Outbox};
use anyhow::{Context, Result, ensure};
use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use kotoyose_domain::{McpServer, delegation::RESERVED_MCP};
use kotoyose_protocol::delegation_relay::*;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch},
    task::JoinHandle,
};

/// Host MCP の中継のパス。`/host-mcp/<name>` の `<name>` はトークンの `approved_mcps` に無ければ 403。
pub(crate) const HOST_MCP_PATH: &str = "/host-mcp/";
/// `kyh_` トークン 1 つあたりの同時要求数。Host の上限と同じ。超えたら Child が 429 を返し、Host へは送らない。
const MAX_PER_TOKEN: usize = 4;
const READ_LIMIT: Duration = Duration::from_secs(5);
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

#[derive(Clone, Copy)]
struct ReadDeadline(tokio::time::Instant);

pub(crate) enum Availability {
    Available,
    Unavailable,
}

impl From<Option<&Listener>> for Availability {
    fn from(listener: Option<&Listener>) -> Self {
        match listener {
            Some(_) => Self::Available,
            None => Self::Unavailable,
        }
    }
}

const WAIT_LIMIT: Duration = Duration::from_secs(2 * 60 * 60);

pub(crate) struct Listener {
    state: Arc<Local>,
    task: JoinHandle<()>,
}

struct Local {
    url: String,
    host_mcp_url: String,
    hosts: [String; 2],
    tokens: Mutex<HashMap<String, Active>>,
    next: AtomicU64,
    capacity: Arc<Semaphore>,
}

#[derive(Clone)]
struct Active {
    link: mpsc::UnboundedSender<Command>,
    ended: watch::Receiver<()>,
    /// `kyh_` トークンだけが持つ。`kyd_` は `None`。
    host_mcp: Option<HostMcpGrant>,
}

/// `kyh_` トークンに結び付く、この turn で許可した Host MCP の名前と同時要求の枠。
#[derive(Clone)]
struct HostMcpGrant {
    approved_mcps: Arc<BTreeSet<String>>,
    slots: Arc<Semaphore>,
}

#[derive(Clone)]
pub(crate) struct Link {
    local: Arc<Local>,
    tx: mpsc::UnboundedSender<Command>,
}

pub(crate) struct Connection {
    pub link: Link,
    rx: mpsc::UnboundedReceiver<Command>,
    pending: HashMap<u64, oneshot::Sender<RelayReply>>,
}

type RelayReply = std::result::Result<RelayResult, StatusCode>;

pub(crate) enum Command {
    Request(RelayRequest, oneshot::Sender<RelayReply>),
    Cancel(u64, OwnedSemaphorePermit),
}

pub(crate) struct Turn {
    local: Arc<Local>,
    token: String,
    /// `kyh_` の turn で、`/host-mcp/<name>` を CLI に渡す名前 (昇順)。`kyd_` では空。
    host_mcps: Vec<String>,
    _lifetime: watch::Sender<()>,
}

impl Listener {
    pub(crate) async fn start() -> Result<Self> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(Local {
            url: format!("http://127.0.0.1:{port}/v1/mcp"),
            host_mcp_url: format!(
                "http://127.0.0.1:{port}{}",
                HOST_MCP_PATH.trim_end_matches('/')
            ),
            hosts: [format!("127.0.0.1:{port}"), format!("localhost:{port}")],
            tokens: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
            capacity: Arc::new(Semaphore::new(MAX_IN_FLIGHT)),
        });
        let app = Router::new().fallback(handle).with_state(state.clone());
        let task = tokio::spawn(serve(listener, app));
        Ok(Self { state, task })
    }

    /// テスト用: `/host-mcp` の基底 URL (末尾に `/<name>` を付けて使う)。
    #[cfg(test)]
    pub(crate) fn host_mcp_url(&self) -> String {
        self.state.host_mcp_url.clone()
    }

    pub(crate) fn connect(&self) -> Connection {
        let (tx, rx) = mpsc::unbounded_channel();
        Connection {
            link: Link {
                local: self.state.clone(),
                tx,
            },
            rx,
            pending: HashMap::new(),
        }
    }
}

async fn serve(listener: TcpListener, app: Router) {
    use hyper::server::conn::http1;
    use hyper_util::{
        rt::{TokioIo, TokioTimer},
        service::TowerToHyperService,
    };

    const MAX_CONNECTIONS: usize = MAX_IN_FLIGHT * 2;
    let mut clients = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            _ = clients.join_next(), if !clients.is_empty() => {}
            client = listener.accept(), if clients.len() < MAX_CONNECTIONS => {
                let stream = match client {
                    Ok((stream, _)) => stream,
                    Err(error) => {
                        tracing::warn!(kind = ?error.kind(), "delegation listener accept failed");
                        tokio::time::sleep(ACCEPT_BACKOFF).await;
                        continue;
                    }
                };
                let read_deadline = ReadDeadline(tokio::time::Instant::now() + READ_LIMIT);
                let service = TowerToHyperService::new(app.clone().layer(Extension(read_deadline)));
                clients.spawn(async move {
                    let _ = http1::Builder::new()
                        .timer(TokioTimer::new())
                        .header_read_timeout(READ_LIMIT)
                        .max_buf_size(16 * 1024)
                        .keep_alive(false)
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Link {
    pub(crate) fn register(&self, payload: &serde_json::Value) -> Result<Option<Turn>> {
        let Some(delegation) = payload.get("delegation") else {
            return Ok(None);
        };
        let token = delegation["token"]
            .as_str()
            .filter(|token| token.starts_with(DELEGATION_TOKEN_PREFIX))
            .context("invalid delegation token")?;
        self.insert(token, None, Vec::new()).map(Some)
    }

    /// Host MCP の中継用に `kyh_` トークンを登録する。許可が 0 件ならトークン自体を登録しない。
    pub(crate) fn register_host_mcps(
        &self,
        token: &str,
        approved: &[String],
    ) -> Result<Option<Turn>> {
        if approved.is_empty() {
            return Ok(None);
        }
        ensure!(host_token(token), "invalid host MCP token");
        ensure!(
            approved.iter().all(|name| route_name(name)),
            "invalid host MCP name"
        );
        let approved_mcps: BTreeSet<String> = approved.iter().cloned().collect();
        let names = approved_mcps.iter().cloned().collect();
        let grant = HostMcpGrant {
            approved_mcps: Arc::new(approved_mcps),
            slots: Arc::new(Semaphore::new(MAX_PER_TOKEN)),
        };
        self.insert(token, Some(grant), names).map(Some)
    }

    fn insert(
        &self,
        token: &str,
        host_mcp: Option<HostMcpGrant>,
        host_mcps: Vec<String>,
    ) -> Result<Turn> {
        let (lifetime, ended) = watch::channel(());
        let mut tokens = self.local.tokens.lock().unwrap();
        ensure!(!tokens.contains_key(token), "duplicate relay token");
        tokens.insert(
            token.into(),
            Active {
                link: self.tx.clone(),
                ended,
                host_mcp,
            },
        );
        Ok(Turn {
            local: self.local.clone(),
            token: token.into(),
            host_mcps,
            _lifetime: lifetime,
        })
    }
}

impl Turn {
    pub(crate) fn inject(&self, mcps: &mut BTreeMap<String, McpServer>) {
        mcps.insert(
            RESERVED_MCP.into(),
            McpServer::Http {
                url: self.local.url.clone(),
                headers: BTreeMap::from([(
                    "Authorization".into(),
                    format!("Bearer {}", self.token),
                )]),
            },
        );
    }

    /// 許可した Host MCP を、ループバックの `/host-mcp/<name>` へ向けた HTTP MCP として足す。
    /// Child 自身の MCP と同名なら Child のものを優先し、上書きしない。
    pub(crate) fn inject_host_mcps(&self, mcps: &mut BTreeMap<String, McpServer>) {
        for name in &self.host_mcps {
            mcps.entry(name.clone()).or_insert_with(|| McpServer::Http {
                url: format!("{}/{name}", self.local.host_mcp_url),
                headers: BTreeMap::from([(
                    "Authorization".into(),
                    format!("Bearer {}", self.token),
                )]),
            });
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.local.tokens.lock().unwrap().remove(&self.token);
    }
}

impl Connection {
    pub(crate) async fn next(&mut self) -> Option<Command> {
        self.rx.recv().await
    }

    /// テスト用: 待たずに、すでに来ているコマンドがあれば取り出す。
    #[cfg(test)]
    pub(crate) fn try_next(&mut self) -> Option<Command> {
        self.rx.try_recv().ok()
    }

    pub(crate) fn forward(&mut self, command: Command, outbox: &Outbox) {
        match command {
            Command::Request(request, reply) if !reply.is_closed() => {
                let id = request.id;
                let queued = serde_json::to_value(request)
                    .ok()
                    .and_then(|payload| Frame::try_new(0, REQUEST, payload).ok())
                    .is_some_and(|frame| outbox.push(frame));
                if queued {
                    self.pending.insert(id, reply);
                } else {
                    tracing::warn!(id, "delegation relay request could not be queued");
                    let _ = reply.send(Err(StatusCode::SERVICE_UNAVAILABLE));
                }
            }
            Command::Request(..) => {}
            Command::Cancel(id, _permit) => {
                if let Some(reply) = self.pending.remove(&id) {
                    // 要求と cancel は同じキューに入れ、順序を保つ。
                    if !outbox.push(Frame::new(0, CANCEL, serde_json::json!({"id": id}))) {
                        tracing::warn!(id, "delegation relay cancellation could not be queued");
                        let _ = reply.send(Err(StatusCode::SERVICE_UNAVAILABLE));
                    }
                }
            }
        }
    }

    pub(crate) fn reply(&mut self, frame: &Frame) -> Result<()> {
        let reply: RelayResult = frame.payload_as()?;
        if let Some(sender) = self.pending.remove(&reply.id) {
            let _ = sender.send(Ok(reply));
        }
        Ok(())
    }
}

struct CancelOnDrop {
    id: u64,
    pending: Option<(mpsc::UnboundedSender<Command>, OwnedSemaphorePermit)>,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some((link, permit)) = self.pending.take() {
            let _ = link.send(Command::Cancel(self.id, permit));
        }
    }
}

/// `/host-mcp/<name>` の `<name>` に使える名前。Host の MCP 名 (`valid_slug`: 英数字と `-` `_` `.`、
/// 空・`.`・`..` を含むものは不可) の範囲で、URL の符号化を要らなくする。予約名 (`kotoyose`) は使えない。
pub(crate) fn route_name(name: &str) -> bool {
    name.len() <= kotoyose_protocol::MAX_HOST_MCP_NAME_BYTES
        && kotoyose_domain::valid_slug(name)
        && name != RESERVED_MCP
}

/// `kyh_` トークンとして受け付ける形か。`Authorization` ヘッダーに載せるので、接頭辞・長さ・ASCII の可視文字だけ。
pub(crate) fn host_token(token: &str) -> bool {
    token.starts_with(HOST_MCP_TOKEN_PREFIX)
        && token.len() <= MAX_HOST_MCP_TOKEN_BYTES
        && token.bytes().all(|b| b.is_ascii_graphic())
}

enum Route {
    Delegation,
    HostMcp(String),
}

/// 要求の `Authorization: Bearer` の値と、そのトークンの登録。
fn authenticate(local: &Local, request: &Request) -> Option<(String, Active)> {
    request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .and_then(|token| {
            local
                .tokens
                .lock()
                .unwrap()
                .get(token)
                .cloned()
                .map(|active| (token.to_owned(), active))
        })
}

/// Child の CLI からの要求ヘッダーのうち、許可リストにあり値が長すぎず制御文字を含まないものだけ。
/// 長さの上限は `max_request_header_value` (`mcp-session-id` だけ長い)。
fn request_headers(headers: &header::HeaderMap) -> BTreeMap<String, String> {
    REQUEST_HEADERS
        .iter()
        .filter_map(|name| {
            let value = headers.get(*name)?.to_str().ok()?;
            (value.len() <= max_request_header_value(name) && !value.chars().any(char::is_control))
                .then(|| ((*name).to_owned(), value.to_owned()))
        })
        .collect()
}

async fn handle(
    State(local): State<Arc<Local>>,
    Extension(ReadDeadline(read_deadline)): Extension<ReadDeadline>,
    request: Request,
) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    if request.headers().contains_key(header::ORIGIN)
        || request.headers().get_all(header::HOST).iter().count() != 1
        || !host.is_some_and(|host| local.hosts.iter().any(|allowed| allowed == host))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let route = if request.uri().path() == "/v1/mcp" {
        if request.method() != Method::POST {
            return StatusCode::NOT_FOUND.into_response();
        }
        Route::Delegation
    } else if let Some(name) = request
        .uri()
        .path()
        .strip_prefix(HOST_MCP_PATH)
        .filter(|name| route_name(name))
    {
        // サーバーからの通知の待ち受け (GET) は中継しない。
        if !matches!(*request.method(), Method::POST | Method::DELETE) {
            return (
                StatusCode::METHOD_NOT_ALLOWED,
                [(header::ALLOW, "POST, DELETE")],
            )
                .into_response();
        }
        Route::HostMcp(name.to_owned())
    } else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some((token, mut active)) = authenticate(&local, &request) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    // トークンの種類と経路が合わなければ拒否する (`kyd_` で Host MCP、`kyh_` で委譲)。
    let (mcp, slot) = match (&route, &active.host_mcp) {
        (Route::Delegation, None) => (None, None),
        (Route::HostMcp(name), Some(grant)) => {
            // Child が許可していない名前は Host へ送らない。
            if !grant.approved_mcps.contains(name) {
                return StatusCode::FORBIDDEN.into_response();
            }
            let Ok(slot) = grant.slots.clone().try_acquire_owned() else {
                return StatusCode::TOO_MANY_REQUESTS.into_response();
            };
            (Some(name.clone()), Some(slot))
        }
        _ => return StatusCode::FORBIDDEN.into_response(),
    };
    let Ok(permit) = local.capacity.clone().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let method = request.method().as_str().to_owned();
    let headers = if mcp.is_some() {
        request_headers(request.headers())
    } else {
        BTreeMap::new()
    };
    let outcome = tokio::time::timeout(WAIT_LIMIT, async {
        // 同時要求の枠は、この要求が終わる (取り消される) までずっと持つ。
        let _slot = slot;
        let body =
            match tokio::time::timeout_at(read_deadline, to_bytes(request.into_body(), MAX_BODY))
                .await
            {
                Ok(Ok(body)) => body,
                Ok(Err(_)) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
                Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
            };
        let id = local.next.fetch_add(1, Ordering::Relaxed);
        let (reply, response) = oneshot::channel();
        let mut relay = RelayRequest::new(id, token, encode_body(&body));
        if mcp.is_some() {
            relay.mcp = mcp;
            relay.method = method;
            relay.headers = headers;
        }
        if active.link.send(Command::Request(relay, reply)).is_err() {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        let mut cancellation = CancelOnDrop {
            id,
            pending: Some((active.link, permit)),
        };
        let result = response.await;
        if result.is_ok() {
            // 正常応答を受け取った時点で Host の処理は終わっている。
            cancellation.pending = None;
        }
        match result {
            Ok(Ok(reply)) => http_response(reply),
            Ok(Err(status)) => status.into_response(),
            Err(_) => StatusCode::BAD_GATEWAY.into_response(),
        }
    });
    tokio::select! {
        biased;
        _ = active.ended.changed() => StatusCode::UNAUTHORIZED.into_response(),
        result = outcome => result.unwrap_or_else(|_| StatusCode::GATEWAY_TIMEOUT.into_response()),
    }
}

/// 応答ヘッダーの値として受け入れるか (長さと制御文字)。Host が乗っ取られても、不正な値を CLI へ渡さない。
fn result_header_value(value: &str) -> Option<header::HeaderValue> {
    if value.is_empty()
        || value.len() > MAX_RESULT_HEADER_VALUE
        || value.chars().any(char::is_control)
    {
        return None;
    }
    header::HeaderValue::from_str(value).ok()
}

fn http_response(reply: RelayResult) -> Response {
    let (Ok(status), Some(body)) = (StatusCode::from_u16(reply.status), decode_body(&reply.body))
    else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    // 1xx / 3xx は MCP の応答として扱わない (Host は上流のリダイレクトを追わない)。
    if !(200..=599).contains(&status.as_u16()) {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let mut response = Response::builder().status(status);
    // 許可リスト (`RESULT_HEADERS`) の名前だけを、検証した値で載せる。
    let from_map = |wanted: &str| {
        reply
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(wanted))
            .map(|(_, value)| value.as_str())
    };
    let content_type = reply
        .content_type
        .as_deref()
        .or_else(|| from_map("content-type"))
        .and_then(result_header_value);
    if let Some(value) = content_type {
        response = response.header(header::CONTENT_TYPE, value);
    }
    if let Some(value) = from_map("mcp-session-id").and_then(result_header_value) {
        response = response.header("mcp-session-id", value);
    }
    response
        .body(Body::from(body))
        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

#[cfg(test)]
#[path = "delegation_relay_tests.rs"]
mod tests;
