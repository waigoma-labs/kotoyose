//! バックグラウンドのコマンド。予約 MCP `kotoyose` の `start_command` / `command_status` /
//! `cancel_command` の裏側で、turn から切り離して `sh -c` を動かす。
//!
//! - 承認は呼び出し側の driver が `execute` として毎回尋ねる (`drivers::permission`)。ここでは、
//!   承認の方針が `execute` を断るとき、承認を取れない driver のとき、作業場所の外の cwd のときに断る。
//! - 出力は stdout と stderr を 1 本にして、Kotoyose の状態フォルダ (0700) の区間ファイルへ溜める (`output.rs`)。
//!   8 MiB を超えたら先頭を捨てる。終わったものは 24 時間・会話ごと / Host 全体のバイト数の上限まで残し、
//!   定期的な掃除 (`spawn_sweeper`) が古いものから消す。置き場の親は、symlink・他人の持ち物・0700 でないものを
//!   使わずに断り、Host ごとの置き場をロックして持つ (`store.rs`)。起動時の掃除 (`sweep_leftovers`) は、
//!   ロックを取れた (= もういない) Host の `cmd_<hex>` だけを消す。
//! - 実行中は `WorkGuard` を持つので、通常の Host の更新はコマンドの終了を待つ。割り込みの更新 (`drain`) のときだけ
//!   `lost` で止める。取消・時間切れ・drain のどれでもプロセスグループごと止める (`run.rs`)。
//! - 台帳はメモリ (`Commands`) と表 `background_commands` の両方に持つ (`ledger.rs`)。開始と終わりを表へ書き、
//!   終わりは `Entry::finish` の 1 か所から、親の会話へ通知 (`notify`) して起こす (`try_wake`)。再起動すると
//!   実行中だった行は `lost` になり (`recover`)、残ったプロセスは起動時刻と印を確かめてから止める。
//!   再起動後も、終わった行は表から引ける (`command_status`)。
mod ledger;
mod output;
mod remote;
#[cfg(unix)]
mod run;
mod store;
#[cfg(not(unix))]
mod run {
    //! Unix 以外の Host はコマンドを動かさない (Child の実行器は別に持つ)。
    use super::{Entry, RunPlace, Stop};
    use crate::work_gauge::WorkGuard;
    use std::{path::Path, sync::Arc};
    use tokio::sync::watch;

    pub(super) struct Spawned;

    impl Spawned {
        pub(super) fn pid(&self) -> Option<u32> {
            None
        }
    }

    pub(super) fn spawn(
        _: &str,
        _: &str,
        _: &Path,
        _: &Path,
        _: RunPlace,
    ) -> Result<Spawned, String> {
        Err("background commands need a Unix host".into())
    }

    pub(super) async fn supervise(
        _: Arc<Entry>,
        _: WorkGuard,
        _: watch::Receiver<bool>,
        _: Spawned,
        _: watch::Receiver<Option<Stop>>,
    ) {
    }
}
pub(crate) mod console;
pub(crate) mod tool;

pub(crate) use ledger::command_notice;
pub use ledger::recover;

use crate::{child_hub::ChildHub, state::AppState, work_gauge::WorkGauge};
use chrono::{DateTime, Utc};
use kotoyose_domain::{Surface, approval::TurnApproval};
use kotoyose_runtime::redact::Redactor;
use output::Output;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};
use store::Store;
use tokio::sync::watch;

/// コマンドを動かす場所。親の turn と同じにする。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// Host の上で直接。
    Local,
    /// Host の上の bwrap の隔離 (turn と同じ仕組み)。
    Isolated,
    /// 子機 (Child)。実行は Child が行い、Host は台帳・出力・通知・取消を扱う (`remote.rs`)。
    Child(String),
}

/// grant に結び付く、コマンドを動かすための権限。親 turn の準備の最後に足す (`Grant::allow_commands`)。
#[derive(Clone)]
pub struct CommandAccess {
    /// 親 turn の作業フォルダ (検証済みの絶対パス)。`start_command` の cwd はこの中に限る。無ければ動かさない。
    pub cwd: Option<String>,
    pub place: Place,
    /// 親 turn の承認の方針。`execute` を断る方針 (`read_only` など) では動かさない。
    pub approval: TurnApproval,
    /// 親 turn の driver が、`start_command` を呼ぶ前に承認 (`execute` の規則) を取る。
    /// 取れない driver (Codex など) では偽にして、サーバーでも断る。
    pub gated: bool,
    /// 出力・命令から伏せる秘密 (親 turn が使う値)。`grant.token` を足した後の写し。
    pub secrets: Vec<String>,
    /// 親 turn の承認の窓口。driver が `start_command` を許したときに残す札 (`record_command`) を、
    /// 起動の前に照合して消費する。承認が利用者への確認を経る方針 (`execute_asks`) では、札が無ければ断る。
    pub approvals: Option<Arc<kotoyose_runtime::TurnApprovals>>,
    /// `set_working_folder` を出せる turn (Host の Local で、承認の上限が `Full`) だけが持つ。
    pub folder: Option<FolderAccess>,
}

/// `set_working_folder` が、次の turn と同じ検査をして保存するための、turn の準備のときの値。
#[derive(Clone)]
pub struct FolderAccess {
    /// この turn の alias (組み合わせなら展開した後)。作業フォルダの roots を持つ。
    pub alias: Arc<kotoyose_domain::Alias>,
    /// この turn が送ってきた cwd。
    pub requested: Option<String>,
    /// 会話の保存値がこのままなら、利用者は turn の間にフォルダを選び直していない。変えたら更新する。
    pub expected: Arc<std::sync::Mutex<Option<String>>>,
}

/// 見張りの task が実行する場所。隔離は作業フォルダの書き込みの可否 (`Surface`) を持つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RunPlace {
    Local,
    Isolated(Surface),
    /// Child の上で。Host の上のパスは検査できないので、cwd の検査は Child が行う。
    Child(ChildTarget),
}

/// Child の上でコマンドを動かす依頼の宛先。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChildTarget {
    pub(crate) name: String,
    /// agent が渡した cwd (そのまま)。省略なら turn の作業フォルダ。Child が作業フォルダの内側か確かめる。
    pub(crate) cwd: Option<String>,
}

impl RunPlace {
    /// 台帳と表に残す名前 (`local` / `isolated` / `child:<名>`)。
    fn label(&self) -> String {
        match self {
            Self::Local => "local".into(),
            Self::Isolated(_) => "isolated".into(),
            Self::Child(target) => format!("child:{}", target.name),
        }
    }
}

/// 上限。既定は計画の決めたとおり。試験は小さい値へ差し替える。
#[derive(Debug, Clone)]
pub struct Limits {
    /// 保存する出力の上限 (バイト)。
    pub output_bytes: u64,
    pub default_timeout: Duration,
    pub max_timeout: Duration,
    /// 1 会話で同時に動かせる数。
    pub per_conversation: usize,
    /// 1 人の持ち主 (会話をまたぐ) が同時に動かせる数。
    pub per_owner: usize,
    /// Host 全体で同時に動かせる数。
    pub per_host: usize,
    /// 終わったあとに状態と出力を残す時間。
    pub retention: Duration,
    /// 終わったものの保存済みの出力の合計の上限 (会話ごと)。超えたら古いものから消す。
    pub retained_per_conversation_bytes: u64,
    /// 同じく Host 全体。
    pub retained_host_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            output_bytes: 8 * 1024 * 1024,
            default_timeout: Duration::from_secs(60 * 60),
            max_timeout: Duration::from_secs(24 * 60 * 60),
            per_conversation: 4,
            per_owner: 8,
            per_host: 16,
            retention: Duration::from_secs(24 * 60 * 60),
            retained_per_conversation_bytes: 64 * 1024 * 1024,
            retained_host_bytes: 256 * 1024 * 1024,
        }
    }
}

/// `command_status` が返す末尾の既定と上限 (バイト)。
pub(crate) const TAIL_DEFAULT: usize = 8 * 1024;
pub(crate) const TAIL_MAX: usize = 32 * 1024;
/// 伏せた後に切るため、読む量には余白を足す (切り口をまたぐ秘密値を伏せるため)。
const TAIL_MARGIN: usize = 8 * 1024;
/// 命令の長さの上限 (バイト)。
pub(crate) const COMMAND_MAX_BYTES: usize = 32 * 1024;
const LABEL_MAX_CHARS: usize = 80;
/// 一覧や状態に載せる命令の長さ (文字数)。
const COMMAND_SHOWN_CHARS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Running,
    /// 自分で終わった (終了コードは 0 とは限らない)。
    Exited,
    /// 取り消した。
    Killed,
    Timeout,
    /// Host の更新 (drain) や再起動で止まった、または状態を確かめられなくなった。
    Lost,
}

impl Status {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "running" => Self::Running,
            "exited" => Self::Exited,
            "killed" => Self::Killed,
            "timeout" => Self::Timeout,
            "lost" => Self::Lost,
            _ => return None,
        })
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Exited => "exited",
            Self::Killed => "killed",
            Self::Timeout => "timeout",
            Self::Lost => "lost",
        }
    }
}

/// 見張りの task への止める依頼。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    /// agent が `cancel_command` で取り消した。
    Cancelled,
    /// 利用者が Console から止めた。`Cancelled` と同じく `killed` だが、誰が止めたかを通知と表に残す。
    User,
    Lost,
}

struct Progress {
    status: Status,
    exit_code: Option<i32>,
    signal: Option<i32>,
    ended_at: Option<DateTime<Utc>>,
}

/// 1 本のコマンド。T-3d-3 の `background_commands` の 1 行に当たる。
pub(crate) struct Entry {
    pub(crate) id: String,
    owner: String,
    key: String,
    label: Option<String>,
    /// 伏せ済みの命令。
    command: String,
    place: String,
    cwd: String,
    started_at: DateTime<Utc>,
    pub(crate) timeout: Duration,
    pub(crate) output: Output,
    redactor: Redactor,
    progress: Mutex<Progress>,
    stop: watch::Sender<Option<Stop>>,
    done: watch::Sender<bool>,
    /// プロセスグループの先頭 (0 は未起動)。
    pub(crate) pid: AtomicU32,
    /// 利用者が Console から止めたら `"user"` (最初に止める依頼を勝ち取ったときだけ立つ)。
    stopped_by: OnceLock<&'static str>,
    /// そのプロセスを見分ける印 (起動時刻など)。再起動後に残りを止めるとき、取り違えないために表へ残す。
    proc_token: OnceLock<String>,
    /// 表と通知の持ち主 (`AppState`) への弱い参照。単体の試験では結ばず、台帳はメモリだけになる。
    sink: Arc<OnceLock<Weak<AppState>>>,
    /// 会話の削除で外した。以後は表にも通知にも書かない (消した行を復活させない)。
    removed: Arc<AtomicBool>,
    /// 起動した Host の置き場の名前 (`host_<hex>`)。表へ残し、再起動後に別の Host の行へ触らないために使う。
    host: Option<String>,
    /// 開始の行の書き込み。終わりの書き込みはこれが済んでから行う (削除のあとに挿入が着かないように)。
    started_write: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 終わりの処理に入ったか。1 度だけ処理するための印。
    finishing: AtomicBool,
    /// 出力の置き場。行が消えるときに一緒に消える。
    _dir: OutputDir,
}

impl Entry {
    fn status(&self) -> Status {
        self.progress.lock().unwrap().status
    }

    /// 終わりを確定して待っている側を起こす。2 回目以降は何もしない。
    ///
    /// 表へ書き終わってから台帳へ反映する (読む側が終わりを見たとき、表にも終わりがある)。呼び出し側は、これが返って
    /// から `WorkGuard` を手放す (再起動の前に終わりの書き込みが済む)。
    pub(crate) async fn finish(&self, status: Status, code: Option<i32>, signal: Option<i32>) {
        if self.finishing.swap(true, Ordering::SeqCst) {
            return;
        }
        let ended = Progress {
            status,
            exit_code: code,
            signal,
            ended_at: Some(Utc::now()),
        };
        let wake = self.announce(&ended).await;
        *self.progress.lock().unwrap() = ended;
        self.done.send_replace(true);
        if wake {
            self.wake_parent();
        }
    }

    fn request_stop(&self, reason: Stop) {
        self.stop.send_if_modified(|current| {
            current.is_none() && {
                *current = Some(reason);
                if reason == Stop::User {
                    let _ = self.stopped_by.set("user");
                }
                true
            }
        });
    }

    /// 終わるまで待つ。`limit` を過ぎたら諦める。
    async fn wait_done(&self, limit: Duration) {
        let mut done = self.done.subscribe();
        let _ = tokio::time::timeout(limit, done.wait_for(|done| *done)).await;
    }

    fn view(&self, tail: Option<usize>) -> Snapshot {
        let progress = self.progress.lock().unwrap();
        Snapshot {
            id: self.id.clone(),
            label: self.label.clone(),
            command: shown(&self.command),
            status: progress.status,
            exit_code: progress.exit_code,
            signal: progress.signal,
            started_at: self.started_at,
            ended_at: progress.ended_at,
            place: self.place.clone(),
            cwd: self.cwd.clone(),
            output_bytes: self.output.total(),
            truncated: self.output.truncated(),
            tail: tail.map(|n| self.tail_text(n)),
            stopped_by: progress
                .status
                .eq(&Status::Killed)
                .then(|| self.stopped_by.get().map(|by| (*by).to_owned()))
                .flatten(),
        }
    }

    /// 末尾 `n` バイト以内の出力。伏せてから切る (切り口をまたぐ秘密値を残さない)。
    fn tail_text(&self, n: usize) -> String {
        let bytes = self.output.tail(n + TAIL_MARGIN).unwrap_or_default();
        // 先頭が UTF-8 の途中なら読み飛ばす。
        let start = bytes
            .iter()
            .position(|byte| byte & 0xC0 != 0x80)
            .unwrap_or(bytes.len());
        let mut text = String::from_utf8_lossy(&bytes[start..]).into_owned();
        self.redactor.redact_string(&mut text);
        if text.len() > n {
            let cut = text.ceil_char_boundary(text.len() - n);
            text.drain(..cut);
        }
        text
    }

    fn belongs_to(&self, owner: &str, key: &str) -> bool {
        self.owner == owner && self.key == key
    }
}

fn shown(command: &str) -> String {
    match command.char_indices().nth(COMMAND_SHOWN_CHARS) {
        Some((end, _)) => format!("{}…", &command[..end]),
        None => command.to_owned(),
    }
}

/// ある時点の 1 本の見え方。
#[derive(Debug)]
pub(crate) struct Snapshot {
    id: String,
    label: Option<String>,
    command: String,
    pub(crate) status: Status,
    exit_code: Option<i32>,
    signal: Option<i32>,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    place: String,
    cwd: String,
    output_bytes: u64,
    truncated: bool,
    tail: Option<String>,
    /// 利用者が Console から止めたら `user`。
    stopped_by: Option<String>,
}

impl Snapshot {
    pub(crate) fn json(&self) -> Value {
        let mut value = json!({
            "command_id": self.id,
            "label": self.label,
            "command": self.command,
            "status": self.status.as_str(),
            "exit_code": self.exit_code,
            "output_bytes": self.output_bytes,
            "truncated": self.truncated,
            "started_at": self.started_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            "ended_at": self.ended_at.map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
            "place": self.place,
            "cwd": self.cwd,
        });
        if let Some(signal) = self.signal {
            value["signal"] = json!(signal);
        }
        if let Some(by) = &self.stopped_by {
            value["stopped_by"] = json!(by);
        }
        if let Some(tail) = &self.tail {
            value["output_tail"] = json!(tail);
        }
        value
    }
}

/// 起動の依頼。権限と cwd の検査は呼び出し側 (`tool.rs`) が済ませている。
pub(crate) struct StartRequest {
    pub(crate) owner: String,
    pub(crate) key: String,
    pub(crate) command: String,
    pub(crate) label: Option<String>,
    /// turn の作業フォルダ (実パス)。隔離のときに bind するのはこれだけ。
    pub(crate) root: PathBuf,
    /// 作業フォルダの内側と確かめた絶対パス (`root` の下)。
    pub(crate) cwd: PathBuf,
    pub(crate) place: RunPlace,
    pub(crate) timeout: Option<Duration>,
    pub(crate) secrets: Vec<String>,
}

/// 枠を確保したあとの 1 本 (まだ動いていない)。
struct Admitted {
    entry: Arc<Entry>,
    work: crate::work_gauge::WorkGuard,
    stop: watch::Receiver<Option<Stop>>,
    command: String,
    root: PathBuf,
    cwd: PathBuf,
    place: RunPlace,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum StartError {
    Draining,
    /// 通常の Host の更新が、実行中の作業の終わりを待っている。新しく始めると待ちが終わらない。
    UpdateWaiting,
    /// 出力の置き場の親が使えない (symlink・他人の持ち物・0700 でない、作れない)。
    Storage(String),
    EmptyCommand,
    CommandTooLong,
    TimeoutRange(Duration),
    ConversationLimit(usize),
    OwnerLimit(usize),
    HostLimit(usize),
    Spawn(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Draining => {
                f.write_str("Kotoyose is restarting; try again afterwards")
            }
            Self::UpdateWaiting => f.write_str(
                "Kotoyose is waiting to apply a Host update and does not start new commands until it has restarted; try again afterwards",
            ),
            Self::Storage(reason) => write!(
                f,
                "This Host cannot keep command output: its output folder is not usable ({reason}). Ask the administrator to check KOTOYOSE_COMMANDS_DIR"
            ),
            Self::EmptyCommand => f.write_str("command is required"),
            Self::CommandTooLong => {
                write!(f, "command is too long (at most {COMMAND_MAX_BYTES} bytes)")
            }
            Self::TimeoutRange(max) => write!(
                f,
                "timeout_minutes must be between 1 and {}",
                max.as_secs() / 60
            ),
            Self::ConversationLimit(limit) => write!(
                f,
                "This conversation already has {limit} commands running; wait for one to finish or cancel one"
            ),
            Self::OwnerLimit(limit) => write!(
                f,
                "{limit} commands are already running for this account across its conversations; wait for one to finish or cancel one"
            ),
            Self::HostLimit(limit) => write!(
                f,
                "{limit} commands are already running on this Host; try again later"
            ),
            Self::Spawn(message) => write!(f, "Could not start the command: {message}"),
        }
    }
}

/// 状態フォルダの下の、コマンドの出力の置き場の既定。`KOTOYOSE_COMMANDS_DIR` で変えられる。
pub fn default_dir() -> PathBuf {
    std::env::var_os("KOTOYOSE_COMMANDS_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                .join(".local/share/kotoyose/commands")
        })
}

/// 1 本の出力の置き場 (この Host の置き場の下の `<id>`、0700)。行が消えるときに一緒に消える。
/// 作る場所はこの Host の置き場の中だけなので、起動時の掃除 (ほかの Host の置き場だけが対象) と重ならない。
struct OutputDir(PathBuf);

impl OutputDir {
    fn create(root: &Path, id: &str) -> std::io::Result<Self> {
        let path = root.join(id);
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for OutputDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 掃除のための、終わった 1 本の (終了時刻, id, (持ち主, 会話), 保存済みのバイト数)。
type Finished = (DateTime<Utc>, String, (String, String), u64);

/// 掃除の間隔。
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// Host 全体のコマンドの管理。`AppState` が 1 つ持つ。
pub struct Commands {
    work: Arc<WorkGauge>,
    limits: Limits,
    /// 出力の置き場の親。最初に使うときに確かめる (`store`)。
    dir: PathBuf,
    book: Mutex<HashMap<String, Arc<Entry>>>,
    /// この Host の置き場 (`book` より後に落ちる: 行の出力を消してから置き場を片付ける)。
    store: Mutex<Option<Arc<Store>>>,
    /// 表と通知の持ち主。`attach` で 1 度だけ結ぶ。
    sink: Arc<OnceLock<Weak<AppState>>>,
}

impl Commands {
    pub fn new(work: Arc<WorkGauge>, dir: PathBuf) -> Self {
        Self::with_limits(work, Limits::default(), dir)
    }

    pub fn with_limits(work: Arc<WorkGauge>, limits: Limits, dir: PathBuf) -> Self {
        Self {
            work,
            limits,
            dir,
            book: Mutex::default(),
            store: Mutex::default(),
            sink: Arc::default(),
        }
    }

    /// 表 (`sessions`) と親の会話への通知 (`delegation`) を持つ `AppState` に結ぶ。結ばなければメモリだけで動く。
    /// 弱い参照を持つので、`Arc::get_mut` で状態を組み立て終えたあと (`build_router`) に呼ぶ。2 度目以降は何もしない。
    pub fn attach(&self, state: &Arc<AppState>) {
        let _ = self.sink.set(Arc::downgrade(state));
    }

    /// この Host の出力の置き場。最初に使うときに、親を確かめてロックを取る。使えない親は、使わずに断る
    /// (失敗は覚えず、直したあとの次の呼び出しでやり直す)。
    fn store(&self) -> Result<Arc<Store>, String> {
        let mut slot = self.store.lock().unwrap();
        if let Some(store) = &*slot {
            return Ok(store.clone());
        }
        match Store::open(&self.dir) {
            Ok(store) => Ok(slot.insert(Arc::new(store)).clone()),
            Err(reason) => {
                tracing::warn!(dir = %self.dir.display(), %reason, "the command output folder is not usable");
                Err(reason)
            }
        }
    }

    pub(crate) fn limits(&self) -> &Limits {
        &self.limits
    }

    /// この Host の出力の置き場 (試験が中身を見る)。
    #[cfg(test)]
    fn store_root(&self) -> PathBuf {
        self.store().unwrap().root().to_owned()
    }

    /// 枠を確保する。命令・時間の検査、出力の置き場、台帳への登録 (同時数の上限) までで、まだ何も動かさない。
    /// 起動できなかったら、呼び出し側が台帳から外す (`unregister`)。
    fn admit(&self, request: StartRequest) -> Result<Admitted, StartError> {
        // 通常の更新が実行中の作業の終わりを待っているときは、新しく始めない (待ちが終わらなくなる)。
        if self.work.update_waiting() {
            return Err(StartError::UpdateWaiting);
        }
        let work = self.work.enter().map_err(|_| StartError::Draining)?;
        let command = request.command.trim_end().to_owned();
        if command.trim().is_empty() {
            return Err(StartError::EmptyCommand);
        }
        if command.len() > COMMAND_MAX_BYTES {
            return Err(StartError::CommandTooLong);
        }
        let timeout = match request.timeout {
            None => self.limits.default_timeout,
            Some(timeout) if timeout.is_zero() || timeout > self.limits.max_timeout => {
                return Err(StartError::TimeoutRange(self.limits.max_timeout));
            }
            Some(timeout) => timeout,
        };
        let store = self.store().map_err(StartError::Storage)?;
        let id = store::new_command_id();
        let dir = OutputDir::create(store.root(), &id)
            .map_err(|error| StartError::Spawn(error.to_string()))?;
        let output = Output::create(&dir.0, self.limits.output_bytes)
            .map_err(|error| StartError::Spawn(error.to_string()))?;
        let redactor = Redactor::new(request.secrets);
        let mut shown_command = command.clone();
        redactor.redact_string(&mut shown_command);
        let label = request
            .label
            .map(|label| label.chars().take(LABEL_MAX_CHARS).collect::<String>())
            .map(|label| label.trim().to_owned())
            .filter(|label| !label.is_empty())
            .map(|mut label| {
                redactor.redact_string(&mut label);
                label
            });
        let (stop, stop_receiver) = watch::channel(None);
        let entry = Arc::new(Entry {
            id,
            owner: request.owner,
            key: request.key,
            label,
            command: shown_command,
            place: request.place.label(),
            cwd: request.cwd.to_string_lossy().into_owned(),
            started_at: Utc::now(),
            timeout,
            output,
            redactor,
            progress: Mutex::new(Progress {
                status: Status::Running,
                exit_code: None,
                signal: None,
                ended_at: None,
            }),
            stop,
            done: watch::channel(false).0,
            pid: AtomicU32::new(0),
            stopped_by: OnceLock::new(),
            proc_token: OnceLock::new(),
            sink: self.sink.clone(),
            removed: Arc::default(),
            host: store
                .root()
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            started_write: Mutex::new(None),
            finishing: AtomicBool::new(false),
            _dir: dir,
        });
        // 数えてから起動する間も、この 1 本は実行中として数える (同時の起動で上限を超えない)。
        let (evicted, admitted) = {
            let mut book = self.book.lock().unwrap();
            let evicted = self.evict(&mut book, Utc::now());
            let (mut host, mut owner, mut conversation) = (0, 0, 0);
            for running in book.values().filter(|e| e.status() == Status::Running) {
                host += 1;
                owner += usize::from(running.owner == entry.owner);
                conversation += usize::from(running.belongs_to(&entry.owner, &entry.key));
            }
            let admitted = if conversation >= self.limits.per_conversation {
                Err(StartError::ConversationLimit(self.limits.per_conversation))
            } else if owner >= self.limits.per_owner {
                Err(StartError::OwnerLimit(self.limits.per_owner))
            } else if host >= self.limits.per_host {
                Err(StartError::HostLimit(self.limits.per_host))
            } else {
                book.insert(entry.id.clone(), entry.clone());
                Ok(())
            };
            (evicted, admitted)
        };
        // 消す行の出力の置き場は、ロックの外で消す。表の行も同じ理由で消す (上限で断るときも、外した行は消す)。
        self.drop_rows(evicted.iter().map(|entry| entry.id.clone()).collect());
        drop(evicted);
        admitted?;
        Ok(Admitted {
            entry,
            work,
            stop: stop_receiver,
            command,
            root: request.root,
            cwd: request.cwd,
            place: request.place,
        })
    }

    /// 起動できなかった 1 本を台帳から外す (出力の置き場も消える)。
    fn unregister(&self, id: &str) {
        self.book.lock().unwrap().remove(id);
    }

    /// Host の上で起動する (`Local` / `Isolated`)。成功すると、実行中の 1 本として数えられ、終わるまで `WorkGuard` を持つ。
    /// tokio の実行中に呼ぶ。Child の上で動かすのは `start_on_child`。
    pub(crate) fn start(&self, request: StartRequest) -> Result<Snapshot, StartError> {
        if matches!(request.place, RunPlace::Child(_)) {
            return Err(StartError::Spawn(
                "commands on a Child start through the Child link".into(),
            ));
        }
        let Admitted {
            entry,
            work,
            stop: stop_receiver,
            command,
            root,
            cwd,
            place,
        } = self.admit(request)?;
        let spawned = match run::spawn(&entry.id, &command, &root, &cwd, place) {
            Ok(spawned) => spawned,
            Err(message) => {
                self.unregister(&entry.id);
                return Err(StartError::Spawn(message));
            }
        };
        // task が動き出す前でも止められるよう、pid はここで記録する。
        if let Some(pid) = spawned.pid() {
            entry.pid.store(pid, Ordering::SeqCst);
            if let Some(token) = ledger::process_token(pid) {
                let _ = entry.proc_token.set(token);
            }
        }
        entry.persist_started();
        tokio::spawn(run::supervise(
            entry.clone(),
            work,
            self.work.watch_draining(),
            spawned,
            stop_receiver,
        ));
        Ok(entry.view(None))
    }

    /// Child の上で起動する。Child が検査して起動した (`command_status`) か、断った (`command_error`) まで待つ。
    /// 枠・上限・出力の置き場・台帳は Host の上のコマンドと同じ。tokio の実行中に呼ぶ。
    pub(crate) async fn start_on_child(
        &self,
        hub: &Arc<ChildHub>,
        request: StartRequest,
    ) -> Result<Snapshot, StartError> {
        let RunPlace::Child(target) = request.place.clone() else {
            return Err(StartError::Spawn("the command is not for a Child".into()));
        };
        let Admitted {
            entry,
            work,
            stop,
            command,
            root,
            ..
        } = self.admit(request)?;
        let start = kotoyose_protocol::command::StartRequest {
            command_id: entry.id.clone(),
            command,
            root: root.to_string_lossy().into_owned(),
            cwd: target.cwd,
            timeout_seconds: entry.timeout.as_secs(),
            output_limit_bytes: self.limits.output_bytes,
        };
        let relay = match remote::open(hub, &target.name, &start).await {
            Ok(relay) => relay,
            Err(message) => {
                self.unregister(&entry.id);
                return Err(StartError::Spawn(message));
            }
        };
        let relay = match remote::await_started(relay).await {
            Ok(relay) => relay,
            Err(message) => {
                self.unregister(&entry.id);
                return Err(StartError::Spawn(message));
            }
        };
        entry.persist_started();
        tokio::spawn(remote::supervise(
            entry.clone(),
            work,
            self.work.watch_draining(),
            relay,
            stop,
        ));
        Ok(entry.view(None))
    }

    /// 状態。`wait` があり実行中なら、その時間まで終わりを待つ。持ち主の会話のものだけ。
    pub(crate) async fn status(
        &self,
        owner: &str,
        key: &str,
        id: &str,
        tail: usize,
        wait: Option<Duration>,
    ) -> Option<Snapshot> {
        let entry = self.find(owner, key, id)?;
        if let Some(wait) = wait
            && entry.status() == Status::Running
        {
            entry.wait_done(wait).await;
        }
        Some(entry.view(Some(tail)))
    }

    /// 会話のコマンドの一覧 (出力の末尾は付けない)。始めた順。
    pub(crate) fn list(&self, owner: &str, key: &str) -> Vec<Snapshot> {
        let mut entries: Vec<_> = self
            .book
            .lock()
            .unwrap()
            .values()
            .filter(|entry| entry.belongs_to(owner, key))
            .cloned()
            .collect();
        entries.sort_by_key(|entry| (entry.started_at, entry.id.clone()));
        entries.iter().map(|entry| entry.view(None)).collect()
    }

    /// 取り消して、終わった状態を返す (終わるまで `wait` を上限に待つ)。終わっているものは状態をそのまま返す。
    pub(crate) async fn cancel(
        &self,
        owner: &str,
        key: &str,
        id: &str,
        tail: usize,
        wait: Duration,
    ) -> Option<Snapshot> {
        self.cancel_as(owner, key, id, tail, wait, Stop::Cancelled)
            .await
    }

    /// `cancel` で、止める理由を選ぶ (Console からは `Stop::User`)。
    pub(crate) async fn cancel_as(
        &self,
        owner: &str,
        key: &str,
        id: &str,
        tail: usize,
        wait: Duration,
        reason: Stop,
    ) -> Option<Snapshot> {
        let entry = self.find(owner, key, id)?;
        if entry.status() == Status::Running {
            entry.request_stop(reason);
            entry.wait_done(wait).await;
        }
        Some(entry.view(Some(tail)))
    }

    /// 実行中のものをすべて止める (Host の停止)。プロセスグループへ直接 KILL も送る。
    pub fn stop_all(&self) {
        let entries: Vec<_> = self.book.lock().unwrap().values().cloned().collect();
        for entry in entries {
            if entry.status() == Status::Running {
                entry.request_stop(Stop::Lost);
                let pid = entry.pid.load(Ordering::SeqCst);
                if pid != 0 {
                    kotoyose_runtime::isolation::kill_tree(Some(pid));
                }
            }
        }
    }

    /// 止めて、行も出力の置き場もすべて消す (試験の後始末)。
    pub fn purge(&self) {
        self.stop_all();
        let entries: Vec<_> = self.book.lock().unwrap().drain().map(|(_, e)| e).collect();
        drop(entries);
    }

    /// 実行中の数 (Host 全体)。
    pub fn running(&self) -> usize {
        self.book
            .lock()
            .unwrap()
            .values()
            .filter(|entry| entry.status() == Status::Running)
            .count()
    }

    /// 実行中のコマンドがある会話と、その数。
    pub(crate) fn running_by_conversation(&self, owner: &str) -> BTreeMap<String, usize> {
        let mut conversations = BTreeMap::new();
        for entry in self.book.lock().unwrap().values() {
            if entry.owner == owner && entry.status() == Status::Running {
                *conversations.entry(entry.key.clone()).or_default() += 1;
            }
        }
        conversations
    }

    fn find(&self, owner: &str, key: &str, id: &str) -> Option<Arc<Entry>> {
        self.book
            .lock()
            .unwrap()
            .get(id)
            .filter(|entry| entry.belongs_to(owner, key))
            .cloned()
    }

    /// 起動時に 1 度呼ぶ。前の実行が残した出力を消す。消した数を返す。
    /// 消すのは、ロックを取れた (= 持ち主の Host がもういない) `host_<hex>` の中の、名前が `cmd_<16 桁の hex>` で
    /// 本物のフォルダのものだけ。生きている別の Host (同じ HOME) の出力と、置き場にある知らないものには触らない。
    /// 親が使えないときは何もしない。
    pub fn sweep_leftovers(&self) -> usize {
        self.store().map_or(0, |store| store.sweep_dead_hosts())
    }

    /// 終わって保持の時間を過ぎたもの、保存量の上限を超えた分 (古いものから) を消す。消した数を返す。
    /// 表の行は消さない (呼び出し側が `sweep_ids` の結果で消す)。試験が時刻を渡して使う。
    #[cfg(test)]
    pub(crate) fn sweep(&self, now: DateTime<Utc>) -> usize {
        self.sweep_ids(now).len()
    }

    /// `sweep` と同じで、外した行の ID を返す。
    pub(crate) fn sweep_ids(&self, now: DateTime<Utc>) -> Vec<String> {
        let evicted = self.evict(&mut self.book.lock().unwrap(), now);
        // 出力の置き場の削除はロックの外で行う (ここで行の最後の持ち主が落ちる)。
        evicted.iter().map(|entry| entry.id.clone()).collect()
    }

    /// 台帳から外した行を、表からも消す。結んでいなければ何もしない。tokio の実行中に呼ぶ。
    fn drop_rows(&self, ids: Vec<String>) {
        if ids.is_empty() {
            return;
        }
        let Some(state) = self.sink.get().and_then(Weak::upgrade) else {
            return;
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if let Err(error) = state.sessions.delete_commands(&ids).await {
                    tracing::warn!(%error, "removing command rows failed");
                }
            });
        }
    }

    /// 会話の削除。その会話のコマンドを止め (プロセスグループごと)、台帳と出力の置き場から外す。
    /// 表の行は、会話の削除の中で消える (`delete_session`)。外した行は以後、表にも通知にも書かない。
    pub fn forget_conversation(&self, key: &str) {
        let entries: Vec<_> = {
            let mut book = self.book.lock().unwrap();
            let ids: Vec<_> = book
                .values()
                .filter(|entry| entry.is_stored_in(key))
                .map(|entry| entry.id.clone())
                .collect();
            ids.iter().filter_map(|id| book.remove(id)).collect()
        };
        for entry in entries {
            entry.removed.store(true, Ordering::SeqCst);
            if entry.status() == Status::Running {
                entry.request_stop(Stop::Lost);
                kotoyose_runtime::isolation::kill_tree(
                    Some(entry.pid.load(Ordering::SeqCst)).filter(|pid| *pid != 0),
                );
            }
        }
    }

    /// 定期的な掃除を始める。`Commands` が落ちたら止まる。tokio の実行中に 1 度だけ呼ぶ。
    pub fn spawn_sweeper(self: &Arc<Self>) {
        let commands = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(SWEEP_INTERVAL);
            loop {
                tick.tick().await;
                let Some(commands) = commands.upgrade() else {
                    break;
                };
                let now = Utc::now();
                let sweeper = commands.clone();
                let ids = tokio::task::spawn_blocking(move || sweeper.sweep_ids(now))
                    .await
                    .unwrap_or_default();
                commands.drop_rows(ids);
                commands.purge_expired_rows(now).await;
            }
        });
    }

    /// 掃除の本体。外した行を返す (呼び出し側がロックの外で落とすと、出力の置き場が消える)。
    fn evict(&self, book: &mut HashMap<String, Arc<Entry>>, now: DateTime<Utc>) -> Vec<Arc<Entry>> {
        let retention =
            chrono::Duration::from_std(self.limits.retention).unwrap_or(chrono::Duration::MAX);
        let ended = |entry: &Arc<Entry>| entry.progress.lock().unwrap().ended_at;
        let mut removed = Vec::new();
        let mut take = |book: &mut HashMap<String, Arc<Entry>>, id: &str| {
            removed.extend(book.remove(id));
        };
        // 1. 保持の時間を過ぎたもの。
        let expired: Vec<String> = book
            .iter()
            .filter(|(_, entry)| ended(entry).is_some_and(|end| now - end >= retention))
            .map(|(id, _)| id.clone())
            .collect();
        for id in &expired {
            take(book, id);
        }
        // 2. 保存量の上限。終わったものを古い順に消す (実行中は消さない)。会話ごと、そのあと Host 全体。
        let mut finished: Vec<Finished> = book
            .values()
            .filter_map(|entry| {
                ended(entry).map(|end| {
                    (
                        end,
                        entry.id.clone(),
                        (entry.owner.clone(), entry.key.clone()),
                        entry.output.stored(),
                    )
                })
            })
            .collect();
        finished.sort();
        let mut per_conversation: HashMap<(String, String), u64> = HashMap::new();
        for (_, _, group, bytes) in &finished {
            *per_conversation.entry(group.clone()).or_default() += bytes;
        }
        let mut host: u64 = finished.iter().map(|(_, _, _, bytes)| bytes).sum();
        for (_, id, group, bytes) in &finished {
            let over_group = per_conversation[group] > self.limits.retained_per_conversation_bytes;
            if over_group || host > self.limits.retained_host_bytes {
                take(book, id);
                *per_conversation.get_mut(group).unwrap() -= bytes;
                host -= bytes;
            }
        }
        removed
    }
}

/// 作業場所 (`root`) の内側の cwd を決める。相対は `root` から。symlink を解いた実パスで比べる。
/// 返すのは実パスで、`root` の実パスの下にある。
pub(crate) fn resolve_cwd(root: &Path, requested: Option<&str>) -> Option<PathBuf> {
    let target = match requested.map(str::trim).filter(|path| !path.is_empty()) {
        None => root.to_owned(),
        Some(path) if Path::new(path).is_absolute() => PathBuf::from(path),
        Some(path) => root.join(path),
    };
    kotoyose_runtime::isolation::validate_cwd(&target, &[root.to_owned()]).ok()
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(all(test, target_os = "linux"))]
mod ledger_tests;
