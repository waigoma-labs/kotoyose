//! ページから渡された `File` を、同じ PC の Child の受け取り場に置くときの判断。OS に依らない部品だけを置く
//! (受け取り場のファイル操作は `inbox`、WebView2 の受け口は `place_windows`)。
//!
//! 契約 (Console 側は `assets/console/js/core/desktop-bridge.js` の `placeFile`):
//!
//! ```json
//! chrome.webview.postMessageWithAdditionalObjects('{"type":"place_file","id":"<uuid>"}', [file])
//! window.ipc.postMessage('{"type":"place_file_cancel","id":"<uuid>"}')
//! // 応答は window のイベント kotoyose:file-placed の detail
//! {"id":"<uuid>","copied":0,"size":10}
//! {"id":"<uuid>","ok":true,"size":10,"sha256":"<hex>"}
//! {"id":"<uuid>","ok":false,"reason":"not_here"}
//! ```
//!
//! パスはページにもログにも出さない。応答に入るのは、id・大きさ・sha256・固定の理由の語だけ。

use std::{
    collections::HashMap,
    io::{self, Read, Write},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::ipc::{self, Mode};

/// 応答を知らせるイベントの名前。
pub const REPLY_EVENT: &str = "kotoyose:file-placed";
/// 受け口を登録できた窓にだけ足す目印。`init.js` の `kotoyoseDesktop.files` が読む。
pub const FILES_MARK_SCRIPT: &str =
    "Object.defineProperty(window,\"__kotoyoseDesktopFiles\",{value:true});";
/// 1 ファイルの上限。Host と Child の上限 (2 GiB) と同じ値。
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// 同時に複写する数の上限。
pub const MAX_JOBS: usize = 3;
/// 進みを知らせる間隔の下限。
const PROGRESS_EVERY: Duration = Duration::from_secs(1);
/// 一度に読む大きさ。取り消しと進みは、この区切りごとに見る。
const BUFFER_BYTES: usize = 1024 * 1024;
/// `place_file` の JSON の上限 (byte)。
const MAX_REQUEST_BYTES: usize = 256;

/// ハイフン付き小文字の uuid の形か。受け取り場の外を指せる文字は通らない。
pub fn is_file_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                matches!(byte, b'0'..=b'9' | b'a'..=b'f')
            }
        })
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    PlaceFile { id: String },
}

/// `File` 付きのメッセージの本文から id を取り出す。
/// 知らない形には応答もしない (`None`)。
pub fn parse_request(json: &str) -> Option<String> {
    if json.len() > MAX_REQUEST_BYTES {
        return None;
    }
    let Request::PlaceFile { id } = serde_json::from_str(json).ok()?;
    is_file_id(&id).then_some(id)
}

/// このページの `File` を受け付けてよいか。Console のページだけ (入力画面は受け付けない)。
pub fn accepts_page(mode: &Mode, page_uri: &str) -> bool {
    matches!(mode, Mode::Console(_)) && ipc::accepts_origin(mode, page_uri)
}

/// 断る理由。ページに返すのはこの語だけ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// この PC に受け口が無い。
    NotHere,
    /// 使える添付が無い。
    NoFile,
    /// 元のファイルを読めない、または途中で変わった。
    Unreadable,
    /// 受け取り場に書けない。
    Disk,
    Busy,
    Cancelled,
    Failed,
}

impl Refusal {
    pub fn word(self) -> &'static str {
        match self {
            Self::NotHere => "not_here",
            Self::NoFile => "no_file",
            Self::Unreadable => "unreadable",
            Self::Disk => "disk",
            Self::Busy => "busy",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }
}

/// 断ったことと、どこで止まったか。ページに返すのは `reason` だけで、`at` と `os` は `desktop.log` に書く
/// (パスやファイル名は入れない)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refused {
    pub reason: Refusal,
    pub at: &'static str,
    /// Windows のエラー番号。
    pub os: Option<i32>,
}

impl Refused {
    pub fn new(reason: Refusal, at: &'static str) -> Self {
        Self {
            reason,
            at,
            os: None,
        }
    }

    pub fn io(reason: Refusal, at: &'static str, error: &io::Error) -> Self {
        Self {
            reason,
            at,
            os: error.raw_os_error(),
        }
    }

    /// `desktop.log` に書く 1 行。
    pub fn log_line(&self) -> String {
        let os = self.os.map(|os| format!(" os={os}")).unwrap_or_default();
        format!(
            "direct file transfer refused: {} at={}{os}",
            self.reason.word(),
            self.at
        )
    }
}

/// 添付のファイルのパスとして受け付ける形か。ドライブ文字から始まる絶対パスだけで、空・相対・
/// UNC (`\\server\share`)・device path (`\\?\`、`\\.\`)・代替データストリーム (`file:stream`) は断る。
/// 実在と種類は、開いて確かめる。
pub fn check_source_path(path: &str) -> Result<(), Refusal> {
    let bytes = path.as_bytes();
    let drive = bytes.len() > 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    if drive && !path[3..].contains([':', '\0']) {
        Ok(())
    } else {
        Err(Refusal::NoFile)
    }
}

/// ページに返す内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Progress { copied: u64, size: u64 },
    Done { size: u64, sha256: String },
    Refused(Refused),
}

/// 複写の task からイベントループへ渡す 1 件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub id: String,
    /// 要求を受けたときの、ページの世代。
    pub generation: u64,
    pub outcome: Outcome,
}

/// ページで実行するスクリプト。返してはいけないとき (ページが替わった、許した出どころでない) は `None`。
pub fn reply_script(
    report: &Report,
    generation: u64,
    mode: &Mode,
    page_uri: &str,
) -> Option<String> {
    if report.generation != generation || !accepts_page(mode, page_uri) {
        return None;
    }
    let id = &report.id;
    let detail = match &report.outcome {
        Outcome::Progress { copied, size } => json!({ "id": id, "copied": copied, "size": size }),
        Outcome::Done { size, sha256 } => {
            json!({ "id": id, "ok": true, "size": size, "sha256": sha256 })
        }
        Outcome::Refused(reason) => {
            json!({ "id": id, "ok": false, "reason": reason.reason.word() })
        }
    };
    // JSON の文字列の中にだけ現れる文字を逃がす。
    let detail = detail
        .to_string()
        .replace('<', "\\u003c")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    Some(format!(
        "window.dispatchEvent(new CustomEvent(\"{REPLY_EVENT}\",{{detail:{detail}}}));"
    ))
}

/// 進行中の複写の台帳。clone は同じ台帳を指す。
#[derive(Clone, Default)]
pub struct Jobs(Arc<Shared>);

#[derive(Default)]
struct Shared {
    /// id ごとの取り消しの印。
    active: Mutex<HashMap<String, Arc<AtomicBool>>>,
    idle: Condvar,
    generation: AtomicU64,
}

impl Shared {
    fn active(&self) -> MutexGuard<'_, HashMap<String, Arc<AtomicBool>>> {
        self.active.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Jobs {
    /// 枠を取る。同じ id が進行中か、同時数の上限なら `None`。
    pub fn begin(&self, id: &str) -> Option<Job> {
        let mut active = self.0.active();
        if active.len() >= MAX_JOBS || active.contains_key(id) {
            return None;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        active.insert(id.to_owned(), cancelled.clone());
        Some(Job {
            shared: self.0.clone(),
            id: id.to_owned(),
            cancelled,
        })
    }

    /// 進行中の複写が無い。
    pub fn is_idle(&self) -> bool {
        self.0.active().is_empty()
    }

    /// いまのページの世代。
    pub fn generation(&self) -> u64 {
        self.0.generation.load(Ordering::SeqCst)
    }

    pub fn cancel(&self, id: &str) {
        if let Some(cancelled) = self.0.active().get(id) {
            cancelled.store(true, Ordering::SeqCst);
        }
    }

    /// ページが替わる・アプリを終える。すべて止め、古い世代の応答は返さない。
    pub fn cancel_all(&self) {
        self.0.generation.fetch_add(1, Ordering::SeqCst);
        for cancelled in self.0.active().values() {
            cancelled.store(true, Ordering::SeqCst);
        }
    }

    /// すべて止めて、後片付け (`incoming` を消す) が済むのを `timeout` まで待つ。
    pub fn shutdown(&self, timeout: Duration) {
        self.cancel_all();
        let _ = self
            .0
            .idle
            .wait_timeout_while(self.0.active(), timeout, |active| !active.is_empty());
    }
}

/// 1 件の複写の枠。落とすと空く。
pub struct Job {
    shared: Arc<Shared>,
    id: String,
    cancelled: Arc<AtomicBool>,
}

impl Job {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn cancelled(&self) -> &AtomicBool {
        &self.cancelled
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.shared.active().remove(&self.id);
        self.shared.idle.notify_all();
    }
}

/// `size` byte を複写して、sha256 (小文字 16 進) を返す。
///
/// `progress` は始めに 0 で 1 回、その後は [`PROGRESS_EVERY`] ごとに呼ぶ。大きさが `size` と違えば、
/// 元のファイルが途中で変わったものとして [`Refusal::Unreadable`]。
pub fn copy<W: Write>(
    source: &mut impl Read,
    dest: &mut W,
    size: u64,
    cancelled: &AtomicBool,
    mut now: impl FnMut() -> Instant,
    mut progress: impl FnMut(&mut W, u64),
) -> Result<String, Refusal> {
    let mut buffer = vec![0; BUFFER_BYTES];
    let mut hash = Sha256::new();
    let mut copied = 0u64;
    let mut reported = now();
    progress(dest, 0);
    loop {
        if cancelled.load(Ordering::SeqCst) {
            return Err(Refusal::Cancelled);
        }
        let read = match source.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(Refusal::Unreadable),
        };
        copied += read as u64;
        if copied > size {
            return Err(Refusal::Unreadable);
        }
        hash.update(&buffer[..read]);
        dest.write_all(&buffer[..read]).map_err(|_| Refusal::Disk)?;
        let time = now();
        if time.duration_since(reported) >= PROGRESS_EVERY {
            reported = time;
            progress(dest, copied);
        }
    }
    if copied != size {
        return Err(Refusal::Unreadable);
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::console_url::ConsoleUrl;

    const ID: &str = "0f8b2c1a-1111-4222-8333-944455556666";
    const PAGE: &str = "https://harness.example.com/admin/ui#/chat";

    fn console() -> Mode {
        Mode::Console(ConsoleUrl::parse("https://harness.example.com").unwrap())
    }

    fn other(index: usize) -> String {
        format!("0f8b2c1a-1111-4222-8333-94445555666{index}")
    }

    #[test]
    fn the_request_is_a_type_and_a_lowercase_uuid_only() {
        let ok = format!(r#"{{"type":"place_file","id":"{ID}"}}"#);
        assert_eq!(parse_request(&ok).as_deref(), Some(ID));
        for bad in [
            format!(r#"{{"type":"place_file","id":"{}"}}"#, ID.to_uppercase()),
            format!(r#"{{"type":"place_file","id":"{}"}}"#, ID.replace('-', "")),
            format!(r#"{{"type":"place_file","id":"{ID}","path":"C:\\a"}}"#),
            format!(r#"{{"type":"other","id":"{ID}"}}"#),
            r#"{"type":"place_file","id":"..\\..\\..\\..\\..\\..\\..\\..\\..\\..\\..\\..\\"}"#
                .into(),
            r#"{"type":"place_file"}"#.into(),
            r#""place_file""#.into(),
            "null".into(),
            " ".repeat(MAX_REQUEST_BYTES + 1),
        ] {
            assert_eq!(parse_request(&bad), None, "{bad}");
        }
    }

    #[test]
    fn only_console_pages_may_hand_over_files() {
        assert!(accepts_page(&console(), PAGE));
        for page in ["https://evil.example.com/admin/ui", "null", "about:blank"] {
            assert!(!accepts_page(&console(), page), "{page}");
        }
        assert!(!accepts_page(&Mode::Setup, "null"));
        assert!(!accepts_page(&Mode::Setup, PAGE));
    }

    #[test]
    fn only_drive_letter_absolute_paths_are_sources() {
        for ok in [r"C:\Users\a\report.pdf", "d:/data/x", r"Z:\写真\a b.png"] {
            assert_eq!(check_source_path(ok), Ok(()), "{ok}");
        }
        for bad in [
            "",
            "report.pdf",
            r".\report.pdf",
            r"\Users\a",
            "C:report.pdf",
            r"C:\",
            r"\\server\share\a",
            "//server/share/a",
            r"\\?\C:\a",
            r"\\?\UNC\server\share\a",
            r"\\.\PhysicalDrive0",
            r"C:\a\file.txt:stream",
            "C:\\a\0b",
            "/etc/passwd",
            "1:\\a",
            "é:\\a",
        ] {
            assert_eq!(check_source_path(bad), Err(Refusal::NoFile), "{bad:?}");
        }
    }

    #[test]
    fn at_most_three_jobs_and_one_per_id() {
        let jobs = Jobs::default();
        let first = jobs.begin(ID).unwrap();
        assert!(jobs.begin(ID).is_none());
        let second = jobs.begin(&other(1)).unwrap();
        let _third = jobs.begin(&other(2)).unwrap();
        assert!(jobs.begin(&other(3)).is_none());
        drop(first);
        let fourth = jobs.begin(&other(3)).unwrap();

        jobs.cancel(&other(1));
        assert!(second.cancelled().load(Ordering::SeqCst));
        assert!(!fourth.cancelled().load(Ordering::SeqCst));
        jobs.cancel("unknown");
        let generation = jobs.generation();
        jobs.cancel_all();
        assert!(fourth.cancelled().load(Ordering::SeqCst));
        assert_eq!(jobs.generation(), generation + 1);
    }

    #[test]
    fn shutdown_waits_for_running_jobs_and_gives_up_after_the_timeout() {
        let jobs = Jobs::default();
        let job = jobs.begin(ID).unwrap();
        let worker = std::thread::spawn(move || {
            while !job.cancelled().load(Ordering::SeqCst) {
                std::thread::yield_now();
            }
        });
        jobs.shutdown(Duration::from_secs(10));
        assert!(jobs.0.active().is_empty());
        worker.join().unwrap();

        let _stuck = jobs.begin(ID).unwrap();
        jobs.shutdown(Duration::from_millis(10));
        assert_eq!(jobs.0.active().len(), 1);
    }

    #[test]
    fn replies_carry_the_fixed_shapes_as_data() {
        let script = |outcome| {
            let report = Report {
                id: ID.into(),
                generation: 3,
                outcome,
            };
            let script = reply_script(&report, 3, &console(), PAGE).unwrap();
            let detail = script
                .strip_prefix(
                    r#"window.dispatchEvent(new CustomEvent("kotoyose:file-placed",{detail:"#,
                )
                .and_then(|rest| rest.strip_suffix("}));"))
                .unwrap();
            serde_json::from_str::<serde_json::Value>(detail).unwrap()
        };
        assert_eq!(
            script(Outcome::Progress { copied: 0, size: 9 }),
            json!({ "id": ID, "copied": 0, "size": 9 })
        );
        assert_eq!(
            script(Outcome::Done {
                size: 9,
                sha256: "ab".into()
            }),
            json!({ "id": ID, "ok": true, "size": 9, "sha256": "ab" })
        );
        for (refusal, word) in [
            (Refusal::NotHere, "not_here"),
            (Refusal::NoFile, "no_file"),
            (Refusal::Unreadable, "unreadable"),
            (Refusal::Disk, "disk"),
            (Refusal::Busy, "busy"),
            (Refusal::Cancelled, "cancelled"),
            (Refusal::Failed, "failed"),
        ] {
            assert_eq!(
                script(Outcome::Refused(Refused::new(refusal, "test"))),
                json!({ "id": ID, "ok": false, "reason": word })
            );
        }
    }

    #[test]
    fn nothing_is_replied_to_another_page() {
        let report = Report {
            id: ID.into(),
            generation: 1,
            outcome: Outcome::Refused(Refused::new(Refusal::Failed, "test")),
        };
        assert!(reply_script(&report, 1, &console(), PAGE).is_some());
        assert_eq!(reply_script(&report, 2, &console(), PAGE), None);
        assert_eq!(
            reply_script(&report, 1, &console(), "https://evil.example.com/admin"),
            None
        );
        assert_eq!(reply_script(&report, 1, &Mode::Setup, "null"), None);
    }

    fn run(data: &[u8], size: u64, step: Duration) -> (Result<String, Refusal>, Vec<u64>, Vec<u8>) {
        let mut clock = Instant::now();
        let mut progress = Vec::new();
        let mut out = Vec::new();
        let result = copy(
            &mut &data[..],
            &mut out,
            size,
            &AtomicBool::new(false),
            || {
                clock += step;
                clock
            },
            |_, copied| progress.push(copied),
        );
        (result, progress, out)
    }

    #[test]
    fn copies_and_hashes_the_bytes() {
        let (result, progress, out) = run(b"abc", 3, Duration::ZERO);
        assert_eq!(
            result.unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!((progress, out.as_slice()), (vec![0], &b"abc"[..]));
        assert!(run(b"", 0, Duration::ZERO).0.is_ok());
    }

    #[test]
    fn progress_is_reported_at_most_once_a_second() {
        let data = vec![7; BUFFER_BYTES * 8];
        let size = data.len() as u64;
        let chunk = BUFFER_BYTES as u64;
        // 区切りごとに 0.25 秒なら、4 区切りに 1 回。
        let (_, progress, _) = run(&data, size, Duration::from_millis(250));
        assert_eq!(progress, [0, 4 * chunk, 8 * chunk]);
        let (_, progress, _) = run(&data, size, Duration::from_millis(1));
        assert_eq!(progress, [0]);
    }

    #[test]
    fn a_source_that_changed_size_is_unreadable() {
        for size in [2, 4] {
            assert_eq!(
                run(b"abc", size, Duration::ZERO).0,
                Err(Refusal::Unreadable),
                "{size}"
            );
        }
    }

    #[test]
    fn copy_stops_on_cancel_and_tells_read_and_write_failures_apart() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("broken"))
            }
        }
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::from(io::ErrorKind::StorageFull))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let go = AtomicBool::new(false);
        let stop = AtomicBool::new(true);
        let now = Instant::now;
        assert_eq!(
            copy(&mut Broken, &mut Vec::new(), 1, &go, now, |_, _| {}),
            Err(Refusal::Unreadable)
        );
        assert_eq!(
            copy(&mut &b"a"[..], &mut Broken, 1, &go, now, |_, _| {}),
            Err(Refusal::Disk)
        );
        assert_eq!(
            copy(&mut &b"a"[..], &mut Vec::new(), 1, &stop, now, |_, _| {}),
            Err(Refusal::Cancelled)
        );
    }
}
