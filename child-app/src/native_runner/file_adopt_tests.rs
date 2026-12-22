//! 直接渡し。アプリの代わりに、試験が受け口へ `incoming` を書く。
use super::*;
use crate::native_runner::file_receive::{Limits, make_removable};
use kotoyose_protocol::file_transfer::{PutRequest, TurnFiles};
use std::time::Duration;

const A: &str = "11111111-1111-4111-8111-111111111111";
const B: &str = "22222222-2222-4222-8222-222222222222";
const C: &str = "33333333-3333-4333-8333-333333333333";

fn sha(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct Inbox {
    #[cfg_attr(not(unix), allow(dead_code))]
    temp: tempfile::TempDir,
    root: PathBuf,
    store: Arc<FileStore>,
}

/// 受け取ったフォルダは書き込み禁止なので、一時フォルダを消せるように戻す。
impl Drop for Inbox {
    fn drop(&mut self) {
        make_removable(&self.root);
    }
}

fn inbox(limits: Limits) -> Inbox {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("kotoyose-files");
    let store = Arc::new(FileStore::new(Some(root.clone()), limits));
    Inbox { temp, root, store }
}

impl Inbox {
    fn expect(&self, id: &str, name: &str, size: usize) -> Result<(), FailureReason> {
        let request = ExpectRequest {
            id: id.into(),
            name: name.into(),
            size: size as u64,
        };
        self.store
            .expect_file(&request, &Arc::default())
            .map(|_| ())
            .map_err(|error| error.reason)
    }

    fn folder(&self, id: &str) -> PathBuf {
        folder_of(&self.root, id)
    }

    fn incoming(&self, id: &str) -> PathBuf {
        self.folder(id).join(wire::INCOMING)
    }

    /// 受け口を作って、アプリの代わりに中身を書く。
    fn place(&self, id: &str, body: &[u8]) {
        self.expect(id, "a.bin", body.len()).unwrap();
        fs::write(self.incoming(id), body).unwrap();
    }

    fn adopt(&self, id: &str, body: &[u8]) -> Result<PathBuf, FailureReason> {
        self.adopt_with(&request(id, body), &Arc::default())
    }

    fn adopt_with(
        &self,
        request: &AdoptRequest,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<PathBuf, FailureReason> {
        self.store
            .adopt_file(request, cancelled)
            .map(|result| PathBuf::from(result.path))
            .map_err(|error| error.reason)
    }

    /// 目印を除く、置き場の直下の名前。
    fn entries(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&self.root)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().into_string().unwrap())
                    .filter(|name| name != ".kotoyose-child-inbox")
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn reserved(&self) -> usize {
        self.store.lock().expects.len()
    }
}

fn request(id: &str, body: &[u8]) -> AdoptRequest {
    AdoptRequest {
        id: id.into(),
        name: "a.bin".into(),
        size: body.len() as u64,
        sha256: sha(body),
    }
}

#[test]
fn a_placed_file_is_published_like_a_received_one() {
    let inbox = inbox(Limits::default());
    // 書き写しの区切りをまたぐ大きさと、空。
    let big: Vec<u8> = (0..COPY_BYTES * 2 + 3).map(|i| (i % 251) as u8).collect();
    for (id, body) in [(A, big.as_slice()), (B, b"".as_slice())] {
        inbox.place(id, body);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(inbox.folder(id)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        let path = inbox.adopt(id, body).unwrap();
        assert_eq!(path, inbox.root.join(id).join("a.bin"));
        assert_eq!(fs::read(&path).unwrap(), body);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o400);
            assert_eq!(mode(&inbox.root.join(id)), 0o500);
        }
    }
    assert_eq!(inbox.entries(), [A, B]);
    assert_eq!(inbox.reserved(), 0);

    // 分割送信で受けたものと同じく、turn で見せて、消せる。
    let attached = inbox
        .store
        .attach(&TurnFiles {
            files: vec![A.into()],
            earlier_files: vec![],
        })
        .unwrap();
    assert_eq!(attached.dirs.dirs, [inbox.root.join(A)]);
    assert_eq!(
        inbox.store.remove(A).map_err(|e| e.reason),
        Err(FailureReason::InUse)
    );
    drop(attached);
    inbox.store.remove(A).unwrap();
    assert_eq!(inbox.entries(), [B]);
}

#[test]
fn a_wrong_file_is_refused_and_the_reservation_is_returned() {
    let inbox = inbox(Limits::default());
    let body = b"0123456789";
    type Change = fn(&Inbox);
    let cases: [(Change, FailureReason); 4] = [
        (
            |i| fs::write(i.incoming(A), b"012345678").unwrap(),
            FailureReason::SizeMismatch,
        ),
        (
            |i| fs::write(i.incoming(A), b"0123456789x").unwrap(),
            FailureReason::SizeMismatch,
        ),
        (
            |i| fs::write(i.incoming(A), b"9876543210").unwrap(),
            FailureReason::Sha256Mismatch,
        ),
        (
            |i| fs::remove_file(i.incoming(A)).unwrap(),
            FailureReason::Storage,
        ),
    ];
    for (change, reason) in cases {
        inbox.place(A, body);
        change(&inbox);
        assert_eq!(inbox.adopt(A, body), Err(reason));
        assert_eq!(inbox.entries(), Vec::<String>::new(), "{reason:?}");
        assert_eq!(inbox.reserved(), 0, "{reason:?}");
    }

    // 名前や大きさが受け口と違う要求も、そこで終わる。
    for wrong in [
        AdoptRequest {
            name: "b.bin".into(),
            ..request(A, body)
        },
        AdoptRequest {
            size: 9,
            ..request(A, body)
        },
        AdoptRequest {
            sha256: "A".repeat(64),
            ..request(A, body)
        },
    ] {
        inbox.place(A, body);
        assert_eq!(
            inbox.adopt_with(&wrong, &Arc::default()),
            Err(FailureReason::InvalidRequest)
        );
        assert_eq!((inbox.reserved(), inbox.entries().len()), (0, 0));
    }
    // 受け口が無い。
    assert_eq!(inbox.adopt(A, body), Err(FailureReason::Storage));
}

#[test]
fn a_folder_or_a_missing_folder_is_refused() {
    let inbox = inbox(Limits::default());
    inbox.expect(A, "a.bin", 1).unwrap();
    fs::create_dir(inbox.incoming(A)).unwrap();
    assert_eq!(inbox.adopt(A, b"x"), Err(FailureReason::Storage));
    assert_eq!(inbox.entries(), Vec::<String>::new());

    inbox.expect(A, "a.bin", 1).unwrap();
    fs::remove_dir(inbox.folder(A)).unwrap();
    assert_eq!(inbox.adopt(A, b"x"), Err(FailureReason::Storage));
    assert_eq!(inbox.reserved(), 0);
}

#[cfg(unix)]
#[test]
fn links_and_special_files_are_refused_without_touching_their_targets() {
    use std::os::unix::fs::symlink;
    let inbox = inbox(Limits::default());
    let body = b"secret";
    let outside = inbox.temp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let target = outside.join("incoming");
    fs::write(&target, body).unwrap();

    type Make = fn(&Path, &Path);
    let cases: [Make; 3] = [
        |target, at| symlink(target, at).unwrap(),
        |target, at| fs::hard_link(target, at).unwrap(),
        |_, at| {
            use std::os::unix::ffi::OsStrExt;
            let path = std::ffi::CString::new(at.as_os_str().as_bytes()).unwrap();
            // SAFETY: NUL で終わるパス。
            assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        },
    ];
    for make in cases {
        inbox.expect(A, "a.bin", body.len()).unwrap();
        make(&target, &inbox.incoming(A));
        assert_eq!(inbox.adopt(A, body), Err(FailureReason::Storage));
        assert_eq!(inbox.entries(), Vec::<String>::new());
    }

    // 受け口そのものが link に差し替えられた。
    inbox.expect(A, "a.bin", body.len()).unwrap();
    fs::remove_dir(inbox.folder(A)).unwrap();
    symlink(&outside, inbox.folder(A)).unwrap();
    assert_eq!(inbox.adopt(A, body), Err(FailureReason::Storage));
    assert_eq!(inbox.entries(), Vec::<String>::new());
    assert_eq!(fs::read(&target).unwrap(), body);
}

/// 照合の後に、元の書き手が持っていた handle から書いても、出した中身は変わらない。
#[cfg(unix)]
#[test]
fn a_handle_kept_by_the_writer_cannot_change_the_published_file() {
    let inbox = inbox(Limits::default());
    inbox.place(A, b"good");
    let mut kept = OpenOptions::new()
        .write(true)
        .open(inbox.incoming(A))
        .unwrap();
    let path = inbox.adopt(A, b"good").unwrap();
    kept.write_all(b"evil").unwrap();
    kept.sync_all().unwrap();
    assert_eq!(fs::read(path).unwrap(), b"good");
}

/// Windows では、書き手が開いている間は受け取らない。
#[cfg(windows)]
#[test]
fn a_file_still_open_for_writing_is_refused() {
    let inbox = inbox(Limits::default());
    inbox.place(A, b"good");
    let kept = OpenOptions::new()
        .write(true)
        .open(inbox.incoming(A))
        .unwrap();
    assert_eq!(inbox.adopt(A, b"good"), Err(FailureReason::Busy));
    drop(kept);
}

#[test]
fn an_id_is_expected_once() {
    let inbox = inbox(Limits::default());
    inbox.expect(A, "a.bin", 1).unwrap();
    assert_eq!(inbox.expect(A, "a.bin", 1), Err(FailureReason::Exists));
    // 同じ id の分割送信は、受け口を壊さない。
    let put = PutRequest {
        id: A.into(),
        name: "a.bin".into(),
        size: 1,
        sha256: sha(b"x"),
        offset: 0,
        data: "eA==".into(),
        last: true,
    };
    assert_eq!(
        inbox.store.put(&put, &Arc::default()).map_err(|e| e.reason),
        Err(FailureReason::Exists)
    );
    assert!(inbox.folder(A).is_dir());

    fs::write(inbox.incoming(A), "x").unwrap();
    inbox.adopt(A, b"x").unwrap();
    assert_eq!(inbox.expect(A, "a.bin", 1), Err(FailureReason::Exists));
    assert_eq!(inbox.adopt(A, b"x"), Err(FailureReason::Exists));

    // 予約の無い受け口 (前の起動の残り) があっても、作り直さない。
    fs::create_dir(inbox.folder(B)).unwrap();
    assert_eq!(inbox.expect(B, "a.bin", 1), Err(FailureReason::Exists));
}

#[test]
fn bad_requests_create_nothing() {
    let inbox = inbox(Limits {
        max_file: 10,
        ..Limits::default()
    });
    assert_eq!(
        inbox.expect("../x", "a.bin", 1),
        Err(FailureReason::InvalidRequest)
    );
    assert_eq!(
        inbox.expect(A, "a/b", 1),
        Err(FailureReason::InvalidRequest)
    );
    assert_eq!(inbox.expect(A, "a.bin", 11), Err(FailureReason::TooLarge));
    let cancelled = Arc::new(AtomicBool::new(true));
    let request = ExpectRequest {
        id: A.into(),
        name: "a.bin".into(),
        size: 1,
    };
    assert!(inbox.store.expect_file(&request, &cancelled).is_err());
    assert_eq!((inbox.entries().len(), inbox.reserved()), (0, 0));
}

#[test]
fn expected_files_count_towards_the_same_limits_as_chunks() {
    let count = inbox(Limits::default());
    count.expect(A, "a.bin", 1).unwrap();
    let piece = PutRequest {
        id: B.into(),
        name: "a.bin".into(),
        size: 2,
        sha256: sha(b"xx"),
        offset: 0,
        data: "eA==".into(),
        last: false,
    };
    count.store.put(&piece, &Arc::default()).unwrap();
    assert_eq!(count.expect(C, "a.bin", 1), Err(FailureReason::Busy));
    count.store.remove(A).unwrap();
    count.expect(C, "a.bin", 1).unwrap();

    let size = inbox(Limits {
        max_total: 10,
        ..Limits::default()
    });
    size.expect(A, "a.bin", 6).unwrap();
    assert_eq!(size.expect(B, "a.bin", 5), Err(FailureReason::Quota));
    // 受け口の中のファイルは、予約と二重に数えない。
    fs::write(size.incoming(A), [0; 6]).unwrap();
    size.expect(B, "a.bin", 4).unwrap();
    // 出した後は、置かれた大きさで数える。
    size.store.remove(B).unwrap();
    size.adopt(A, &[0; 6]).unwrap();
    assert_eq!(size.expect(B, "a.bin", 5), Err(FailureReason::Quota));
    size.expect(B, "a.bin", 4).unwrap();
}

#[test]
fn cancel_remove_and_disconnect() {
    let inbox = inbox(Limits::default());
    inbox.place(A, b"data");
    // 接続が切れても、受け口は残る。
    inbox.store.close_session();
    assert_eq!(inbox.reserved(), 1);

    let cancelled = Arc::new(AtomicBool::new(true));
    assert_eq!(
        inbox.adopt_with(&request(A, b"data"), &cancelled),
        Err(FailureReason::Unavailable)
    );
    assert_eq!((inbox.entries().len(), inbox.reserved()), (0, 0));

    inbox.place(A, b"data");
    inbox.store.remove(A).unwrap();
    assert_eq!((inbox.entries().len(), inbox.reserved()), (0, 0));
    assert_eq!(inbox.adopt(A, b"data"), Err(FailureReason::Storage));
    inbox.store.remove(A).unwrap();

    // 予約の無い受け口も消せる。
    fs::create_dir(inbox.folder(B)).unwrap();
    fs::write(inbox.incoming(B), "x").unwrap();
    inbox.store.remove(B).unwrap();
    assert_eq!(inbox.entries(), Vec::<String>::new());
}

/// 書き写しの最中の `file_remove` は、止めて、終わるのを待ってから消す。
#[test]
fn removing_waits_for_a_copy_in_progress_and_stops_it() {
    let inbox = inbox(Limits::default());
    inbox.place(A, b"data");
    let token = Arc::new(AtomicBool::new(false));
    let working = {
        let mut state = inbox.store.lock();
        let expected = state.expects.get_mut(A).unwrap();
        expected.adopting = true;
        expected.token = token.clone();
        expected.working.clone()
    };
    let copying = working.lock().unwrap();
    // 複写中は、もう 1 つの adopt を受けない。
    assert_eq!(inbox.adopt(A, b"data"), Err(FailureReason::Busy));
    let store = inbox.store.clone();
    let removing = std::thread::spawn(move || store.remove(A).map_err(|e| e.reason));
    std::thread::sleep(Duration::from_millis(200));
    assert!(token.load(Ordering::SeqCst));
    assert!(!removing.is_finished());
    assert!(inbox.incoming(A).exists());
    drop(copying);
    removing.join().unwrap().unwrap();
    assert_eq!((inbox.entries().len(), inbox.reserved()), (0, 0));
}

#[test]
fn an_unused_folder_expires_but_not_while_it_is_being_written() {
    let inbox = inbox(Limits {
        expect_idle: Duration::from_secs(600),
        ..Limits::default()
    });
    let now = SystemTime::now();
    let minutes = |m: u64| now + Duration::from_secs(m * 60);
    let reap = |at| {
        let _disk = inbox.store.lock_disk();
        inbox.store.reap_expects(&inbox.root, at);
    };
    inbox.expect(A, "a.bin", 100).unwrap();
    inbox.expect(B, "a.bin", 100).unwrap();
    reap(minutes(9));
    assert_eq!(inbox.reserved(), 2);
    // A は書き続けられ、B はそのまま。
    fs::write(inbox.incoming(A), "1").unwrap();
    reap(minutes(11));
    assert_eq!(inbox.entries(), [format!("{A}.expect")]);
    fs::write(inbox.incoming(A), "12").unwrap();
    reap(minutes(30));
    assert_eq!(inbox.reserved(), 1);
    reap(minutes(39));
    assert_eq!(inbox.reserved(), 1);
    reap(minutes(41));
    assert_eq!((inbox.entries().len(), inbox.reserved()), (0, 0));
    // 期限で返した枠は、次に使える。
    inbox.expect(C, "a.bin", 1).unwrap();
}

#[test]
fn the_sweep_removes_folders_left_by_an_earlier_run() {
    let inbox = inbox(Limits::default());
    inbox.expect(B, "a.bin", 1).unwrap();
    // 前の起動の残りは、予約が無い。
    fs::create_dir(inbox.folder(A)).unwrap();
    fs::write(inbox.incoming(A), "x").unwrap();
    assert!(inbox.store.sweep(SystemTime::now()), "still waiting");
    assert!(inbox.folder(A).exists());
    assert_eq!(inbox.adopt(A, b"x"), Err(FailureReason::Storage));
    assert!(
        !inbox
            .store
            .sweep(SystemTime::now() + Duration::from_secs(700))
    );
    assert_eq!((inbox.entries().len(), inbox.reserved()), (0, 0));
}

/// C-1: ページを読み込み直すと Host は気づかないので、使われない受け口は 2 分で返す。
#[test]
fn an_unused_folder_gives_its_place_back_after_two_minutes() {
    let inbox = inbox(Limits::default());
    let now = SystemTime::now();
    inbox.expect(A, "a.bin", 1).unwrap();
    for (after, left) in [(110, 1), (125, 0)] {
        let _disk = inbox.store.lock_disk();
        inbox
            .store
            .reap_expects(&inbox.root, now + Duration::from_secs(after));
        assert_eq!(inbox.reserved(), left, "{after}");
    }
}

/// C-2: 公開の前に `.part` が別のファイルに差し替わっていたら、出さない (大きさは同じ)。
#[test]
fn a_part_swapped_for_another_file_is_not_published() {
    let inbox = inbox(Limits::default());
    let root = inbox.store.root(true).unwrap().unwrap();
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    hash.update(b"good");
    let mut transfer = Transfer {
        part: new_part(&root, A).unwrap(),
        name: "a.bin".into(),
        sha256: sha(b"good"),
        size: 4,
        received: 4,
        hash,
    };
    transfer.part.file.write_all(b"good").unwrap();
    fs::rename(&transfer.part.path, root.join("moved-away")).unwrap();
    fs::write(&transfer.part.path, b"evil").unwrap();
    assert!(inbox.store.complete(A, transfer, &Arc::default()).is_err());
    assert!(!root.join(A).exists());
}

/// C-3: `file_expect` の途中に来た `file_remove` は、後から入る予約も返す。
#[test]
fn removing_while_a_folder_is_being_made_leaves_no_reservation() {
    let inbox = inbox(Limits::default());
    inbox.expect(B, "a.bin", 1).unwrap();
    // `file_expect` が `disk` を持っていて、まだ予約を入れていない。
    let disk = inbox.store.lock_disk();
    let store = inbox.store.clone();
    let removing = std::thread::spawn(move || store.remove(A).map_err(|e| e.reason));
    std::thread::sleep(Duration::from_millis(200));
    fs::create_dir(inbox.folder(A)).unwrap();
    let mut expected = inbox.store.lock().expects.remove(B).unwrap();
    expected.size = 1;
    inbox.store.lock().expects.insert(A.into(), expected);
    drop(disk);
    removing.join().unwrap().unwrap();
    assert_eq!(inbox.reserved(), 0);
    assert!(!inbox.folder(A).exists());
}

/// C-4: `.part` を作るのは `disk` を持つ間だけ (掃除や `file_remove` と入れ違わない)。
#[test]
fn the_copy_creates_its_part_only_while_holding_the_disk() {
    let inbox = inbox(Limits::default());
    inbox.place(A, b"data");
    let disk = inbox.store.lock_disk();
    let store = inbox.store.clone();
    let adopting = std::thread::spawn(move || {
        store
            .adopt_file(&request(A, b"data"), &Arc::default())
            .map_err(|e| e.reason)
    });
    std::thread::sleep(Duration::from_millis(200));
    let early = inbox.root.join(format!("{A}.part")).exists();
    drop(disk);
    adopting.join().unwrap().unwrap();
    assert!(!early);
}
