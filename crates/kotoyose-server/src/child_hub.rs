use crate::child_relay::{CommandStep, RelayStep};
use kotoyose_domain::{ApprovalDecision, RateSource, TurnEvent};
use kotoyose_domain::{ApprovalMode, Surface, approval::TurnApproval};
use kotoyose_protocol::{
    DataDriver, Frame, ProviderDeclaration, TurnDonePayload, TurnStartRequest,
};
use kotoyose_runtime::{RuntimeError, TurnApprovals, TurnStream};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot};
/// 承認チャネルを持たない turn の承認方式。全要求がユーザーへ出る旧方式のまま、
/// チャネルが無いので Host は常に拒否する（Read 上限）。
const NO_CHANNEL_APPROVAL: TurnApproval = TurnApproval::Legacy {
    surface: Surface::Read,
    approval: ApprovalMode::Client,
};

type SkillLocks = HashMap<(String, String), Arc<tokio::sync::Mutex<()>>>;

#[path = "child_hub_downloads.rs"]
pub(crate) mod downloads;

struct Control {
    reply: oneshot::Sender<(String, Value)>,
    batches: Vec<Value>,
}

struct TurnMailbox {
    tx: mpsc::Sender<TurnEvent>,
    has_text: bool,
    reports: TurnReports,
}
/// Child が turn の途中と終わりに知らせる、CLI のセッションの情報の届け先。
#[derive(Clone, Default)]
pub(crate) struct TurnReports {
    pub reference: kotoyose_runtime::TurnReference,
    pub session: kotoyose_runtime::SessionReport,
}
/// hello で通知された Child の実行環境。未通知の配列は空にする。
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct ChildHelloInfo {
    pub platform: Option<String>,
    pub features: Vec<String>,
    pub providers: Vec<Value>,
    pub workspace_roots: Vec<String>,
    /// hello の `mcp` に載せた、Child 自身の MCP の名前。裸の名前が Child のものか Host の中継かの振り分けに使う。
    pub mcp: Vec<String>,
}

impl ChildHelloInfo {
    /// hello の `mcp` (`{name, description?}` の配列。文字列の要素も許す) から名前だけを取り出す。
    pub fn mcp_names(hello: &Value) -> Vec<String> {
        hello
            .get("mcp")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().or_else(|| item.get("name")?.as_str()))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }
}
/// Child の feature 宣言の状況。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildFeature {
    Offline,
    Unsupported,
    Supported,
}
/// ある時点の接続。送信口は取った接続のものなので、入れ替わった後の Child には何も届かない。
pub(crate) struct ChildLink {
    pub name: String,
    /// 相手の証明書の fingerprint。分からない接続は空。
    pub identity: String,
    generation: String,
    outbox: mpsc::Sender<Frame>,
    features: Vec<String>,
}

impl ChildLink {
    pub fn has(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }

    /// 接続し直していないか。
    pub fn same_connection(&self, other: &Self) -> bool {
        self.generation == other.generation
    }
}

/// 要求の届け先。名前なら、その時点の接続に送る。
#[derive(Clone, Copy)]
enum Target<'a> {
    Name(&'a str),
    Link(&'a ChildLink),
}

struct Child {
    info: Option<ChildHelloInfo>,
    /// 証明書の fingerprint。同じ名前で登録し直した別の機械を見分ける。
    identity: String,
    id: String,
    outbox: mpsc::Sender<Frame>,
}

pub(crate) fn provider_catalog(rows: &[ProviderDeclaration], features: &[String]) -> Value {
    let supports_official = features.iter().any(|f| f == "provider-data-official/1");
    let offers: Vec<_> = rows
        .iter()
        .filter(|row| {
            supports_official
                || (matches!(row.driver, DataDriver::CliAcp | DataDriver::CliPrint)
                    && row
                        .platforms
                        .iter()
                        .all(|p| p.official_installer.is_none() && p.install.is_some()))
        })
        .map(|row| json!({"id":row.id,"sha256":row.sha256,"document":row.document}))
        .collect();
    json!({"offers":offers})
}

/// 接続中の Child と turn の配送を管理する。全登録はプロセス内限定。
#[derive(Default)]
pub struct ChildHub {
    children: Mutex<HashMap<String, Child>>,
    turns: Mutex<HashMap<(String, u64), TurnMailbox>>,
    codes: Mutex<HashMap<String, (String, Instant)>>,
    pub(crate) next: std::sync::atomic::AtomicU64,
    pub(crate) delegation_relays: crate::child_delegation::Bindings,
    /// turn ごとの `kyh_` トークン (Host MCP の中継)。委譲の表とは別。
    pub(crate) host_mcp_tokens: crate::host_mcp_gateway::HostMcpTokens,
    controls: Mutex<HashMap<(String, u64), Control>>,
    logins: Mutex<HashMap<(String, u64), mpsc::Sender<Frame>>>,
    /// Child の上のバックグラウンドのコマンドの窓口 (`child_hub_commands`)。Child が切れる・つなぎ直すと外す。
    pub(crate) command_mailboxes: Mutex<HashMap<(String, u64), mpsc::Sender<Frame>>>,
    /// Child ごと・ダイジェストごとの skill 転送の直列化用。
    pub(crate) skill_transfers: Mutex<SkillLocks>,
    /// Child ごとの download の同時数の枠 (`downloads`)。
    downloads: Mutex<HashMap<String, Arc<tokio::sync::Semaphore>>>,
}
impl ChildHub {
    /// 同名接続を置き換え、古い接続の切断から守る世代 ID を返す。
    pub fn register_child(&self, name: &str, outbox: mpsc::Sender<Frame>) -> String {
        self.register_child_with_info(name, outbox, None)
    }
    /// hello 情報を接続世代と一緒に保存する。再登録時は古い情報も置き換える。
    pub fn register_child_with_info(
        &self,
        name: &str,
        outbox: mpsc::Sender<Frame>,
        info: Option<ChildHelloInfo>,
    ) -> String {
        self.register_child_identified(name, outbox, info, String::new())
    }
    /// 証明書で相手を確かめた接続を登録する。`identity` が空の接続には、ファイルを渡さない。
    pub fn register_child_identified(
        &self,
        name: &str,
        outbox: mpsc::Sender<Frame>,
        info: Option<ChildHelloInfo>,
        identity: String,
    ) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let mut children = self.children.lock().expect("children");
        children.insert(
            name.into(),
            Child {
                info,
                identity,
                id: id.clone(),
                outbox,
            },
        );
        self.turns
            .lock()
            .expect("turns")
            .retain(|(child, _), _| child != name);
        self.controls
            .lock()
            .expect("controls")
            .retain(|(child, _), _| child != name);
        self.logins
            .lock()
            .expect("logins")
            .retain(|(child, _), _| child != name);
        self.command_mailboxes
            .lock()
            .expect("command mailboxes")
            .retain(|(child, _), _| child != name);
        drop(children);
        id
    }
    pub(crate) fn skill_transfer_lock(
        &self,
        child: &str,
        digest: &str,
    ) -> Arc<tokio::sync::Mutex<()>> {
        self.skill_transfers
            .lock()
            .expect("skill transfers")
            .entry((child.into(), digest.into()))
            .or_default()
            .clone()
    }

    /// 残っている転送の鍵の数。解放漏れの確認用。
    pub fn skill_transfer_count(&self) -> usize {
        self.skill_transfers.lock().expect("skill transfers").len()
    }

    /// 誰も待っていなければ、転送の鍵を表から外す。
    pub(crate) fn release_skill_transfer_lock(
        &self,
        child: &str,
        digest: &str,
        lock: Arc<tokio::sync::Mutex<()>>,
    ) {
        let mut locks = self.skill_transfers.lock().expect("skill transfers");
        // 表と手元の 2 つだけなら、待ち手はいない。
        if Arc::strong_count(&lock) <= 2 {
            locks.remove(&(child.to_owned(), digest.to_owned()));
        }
    }
    /// 接続中の Child の hello 情報を返す。未接続・未通知は None。
    pub fn child_info(&self, name: &str) -> Option<ChildHelloInfo> {
        self.children
            .lock()
            .expect("children")
            .get(name)
            .and_then(|child| child.info.clone())
    }

    /// Child が feature を宣言しているかを 1 回のロックで判定する。
    /// 未接続は Offline、接続済みで hello が未通知・未宣言なら Unsupported。
    pub fn child_feature(&self, name: &str, feature: &str) -> ChildFeature {
        match self.children.lock().expect("children").get(name) {
            None => ChildFeature::Offline,
            Some(child)
                if child
                    .info
                    .as_ref()
                    .is_some_and(|info| info.features.iter().any(|f| f == feature)) =>
            {
                ChildFeature::Supported
            }
            Some(_) => ChildFeature::Unsupported,
        }
    }

    /// feature を宣言している接続中の Child の、接続の世代 ID と送信口。未接続・未宣言は `None`。
    pub(crate) fn feature_target(
        &self,
        name: &str,
        feature: &str,
    ) -> Option<(String, mpsc::Sender<Frame>)> {
        let children = self.children.lock().expect("children");
        let child = children.get(name)?;
        child
            .info
            .as_ref()
            .is_some_and(|info| info.features.iter().any(|f| f == feature))
            .then(|| (child.id.clone(), child.outbox.clone()))
    }

    /// 古い WebSocket から新しい接続の turn に書き込めないよう世代を確認する。
    pub fn is_current(&self, name: &str, id: &str) -> bool {
        self.children
            .lock()
            .expect("children")
            .get(name)
            .is_some_and(|child| child.id == id)
    }

    /// 世代 ID が現在の接続と一致するときだけ切断する。
    pub fn disconnect(&self, name: &str, id: &str) {
        let mut children = self.children.lock().expect("children");
        if children.get(name).is_some_and(|c| c.id == id) {
            children.remove(name);
            self.controls
                .lock()
                .expect("controls")
                .retain(|(child, _), _| child != name);
            self.turns
                .lock()
                .expect("turns")
                .retain(|(child, _), _| child != name);
            self.logins
                .lock()
                .expect("logins")
                .retain(|(child, _), _| child != name);
            self.command_mailboxes
                .lock()
                .expect("command mailboxes")
                .retain(|(child, _), _| child != name);
        }
    }
    /// 管理者による削除。進行中の turn も終了させる。
    pub fn remove(&self, name: &str) {
        let mut children = self.children.lock().expect("children");
        children.remove(name);
        self.controls
            .lock()
            .expect("controls")
            .retain(|(child, _), _| child != name);
        self.turns
            .lock()
            .expect("turns")
            .retain(|(c, _), _| c != name);
        self.logins
            .lock()
            .expect("logins")
            .retain(|(child, _), _| child != name);
        self.command_mailboxes
            .lock()
            .expect("command mailboxes")
            .retain(|(child, _), _| child != name);
    }
    /// 接続中の Child 名のスナップショットを返す。
    pub fn names(&self) -> Vec<String> {
        self.children
            .lock()
            .expect("children")
            .keys()
            .cloned()
            .collect()
    }
    /// `feature` を宣言している接続中の Child の名前 (名前順)。
    pub fn names_with_feature(&self, feature: &str) -> Vec<String> {
        let mut names: Vec<String> = self
            .children
            .lock()
            .expect("children")
            .iter()
            .filter(|(_, child)| {
                child
                    .info
                    .as_ref()
                    .is_some_and(|info| info.features.iter().any(|f| f == feature))
            })
            .map(|(name, _)| name.clone())
            .collect();
        names.sort();
        names
    }
    /// TTL 付きの一度限りのコードを発行する。
    pub fn issue_enrollment(&self, name: String, ttl: Duration) -> String {
        let code = uuid::Uuid::new_v4().to_string();
        let mut codes = self.codes.lock().expect("codes");
        codes.retain(|_, (_, expiry)| *expiry > Instant::now());
        codes.insert(code.clone(), (name, Instant::now() + ttl));
        code
    }
    /// 有効なコードを消費して Child 名を返す。期限切れや再使用は None。
    pub fn verify_enrollment(&self, code: &str) -> Option<String> {
        self.codes
            .lock()
            .expect("codes")
            .remove(code)
            .filter(|(_, until)| *until > Instant::now())
            .map(|(name, _)| name)
    }
    /// 接続中の Child へ配送する。未接続や切断時は失敗する。
    pub async fn send(&self, name: &str, frame: Frame) -> Result<(), RuntimeError> {
        let tx = self
            .children
            .lock()
            .expect("children")
            .get(name)
            .map(|c| c.outbox.clone())
            .ok_or_else(|| RuntimeError::ChildUnavailable(name.into()))?;
        tx.send(frame).await.map_err(|_| RuntimeError::Cancelled)
    }

    pub(crate) async fn send_provider_catalog(
        &self,
        name: &str,
        kind: &str,
        rows: &[ProviderDeclaration],
    ) -> Result<(), RuntimeError> {
        let (tx, payload) = self
            .children
            .lock()
            .expect("children")
            .get(name)
            .map(|child| {
                let features = child.info.as_ref().map_or(&[][..], |info| &info.features);
                (child.outbox.clone(), provider_catalog(rows, features))
            })
            .ok_or_else(|| RuntimeError::ChildUnavailable(name.into()))?;
        tx.send(Frame {
            stream: 0,
            kind: kind.into(),
            payload,
        })
        .await
        .map_err(|_| RuntimeError::Cancelled)
    }

    /// オンラインの Child で対話ログインを開始する。返した relay の破棄で中止する。
    /// payload は呼び出し側と Child の双方で固定の provider/command 契約を検証する。
    pub async fn start_login(
        self: &Arc<Self>,
        name: &str,
        payload: Value,
    ) -> Result<LoginRelay, RuntimeError> {
        let stream = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 2;
        if stream > kotoyose_protocol::MAX_STREAM {
            return Err(RuntimeError::CapacityExhausted);
        }
        let (tx, rx) = mpsc::channel(16);
        let (generation, outbox) = {
            // 登録と世代の取得を一緒に行い、再接続で古い relay を確実に閉じる。
            let children = self.children.lock().expect("children");
            let child = children
                .get(name)
                .ok_or_else(|| RuntimeError::ChildUnavailable(name.into()))?;
            self.logins
                .lock()
                .expect("logins")
                .insert((name.into(), stream), tx);
            (child.id.clone(), child.outbox.clone())
        };
        let relay = LoginRelay {
            hub: self.clone(),
            name: name.into(),
            generation,
            stream,
            outbox,
            rx,
            terminal: false,
        };
        relay.send("login", payload).await?;
        Ok(relay)
    }
    /// 管理要求を送り、対応する result/done を最大 30 秒待つ。collect は batch も返す。
    pub async fn request_control(
        self: &Arc<Self>,
        name: &str,
        kind: &str,
        payload: Value,
    ) -> Result<Value, RuntimeError> {
        self.request_control_typed(name, kind, payload, Duration::from_secs(30), None)
            .await
            .map(|(_, payload)| payload)
    }

    /// 終端フレームの種別と payload を返す。error フレームも即座に完了する。
    /// collect の batch は request_control と同じ形式にまとめる。
    /// timeout 時は指定された cancel_kind を同じ stream へ best-effort で送信する。
    pub async fn request_control_typed(
        self: &Arc<Self>,
        name: &str,
        kind: &str,
        payload: Value,
        timeout: Duration,
        cancel_kind: Option<&str>,
    ) -> Result<(String, Value), RuntimeError> {
        self.request_control_with_cancel(
            name,
            kind,
            payload,
            timeout,
            cancel_kind.map(|kind| (kind, json!({}))),
        )
        .await
    }

    /// いまの接続。つながっていなければ `None`。
    pub(crate) fn child_link(&self, name: &str) -> Option<ChildLink> {
        self.children
            .lock()
            .expect("children")
            .get(name)
            .map(|child| ChildLink {
                name: name.to_owned(),
                identity: child.identity.clone(),
                generation: child.id.clone(),
                outbox: child.outbox.clone(),
                features: child
                    .info
                    .as_ref()
                    .map_or_else(Vec::new, |info| info.features.clone()),
            })
    }

    /// `link` の接続にだけ要求を送る。接続が替わっていれば、送らずに `Cancelled`。
    pub(crate) async fn request_control_on(
        self: &Arc<Self>,
        link: &ChildLink,
        kind: &str,
        payload: Value,
        timeout: Duration,
        cancel_kind: &str,
    ) -> Result<(String, Value), RuntimeError> {
        let stop = std::future::pending();
        self.request_control_until(link, kind, payload, timeout, cancel_kind, stop)
            .await
    }

    /// [`Self::request_control_on`] と同じ。応答の前に `stop` が終わったら、`cancel_kind` を送ってから
    /// `Cancelled` を返す。
    pub(crate) async fn request_control_until(
        self: &Arc<Self>,
        link: &ChildLink,
        kind: &str,
        payload: Value,
        timeout: Duration,
        cancel_kind: &str,
        stop: impl Future<Output = ()> + Send,
    ) -> Result<(String, Value), RuntimeError> {
        let cancel = Some((cancel_kind, json!({})));
        self.control(Target::Link(link), kind, payload, timeout, cancel, stop)
            .await
    }

    /// timeout 時に同じ stream へ、要求に対応する cancel payload を送る。
    pub(crate) async fn request_control_with_cancel(
        self: &Arc<Self>,
        name: &str,
        kind: &str,
        payload: Value,
        timeout: Duration,
        cancel: Option<(&str, Value)>,
    ) -> Result<(String, Value), RuntimeError> {
        let stop = std::future::pending();
        self.control(Target::Name(name), kind, payload, timeout, cancel, stop)
            .await
    }

    async fn control(
        self: &Arc<Self>,
        target: Target<'_>,
        kind: &str,
        payload: Value,
        timeout: Duration,
        cancel: Option<(&str, Value)>,
        stop: impl Future<Output = ()> + Send,
    ) -> Result<(String, Value), RuntimeError> {
        let (name, link) = match target {
            Target::Name(name) => (name, None),
            Target::Link(link) => (link.name.as_str(), Some(link)),
        };
        let stream = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 2;
        if stream > kotoyose_protocol::MAX_STREAM {
            return Err(RuntimeError::CapacityExhausted);
        }
        let (tx, rx) = oneshot::channel();
        {
            // 接続の入れ替えは `children` の錠の中で待ちを捨てるので、確かめてから載せるまで錠を持つ。
            let children = self.children.lock().expect("children");
            if let Some(link) = link
                && children
                    .get(name)
                    .is_none_or(|child| child.id != link.generation)
            {
                return Err(RuntimeError::Cancelled);
            }
            self.controls.lock().expect("controls").insert(
                (name.into(), stream),
                Control {
                    reply: tx,
                    batches: Vec::new(),
                },
            );
        }
        let _guard = ControlGuard {
            hub: self.clone(),
            name: name.into(),
            stream,
        };
        let frame = Frame {
            stream,
            kind: kind.into(),
            payload,
        };
        match link {
            Some(link) => link
                .outbox
                .send(frame)
                .await
                .map_err(|_| RuntimeError::Cancelled)?,
            None => self.send(name, frame).await?,
        }
        let (failure, stopped) = tokio::select! {
            // 届いた応答があれば、やめずに受け取る。
            biased;
            reply = tokio::time::timeout(timeout, rx) => match reply {
                Ok(reply) => return reply.map_err(|_| RuntimeError::Cancelled),
                Err(_) => (RuntimeError::Timeout, false),
            },
            () = stop => (RuntimeError::Cancelled, true),
        };
        if let Some((cancel, payload)) = cancel {
            let outbox = match link {
                Some(link) => Some(link.outbox.clone()),
                None => self
                    .children
                    .lock()
                    .expect("children")
                    .get(name)
                    .map(|child| child.outbox.clone()),
            };
            if let Some(outbox) = outbox {
                let has_context = payload.as_object().is_some_and(|fields| !fields.is_empty());
                let frame = Frame {
                    stream,
                    kind: cancel.into(),
                    payload,
                };
                // 途中でやめるときは、後に送る要求より先に届くように、空きを待って送る。
                if has_context || stopped {
                    let _ = tokio::time::timeout(Duration::from_secs(5), outbox.send(frame)).await;
                } else {
                    let _ = outbox.try_send(frame);
                }
            }
        }
        Err(failure)
    }

    /// turn を開始する。返された stream の破棄で Child に cancel を送る。
    pub async fn dispatch_turn(
        self: &Arc<Self>,
        name: &str,
        request: TurnStartRequest,
    ) -> Result<TurnStream, RuntimeError> {
        self.dispatch_turn_with_approvals(name, request, None, NO_CHANNEL_APPROVAL)
            .await
    }

    /// turn を開始する。返された stream の破棄で Child に cancel を送る。
    /// Child の承認 ID を所有者に束縛した registry の ID に置き換える。
    /// `approval` の Allow / Deny のセルは Host が答え、Ask のセルだけをユーザーへ出す。
    pub async fn dispatch_turn_with_approvals(
        self: &Arc<Self>,
        name: &str,
        request: TurnStartRequest,
        approvals: Option<Arc<TurnApprovals>>,
        approval: TurnApproval,
    ) -> Result<TurnStream, RuntimeError> {
        self.dispatch_turn_with_reference(
            name,
            request,
            approvals,
            approval,
            Default::default(),
            None,
        )
        .await
    }

    pub(crate) async fn dispatch_turn_with_reference(
        self: &Arc<Self>,
        name: &str,
        mut request: TurnStartRequest,
        approvals: Option<Arc<TurnApprovals>>,
        approval: TurnApproval,
        reports: TurnReports,
        // 添付の id を確かめた相手。別の機械に替わっていれば送らない。
        identity: Option<&str>,
    ) -> Result<TurnStream, RuntimeError> {
        let stream = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 2;
        if stream > kotoyose_protocol::MAX_STREAM {
            return Err(RuntimeError::CapacityExhausted);
        }
        let (tx, mut rx) = mpsc::channel(64);
        self.turns.lock().expect("turns").insert(
            (name.into(), stream),
            TurnMailbox {
                tx,
                has_text: false,
                reports,
            },
        );
        let guard = TurnGuard {
            hub: self.clone(),
            name: name.into(),
            stream,
        };
        let (outbox, relay, host_mcps, large_turns, answers_ok) = {
            let children = self.children.lock().expect("children");
            let child = children
                .get(name)
                .ok_or_else(|| RuntimeError::ChildUnavailable(name.into()))?;
            if identity.is_some_and(|identity| child.identity != identity) {
                return Err(RuntimeError::ChildUnavailable(name.into()));
            }
            if request.extra.contains_key("fork_from")
                && !child.info.as_ref().is_some_and(|info| {
                    info.features
                        .iter()
                        .any(|feature| feature == kotoyose_protocol::rewind::FEATURE)
                })
            {
                return Err(RuntimeError::ProtocolError(
                    "Child does not advertise rewind/1".into(),
                ));
            }
            let has_feature = |feature: &str| {
                child
                    .info
                    .as_ref()
                    .is_some_and(|info| info.features.iter().any(|f| f == feature))
            };
            // 添付を知らない Child は指定を読み飛ばす。この turn に付けたものがあれば断り、前のものは送らない。
            if !has_feature(kotoyose_protocol::file_transfer::REMOVE_FEATURE) {
                if request.extra.contains_key("files") {
                    return Err(RuntimeError::ProtocolError(
                        "Child does not advertise file-remove/1".into(),
                    ));
                }
                request.extra.remove("earlier_files");
            }
            // Host MCP の中継は feature を持つ Child にだけ送る。無ければ turn ごと断る (呼び出し側が先に断る)。
            let host_mcps = match request
                .extra
                .remove(kotoyose_protocol::delegation_relay::HOST_MCPS_KEY)
            {
                None => None,
                Some(value) => {
                    let turn: kotoyose_protocol::delegation_relay::TurnHostMcps =
                        serde_json::from_value(value)
                            .map_err(|_| RuntimeError::ProtocolError("invalid host_mcps".into()))?;
                    if !turn
                        .token
                        .starts_with(kotoyose_protocol::delegation_relay::HOST_MCP_TOKEN_PREFIX)
                        || turn.names.is_empty()
                    {
                        return Err(RuntimeError::ProtocolError("invalid host_mcps".into()));
                    }
                    if !has_feature(kotoyose_protocol::HOST_MCP_RELAY_FEATURE) {
                        return Err(RuntimeError::ProtocolError(
                            "Child does not advertise host-mcp-relay/1".into(),
                        ));
                    }
                    Some(turn)
                }
            };
            let host_binding = host_mcps.as_ref().map(|turn| {
                self.host_mcp_tokens.bind(
                    &turn.token,
                    name,
                    &child.id,
                    turn.names.iter().cloned().collect(),
                )
            });
            if let Some(turn) = host_mcps {
                request.extra.insert(
                    kotoyose_protocol::delegation_relay::HOST_MCPS_KEY.into(),
                    serde_json::to_value(turn)?,
                );
            }
            let relay = request.extra.remove("delegation").and_then(|value| {
                child
                    .info
                    .as_ref()
                    .filter(|info| {
                        info.features
                            .iter()
                            .any(|f| f == kotoyose_protocol::delegation_relay::FEATURE)
                    })
                    .and_then(|_| {
                        serde_json::from_value::<
                                kotoyose_protocol::delegation_relay::TurnDelegation,
                            >(value)
                            .ok()
                    })
            });
            let binding = relay
                .as_ref()
                .map(|relay| self.delegation_relays.bind(&relay.token, name, &child.id));
            if let Some(relay) = relay {
                request
                    .extra
                    .insert("delegation".into(), serde_json::to_value(relay)?);
            }
            let large_turns = has_feature(kotoyose_protocol::TURN_LARGE_FEATURE);
            let answers_ok = has_feature(kotoyose_protocol::QUESTION_ANSWERS_FEATURE);
            (
                child.outbox.clone(),
                binding,
                host_binding,
                large_turns,
                answers_ok,
            )
        };
        let payload = serde_json::to_value(request)?;
        if !large_turns {
            // 旧 Child の reader は上限を超えるとリンクごと切るので、その turn だけ失敗させる。
            let old_limit = if payload.get("skill_folders").is_some_and(|v| v.is_array()) {
                kotoyose_protocol::MAX_SKILL_TURN_RECORD
            } else {
                kotoyose_protocol::MAX_RECORD
            };
            if serde_json::to_vec(&payload)?.len() + 256 > old_limit {
                return Err(RuntimeError::ProtocolError(
                    "This Child is too old for large attachments; update it".into(),
                ));
            }
        }
        outbox
            .send(Frame {
                stream,
                kind: "turn".into(),
                payload,
            })
            .await
            .map_err(|_| RuntimeError::Cancelled)?;
        Ok(Box::pin(async_stream::stream! {
            let guard = guard;
            // 終端の事象を渡す前に束縛を外し、turn が終わった時点でトークンを無効にする。
            let mut relay = relay;
            let mut host_mcps = host_mcps;
            while let Some(event) = rx.recv().await {
                let done = matches!(event, TurnEvent::Done {..} | TurnEvent::Error {..});
                if let TurnEvent::PermissionRequest { request_id, tool_call_id, title, tool_kind, questions, command, .. } = &event {
                    let mut answers = None;
                    let decision = match questions {
                        // 質問は preset で自動回答せず、常にユーザーへ出す。
                        Some(questions) => match crate::child_relay::surface_questions(approvals.as_deref(), tool_call_id, title, questions.clone()) {
                            Some((local_event, pending)) => {
                                yield local_event;
                                match pending.wait_answer().await {
                                    Ok(answer) => {
                                        answers = answer.answers.filter(|_| answers_ok);
                                        answer.decision
                                    }
                                    Err(_) => ApprovalDecision::RejectOnce,
                                }
                            }
                            None => ApprovalDecision::RejectOnce,
                        },
                        // `start_command` は Child の title を使わず、Host が命令と cwd から title を作り直す
                        // (利用者が見たものと札の中身を一致させる)。許したら札は Host の `TurnApprovals` に残す。
                        None if command.is_some() => {
                            let command = command.as_ref().expect("checked");
                            let decision = match crate::child_relay::plan_command(approval, approvals.as_deref(), tool_call_id, command, &guard.name) {
                                CommandStep::Answer(decision) => decision,
                                CommandStep::Surface(class, surfaced) => {
                                    let (local_event, pending) = *surfaced;
                                    yield local_event;
                                    let decision = pending.wait().await.unwrap_or(ApprovalDecision::RejectOnce);
                                    crate::child_relay::child_decision(class, approvals.as_deref(), decision)
                                }
                            };
                            crate::child_relay::record_allowed(approvals.as_deref(), tool_call_id, command, decision);
                            decision
                        }
                        None => match crate::child_relay::plan(approval, approvals.as_deref(), tool_kind) {
                            RelayStep::Answer(decision) => decision,
                            RelayStep::Surface(class) => {
                                let decision = match crate::child_relay::surface(approvals.as_deref(), tool_call_id, title, tool_kind) {
                                    Some((local_event, pending)) => {
                                        yield local_event;
                                        pending.wait().await.unwrap_or(ApprovalDecision::RejectOnce)
                                    }
                                    None => ApprovalDecision::RejectOnce,
                                };
                                crate::child_relay::child_decision(class, approvals.as_deref(), decision)
                            }
                        },
                    };
                    let mut payload = serde_json::json!({"request_id":request_id,"decision":decision});
                    if let Some(answers) = answers { payload["answers"] = serde_json::json!(answers); }
                    if guard.hub.send(&guard.name, Frame { stream, kind: "permission_response".into(), payload }).await.is_err() { break; }
                } else {
                    if done {
                        drop(relay.take());
                        drop(host_mcps.take());
                    }
                    yield event;
                }
                if done { break; }
            }
        }))
    }
    /// 認証済み Child のイベントだけを対応する turn に配送する。
    pub async fn handle_incoming_frame(
        &self,
        name: &str,
        frame: Frame,
    ) -> Result<(), RuntimeError> {
        if matches!(
            frame.kind.as_str(),
            "login_output" | "login_exit" | "login_error"
        ) {
            let key = (name.to_owned(), frame.stream);
            let mut logins = self.logins.lock().expect("logins");
            let terminal = frame.kind != "login_output";
            if let Some(tx) = logins.get(&key) {
                // 停止した HTTP 読み手や過剰な Child 出力で mTLS 全体を止めない。
                let failed = tx.try_send(frame).is_err();
                if terminal || failed {
                    logins.remove(&key);
                }
            }
            return Ok(());
        }
        if matches!(
            frame.kind.as_str(),
            kotoyose_protocol::command::STATUS
                | kotoyose_protocol::command::OUTPUT
                | kotoyose_protocol::command::EXIT
                | kotoyose_protocol::command::ERROR
        ) {
            self.deliver_command_frame(name, frame).await;
            return Ok(());
        }
        {
            let key = (name.to_owned(), frame.stream);
            let mut controls = self.controls.lock().expect("controls");
            if let Some(control) = controls.get_mut(&key) {
                match frame.kind.as_str() {
                    "session_collect_batch" => {
                        control.batches.push(frame.payload);
                        return Ok(());
                    }
                    "status_result"
                    | "status_error"
                    | "quota_result"
                    | "quota_error"
                    | "session_collect_done"
                    | "session_collect_error"
                    | kotoyose_protocol::home_folder_kinds::LIST_RESULT
                    | kotoyose_protocol::home_folder_kinds::LIST_ERROR
                    | "folder_list_result"
                    | kotoyose_protocol::handoff::RESULT
                    | "folder_list_error"
                    | "folder_create_result"
                    | "folder_create_error"
                    | kotoyose_protocol::file_kinds::READ_RESULT
                    | kotoyose_protocol::file_kinds::READ_ERROR
                    | kotoyose_protocol::worktree_kinds::CREATE_RESULT
                    | kotoyose_protocol::worktree_kinds::CREATE_ERROR
                    | kotoyose_protocol::worktree_kinds::FINISH_RESULT
                    | kotoyose_protocol::worktree_kinds::FINISH_ERROR
                    | "skill_have_result"
                    | "skill_have_error"
                    | "skill_put_result"
                    | "skill_put_error"
                    | kotoyose_protocol::file_transfer::PUT_RESULT
                    | kotoyose_protocol::file_transfer::PUT_ERROR
                    | kotoyose_protocol::file_transfer::REMOVE_RESULT
                    | kotoyose_protocol::file_transfer::REMOVE_ERROR
                    | kotoyose_protocol::file_adopt::EXPECT_RESULT
                    | kotoyose_protocol::file_adopt::EXPECT_ERROR
                    | kotoyose_protocol::file_adopt::ADOPT_RESULT
                    | kotoyose_protocol::file_adopt::ADOPT_ERROR
                    | kotoyose_protocol::file_transfer::CHUNK_RESULT
                    | kotoyose_protocol::file_transfer::CHUNK_ERROR
                    | kotoyose_protocol::child_log::READ_RESULT
                    | kotoyose_protocol::child_log::READ_ERROR
                    | kotoyose_protocol::model_list_kinds::LIST_RESULT
                    | kotoyose_protocol::model_list_kinds::LIST_ERROR
                    | "result"
                    | "done"
                    | "error" => {
                        if let Some(control) = controls.remove(&key) {
                            let response = if control.batches.is_empty() {
                                frame.payload
                            } else {
                                json!({"result":frame.payload,"batches":control.batches})
                            };
                            let _ = control.reply.send((frame.kind, response));
                        }
                        return Ok(());
                    }
                    _ => {}
                }
            }
        }
        if frame.kind == "hello" {
            let hello: kotoyose_protocol::ChildHello = serde_json::from_value(frame.payload)?;
            if hello.protocol != 1 {
                return Err(RuntimeError::ProtocolError(
                    "unsupported child protocol".into(),
                ));
            }
            return self
                .send(
                    name,
                    Frame {
                        stream: 0,
                        kind: "hello_ok".into(),
                        payload: serde_json::json!({"generation":1,"heartbeat_interval":15}),
                    },
                )
                .await;
        }
        if frame.kind == "heartbeat" {
            return self
                .send(
                    name,
                    Frame {
                        stream: 0,
                        kind: "heartbeat_ok".into(),
                        payload: serde_json::json!({}),
                    },
                )
                .await;
        }
        let (tx, has_text) = {
            let mut turns = self.turns.lock().expect("turns");
            let Some(mailbox) = turns.get_mut(&(name.into(), frame.stream)) else {
                return Ok(());
            };
            let had_text = mailbox.has_text;
            if frame.kind == "delta" {
                mailbox.has_text = true;
            }
            if matches!(frame.kind.as_str(), "result" | "done")
                && let Some(reference) = frame.payload["runtime_turn_ref"].as_str()
            {
                let _ = mailbox.reports.reference.set(reference.to_owned());
            }
            if frame.kind == kotoyose_protocol::TURN_SESSION {
                if let Some(id) = frame.payload["runtime_session_id"].as_str() {
                    mailbox.reports.session.announce(id);
                }
                return Ok(());
            }
            (mailbox.tx.clone(), had_text)
        };
        let parsed: Result<Option<TurnEvent>, RuntimeError> = async {
            let event = match frame.kind.as_str() {
                "error" if frame.payload.get("type").is_none() => TurnEvent::Error {
                    code: frame.payload["code"]
                        .as_str()
                        .unwrap_or("child_error")
                        .into(),
                    message: frame.payload["message"]
                        .as_str()
                        .unwrap_or("child turn failed")
                        .into(),
                    retryable: frame.payload["retryable"].as_bool().unwrap_or(false),
                },
                "event" if frame.payload.get("type").is_none() => {
                    let p = &frame.payload;
                    let text = |key: &str| p[key].as_str().unwrap_or("").to_owned();
                    let tool_id = || {
                        p["payload"]["tool_use_id"]
                            .as_str()
                            .or_else(|| p["tool_call_id"].as_str())
                            .unwrap_or("")
                            .to_owned()
                    };
                    match p["kind"].as_str() {
                        Some("thinking") => TurnEvent::ThinkingDelta {
                            text: text("summary"),
                        },
                        Some("tool_use") => TurnEvent::ToolCall {
                            id: tool_id(),
                            name: text("tool_name"),
                            kind: text("tool_kind"),
                            title: text("summary"),
                            status: "running".into(),
                            input: None,
                        },
                        Some("tool_result") => TurnEvent::ToolResult {
                            id: tool_id(),
                            is_error: p["payload"]["is_error"].as_bool().unwrap_or(false),
                            summary: text("summary"),
                            output: None,
                        },
                        _ => return Ok(None),
                    }
                }
                "event" | "turn_event" | "permission_request" | "tool_call" | "error" => {
                    serde_json::from_value(frame.payload)?
                }
                "delta" => TurnEvent::TextDelta {
                    block: frame.payload["block"].as_str().map(str::to_owned),
                    text: frame.payload["text"]
                        .as_str()
                        .ok_or_else(|| RuntimeError::ProtocolError("missing delta text".into()))?
                        .into(),
                },
                "result" => {
                    let result: TurnDonePayload = serde_json::from_value(frame.payload)?;
                    if !has_text && !result.text.is_empty() {
                        tx.send(TurnEvent::TextDelta {
                            text: result.text,
                            block: None,
                        })
                        .await
                        .map_err(|_| RuntimeError::Cancelled)?;
                    }
                    if let Some(usage) = result.usage {
                        tx.send(TurnEvent::Usage {
                            prompt_tokens: usage["prompt_tokens"].as_u64().unwrap_or(0),
                            completion_tokens: usage["completion_tokens"].as_u64().unwrap_or(0),
                            cache_read_unknown: usage["cache_read_unknown"]
                                .as_bool()
                                .unwrap_or_else(|| usage["cache_read_tokens"].as_u64().is_none()),
                            input_includes_cache: usage["input_includes_cache"]
                                .as_bool()
                                .unwrap_or(false),
                            cache_read_tokens: usage["cache_read_tokens"].as_u64().unwrap_or(0),
                            cache_write_tokens: usage["cache_write_tokens"].as_u64().unwrap_or(0),
                            cost_usd: usage["cost_usd"].as_f64(),
                            context_tokens: None,
                            context_window: None,
                            generation_ms: usage["generation_ms"].as_u64(),
                            generation_tokens: usage["generation_tokens"].as_u64(),
                            rate_source: usage["rate_source"].as_str().and_then(RateSource::parse),
                        })
                        .await
                        .map_err(|_| RuntimeError::Cancelled)?;
                    }
                    TurnEvent::Done {
                        runtime_session_id: result.runtime_session_id,
                        finish_reason: result.finish_reason.unwrap_or_else(|| "stop".into()),
                    }
                }
                "done" => TurnEvent::Done {
                    runtime_session_id: frame.payload["runtime_session_id"]
                        .as_str()
                        .map(str::to_owned),
                    finish_reason: frame.payload["finish_reason"]
                        .as_str()
                        .unwrap_or("stop")
                        .into(),
                },
                _ => return Ok(None),
            };
            Ok(Some(event))
        }
        .await;
        let event = match parsed {
            Ok(Some(event)) => event,
            Ok(None) => return Ok(()),
            Err(error) => TurnEvent::Error {
                code: "child_protocol_error".into(),
                message: error.to_string(),
                retryable: false,
            },
        };
        // 切り詰め (`cap_tool_event`) はここでは行わない。伏せ字の前に切ると、切り口をまたぐ秘密値が残る。
        // 下流の `guarded_cancellable_stream` が、伏せてから切る。
        // 終了済み stream の送信失敗も接続全体へ伝播させない。
        let _ = tx.send(event).await;

        Ok(())
    }
}
/// 一つの Child 接続世代に束縛された対話ログインの入出力。
/// 終端受信・切断後の入力は失敗し、未完了のまま破棄すると best-effort で中止する。
pub struct LoginRelay {
    hub: Arc<ChildHub>,
    name: String,
    generation: String,
    stream: u64,
    outbox: mpsc::Sender<Frame>,
    rx: mpsc::Receiver<Frame>,
    terminal: bool,
}

impl LoginRelay {
    /// URL/ユーザーコードまたは終端フレームを返す。切断・完了後は None。
    pub async fn recv(&mut self) -> Option<Frame> {
        if self.terminal {
            return None;
        }
        let frame = self.rx.recv().await;
        self.terminal = frame
            .as_ref()
            .is_none_or(|frame| matches!(frame.kind.as_str(), "login_exit" | "login_error"));
        frame
    }

    /// 検証済みの認証コードを同じ stream へ送る。接続世代の変更時は失敗する。
    pub async fn submit_code(&self, code: &str) -> Result<(), RuntimeError> {
        self.send("login_input", json!({"code":code})).await
    }

    /// 同じ stream へ中止を送り、ローカルの受信待ちも終了させる。
    pub async fn cancel(&self) -> Result<(), RuntimeError> {
        let result = self.send("login_cancel", json!({})).await;
        self.hub
            .logins
            .lock()
            .expect("logins")
            .remove(&(self.name.clone(), self.stream));
        result
    }

    async fn send(&self, kind: &str, payload: Value) -> Result<(), RuntimeError> {
        if self.terminal
            || !self.hub.is_current(&self.name, &self.generation)
            || !self
                .hub
                .logins
                .lock()
                .expect("logins")
                .contains_key(&(self.name.clone(), self.stream))
        {
            return Err(RuntimeError::Cancelled);
        }
        self.outbox
            .send(Frame {
                stream: self.stream,
                kind: kind.into(),
                payload,
            })
            .await
            .map_err(|_| RuntimeError::Cancelled)
    }
}

impl Drop for LoginRelay {
    fn drop(&mut self) {
        let active = self
            .hub
            .logins
            .lock()
            .expect("logins")
            .remove(&(self.name.clone(), self.stream))
            .is_some();
        if active && !self.terminal {
            // 保存済み outbox を使い、同名の新しい Child を中止しない。
            let _ = self.outbox.try_send(Frame {
                stream: self.stream,
                kind: "login_cancel".into(),
                payload: json!({}),
            });
        }
    }
}

struct TurnGuard {
    hub: Arc<ChildHub>,
    name: String,
    stream: u64,
}
impl Drop for TurnGuard {
    fn drop(&mut self) {
        self.hub
            .turns
            .lock()
            .expect("turns")
            .remove(&(self.name.clone(), self.stream));
        if let Some(child) = self.hub.children.lock().expect("children").get(&self.name) {
            let _ = child.outbox.try_send(Frame {
                stream: self.stream,
                kind: "cancel".into(),
                payload: serde_json::json!({}),
            });
        }
    }
}

struct ControlGuard {
    hub: Arc<ChildHub>,
    name: String,
    stream: u64,
}
impl Drop for ControlGuard {
    fn drop(&mut self) {
        self.hub
            .controls
            .lock()
            .expect("controls")
            .remove(&(self.name.clone(), self.stream));
    }
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    #[test]
    fn catalog_filters_each_platform_and_driver_for_legacy_children() {
        let bundled = kotoyose_protocol::bundled_declarations();
        let acp = bundled.iter().find(|row| row.id == "cursor-cli").unwrap();
        let native = bundled.iter().find(|row| row.id == "claude-cli").unwrap();
        let mut pinned = acp.clone();
        pinned.id = "pinned-acp".into();
        for platform in &mut pinned.platforms {
            platform.official_installer = None;
        }
        let mut print = pinned.clone();
        print.id = "pinned-print".into();
        print.driver = DataDriver::CliPrint;
        let mut mixed = pinned.clone();
        mixed.id = "mixed".into();
        mixed.platforms[1].official_installer = acp.platforms[1].official_installer.clone();
        let mut missing_pin = pinned.clone();
        missing_pin.id = "missing-pin".into();
        missing_pin.platforms[1].install = None;
        let mut pinned_native = pinned.clone();
        pinned_native.id = "pinned-native".into();
        pinned_native.driver = native.driver;
        let rows = [
            native.clone(),
            pinned,
            print,
            mixed,
            missing_pin,
            pinned_native,
        ];
        let legacy = provider_catalog(&rows, &["provider-data/1".into()]);
        assert_eq!(
            legacy["offers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|offer| offer["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["pinned-acp", "pinned-print"]
        );
        let updated = provider_catalog(
            &rows,
            &["provider-data/1".into(), "provider-data-official/1".into()],
        );
        assert_eq!(updated["offers"].as_array().unwrap().len(), rows.len());
    }
}
