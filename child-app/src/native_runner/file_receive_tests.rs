use super::*;
use crate::{frame::Operation, outbox::Outbox};
use serde_json::json;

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

/// `whole` の `offset` から `len` バイトを運ぶ chunk。
fn piece(id: &str, name: &str, whole: &[u8], offset: usize, len: usize) -> PutRequest {
    PutRequest {
        id: id.into(),
        name: name.into(),
        size: whole.len() as u64,
        sha256: sha(whole),
        offset: offset as u64,
        data: STANDARD.encode(&whole[offset..offset + len]),
        last: offset + len == whole.len(),
    }
}

fn put(store: &FileStore, request: &PutRequest) -> Result<PutResult, FailureReason> {
    store
        .put(request, &Arc::default())
        .map_err(|error| error.reason)
}

/// 1 回で全部送る。
fn send(store: &FileStore, id: &str, name: &str, whole: &[u8]) -> Result<PutResult, FailureReason> {
    put(store, &piece(id, name, whole, 0, whole.len()))
}

struct Inbox {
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

/// 目印を除く、置き場の直下の名前。
fn entries(root: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(root)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().into_string().unwrap())
                .filter(|name| name != MARKER)
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn part_of(id: &str) -> String {
    format!("{id}{PART_SUFFIX}")
}

/// ファイルの更新時刻を `time` にする (unix は読み取り専用でもできる)。
fn age(path: &Path, time: SystemTime) {
    let mut options = File::options();
    #[cfg(unix)]
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.access_mode(0x0100);
    }
    options.open(path).unwrap().set_modified(time).unwrap();
}

/// 掃除から見て、15 日後。
fn later() -> SystemTime {
    SystemTime::now() + Duration::from_secs(15 * 86_400)
}

#[test]
fn pieces_are_appended_in_order_and_published_under_a_new_folder() {
    let inbox = inbox(Limits::default());
    let whole = b"0123456789";
    let first = put(&inbox.store, &piece(A, "素材 1.zip", whole, 0, 4)).unwrap();
    assert_eq!((first.received, first.path), (4, None));
    assert_eq!(entries(&inbox.root), [part_of(A)]);
    put(&inbox.store, &piece(A, "素材 1.zip", whole, 4, 4)).unwrap();
    let last = put(&inbox.store, &piece(A, "素材 1.zip", whole, 8, 2)).unwrap();
    let path = PathBuf::from(last.path.unwrap());
    assert_eq!(path, inbox.root.join(A).join("素材 1.zip"));
    assert_eq!(fs::read(&path).unwrap(), whole);
    assert_eq!(entries(&inbox.root), [A]);
    assert!(inbox.root.join(MARKER).is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&inbox.root), 0o700);
        assert_eq!(mode(&inbox.root.join(A)), 0o500);
        assert_eq!(mode(&path), 0o400);
    }
    // 空のファイルも受け取れる。
    let empty = send(&inbox.store, B, "empty", b"").unwrap();
    assert_eq!(fs::read(empty.path.unwrap()).unwrap(), b"");
}

#[test]
fn a_finished_file_is_never_overwritten() {
    let inbox = inbox(Limits::default());
    send(&inbox.store, A, "a.txt", b"first").unwrap();
    assert_eq!(
        send(&inbox.store, A, "a.txt", b"second").unwrap_err(),
        FailureReason::Exists
    );
    assert_eq!(
        send(&inbox.store, A, "b.txt", b"second").unwrap_err(),
        FailureReason::Exists
    );
    assert_eq!(
        fs::read(inbox.root.join(A).join("a.txt")).unwrap(),
        b"first"
    );
    assert_eq!(entries(&inbox.root), [A]);
}

#[test]
fn a_wrong_offset_fails_and_the_next_send_starts_from_the_beginning() {
    let inbox = inbox(Limits::default());
    let whole = b"0123456789";
    // 受け取っていない転送の続きは受けない。
    assert_eq!(
        put(&inbox.store, &piece(A, "a", whole, 4, 4)).unwrap_err(),
        FailureReason::OffsetMismatch
    );
    for offset in [2, 6] {
        put(&inbox.store, &piece(A, "a", whole, 0, 4)).unwrap();
        assert_eq!(
            put(&inbox.store, &piece(A, "a", whole, offset, 2)).unwrap_err(),
            FailureReason::OffsetMismatch
        );
        assert_eq!(entries(&inbox.root), [] as [&str; 0], "{offset}");
        // 失敗の後は、続きから送れない。
        assert_eq!(
            put(&inbox.store, &piece(A, "a", whole, 4, 6)).unwrap_err(),
            FailureReason::OffsetMismatch
        );
    }
    // 同じ id を最初から送り直すと、前の分は捨てる。
    put(&inbox.store, &piece(A, "a", whole, 0, 4)).unwrap();
    put(&inbox.store, &piece(A, "a", whole, 0, 6)).unwrap();
    let done = put(&inbox.store, &piece(A, "a", whole, 6, 4)).unwrap();
    assert_eq!(fs::read(done.path.unwrap()).unwrap(), whole);
}

#[test]
fn pieces_that_disagree_or_do_not_add_up_end_the_transfer() {
    let inbox = inbox(Limits::default());
    let whole = b"0123456789";
    type Case = (&'static str, fn(&mut PutRequest), FailureReason);
    let cases: [Case; 8] = [
        (
            "name",
            |r| r.name = "b".into(),
            FailureReason::InvalidRequest,
        ),
        ("size", |r| r.size += 1, FailureReason::InvalidRequest),
        (
            "sha256",
            |r| r.sha256 = "0".repeat(64),
            FailureReason::InvalidRequest,
        ),
        ("early last", |r| r.last = true, FailureReason::SizeMismatch),
        (
            "too long",
            |r| r.data = STANDARD.encode([0; 9]),
            FailureReason::SizeMismatch,
        ),
        (
            "empty",
            |r| r.data = String::new(),
            FailureReason::InvalidRequest,
        ),
        (
            "base64",
            |r| r.data = "!!".into(),
            FailureReason::InvalidRequest,
        ),
        (
            "huge",
            |r| r.data = "A".repeat(2 * wire::CHUNK_BYTES),
            FailureReason::InvalidRequest,
        ),
    ];
    for (case, change, reason) in cases {
        put(&inbox.store, &piece(A, "a", whole, 0, 4)).unwrap();
        let mut next = piece(A, "a", whole, 4, 4);
        change(&mut next);
        assert_eq!(put(&inbox.store, &next).unwrap_err(), reason, "{case}");
        assert_eq!(entries(&inbox.root), [] as [&str; 0], "{case}");
    }
    // ちょうど終わる chunk は `last` でなければならない。
    let mut whole_at_once = piece(A, "a", whole, 0, 10);
    whole_at_once.last = false;
    assert_eq!(
        put(&inbox.store, &whole_at_once).unwrap_err(),
        FailureReason::SizeMismatch
    );
}

#[test]
fn contents_that_do_not_match_the_digest_leave_nothing() {
    let inbox = inbox(Limits::default());
    let mut request = piece(A, "a", b"0123456789", 0, 10);
    request.sha256 = sha(b"something else");
    assert_eq!(
        put(&inbox.store, &request).unwrap_err(),
        FailureReason::Sha256Mismatch
    );
    assert_eq!(entries(&inbox.root), [] as [&str; 0]);
    for bad in ["", "ABCD", &"g".repeat(64), &sha(b"a").to_uppercase()] {
        let mut request = piece(A, "a", b"a", 0, 1);
        request.sha256 = bad.to_owned();
        assert_eq!(
            put(&inbox.store, &request).unwrap_err(),
            FailureReason::InvalidRequest,
            "{bad}"
        );
    }
}

#[test]
fn ids_and_names_that_could_leave_the_folder_or_break_windows_are_refused() {
    let inbox = inbox(Limits::default());
    for id in [
        "",
        "..",
        "../escape",
        "11111111-1111-4111-8111-11111111111",
        "11111111-1111-4111-8111-1111111111111",
        "11111111111141118111111111111111",
        "AAAAAAAA-1111-4111-8111-111111111111",
        "11111111-1111-4111-8111-1111111111/.",
        "11111111-1111-4111-8111-11111111111/",
    ] {
        assert_eq!(
            send(&inbox.store, id, "a", b"x").unwrap_err(),
            FailureReason::InvalidRequest,
            "{id}"
        );
        assert_eq!(
            inbox.store.remove(id).unwrap_err().reason,
            FailureReason::InvalidRequest,
            "{id}"
        );
    }
    for name in [
        "",
        ".",
        "..",
        "../a",
        "a/b",
        "a\\b",
        "C:a",
        "a.txt:stream",
        "a.",
        "a ",
        "CON",
        "nul.txt",
        "com1.zip",
        ".env",
        "CLAUDE.md",
        "a\u{0}b",
        "a\nb",
        "a<b",
        "a|b",
        "a*b",
        "a?b",
        &"a".repeat(101),
        &"あ".repeat(90),
    ] {
        assert_eq!(
            send(&inbox.store, A, name, b"x").unwrap_err(),
            FailureReason::InvalidRequest,
            "{name:?}"
        );
    }
    assert!(!inbox.temp.path().join("escape").exists());
    // 断った要求では、置き場も作らない。
    assert!(!inbox.root.exists());
}

#[test]
fn the_size_total_and_concurrency_limits_hold() {
    let inbox = inbox(Limits {
        max_file: 10,
        max_total: 16,
        max_transfers: 2,
        ..Limits::default()
    });
    assert_eq!(
        send(&inbox.store, A, "a", &[0; 11]).unwrap_err(),
        FailureReason::TooLarge
    );
    // 受け取り中のものは、申告の大きさで数える。
    let ten = [1; 10];
    put(&inbox.store, &piece(A, "a", &ten, 0, 1)).unwrap();
    assert_eq!(
        send(&inbox.store, B, "b", &[0; 7]).unwrap_err(),
        FailureReason::Quota
    );
    put(&inbox.store, &piece(B, "b", &[0; 6], 0, 1)).unwrap();
    assert_eq!(
        send(&inbox.store, C, "c", b"").unwrap_err(),
        FailureReason::Busy
    );
    // 終わると枠は空き、受け取り終えたものは合計に残る。
    put(&inbox.store, &piece(A, "a", &ten, 1, 9)).unwrap();
    send(&inbox.store, C, "c", b"").unwrap();
    inbox.store.remove(B).unwrap();
    assert_eq!(
        send(&inbox.store, B, "b", &[0; 7]).unwrap_err(),
        FailureReason::Quota
    );
    send(&inbox.store, B, "b", &[0; 6]).unwrap();
}

#[test]
fn a_transfer_the_host_abandoned_does_not_hold_a_slot_forever() {
    let inbox = inbox(Limits {
        max_transfers: 1,
        idle: Duration::ZERO,
        ..Limits::default()
    });
    put(&inbox.store, &piece(A, "a", b"0123", 0, 1)).unwrap();
    put(&inbox.store, &piece(B, "b", b"0123", 0, 1)).unwrap();
    assert_eq!(entries(&inbox.root), [part_of(B)]);
}

#[test]
fn cancel_disconnect_and_remove_delete_what_was_received() {
    let inbox = inbox(Limits::default());
    let whole = b"0123456789";
    let start = |id| put(&inbox.store, &piece(id, "a", whole, 0, 4)).unwrap();
    let nothing: [&str; 0] = [];

    // 取り消しの印が立った chunk は、何も書かない。
    let cancelled = Arc::new(AtomicBool::new(true));
    assert!(
        inbox
            .store
            .put(&piece(A, "a", whole, 0, 4), &cancelled)
            .is_err()
    );
    assert_eq!(entries(&inbox.root), nothing);
    start(A);
    assert!(
        inbox
            .store
            .put(&piece(A, "a", whole, 4, 6), &cancelled)
            .is_err()
    );
    let part = inbox.root.join(part_of(A));
    assert_eq!(fs::metadata(&part).unwrap().len(), 4);
    // 取り消しそのものは、受け取りを消す。
    inbox.store.abort(A);
    assert_eq!(entries(&inbox.root), nothing);

    start(A);
    start(B);
    inbox.store.close_session();
    assert_eq!(entries(&inbox.root), nothing);

    start(A);
    send(&inbox.store, B, "b", b"done").unwrap();
    inbox.store.remove(A).unwrap();
    inbox.store.remove(B).unwrap();
    inbox.store.remove(C).unwrap();
    assert_eq!(entries(&inbox.root), nothing);
    assert_eq!(
        put(&inbox.store, &piece(A, "a", whole, 4, 6)).unwrap_err(),
        FailureReason::OffsetMismatch
    );
}

/// chunk を書いている間 (枠に `transfer` が無い間) の取り消しと `file_remove`。
#[test]
fn a_chunk_being_written_is_dropped_when_it_ends_if_cancelled_or_removed() {
    let inbox = inbox(Limits::default());
    let whole = b"0123456789";
    for how in ["abort", "close", "remove"] {
        let cancelled = Arc::default();
        let request = piece(A, "a", whole, 0, 4);
        let transfer = inbox.store.begin(&request, &cancelled).unwrap();
        assert_eq!(
            put(&inbox.store, &request).unwrap_err(),
            FailureReason::Busy,
            "{how}"
        );
        match how {
            "abort" => inbox.store.abort(A),
            "close" => inbox.store.close_session(),
            _ => inbox.store.remove(A).unwrap(),
        }
        assert!(inbox.store.keep(A, transfer, &cancelled).is_err(), "{how}");
        assert_eq!(entries(&inbox.root), [] as [&str; 0], "{how}");
    }
    // 最後の chunk も、取り消されていたら名前を付けない。
    let cancelled = Arc::default();
    let request = piece(A, "a", whole, 0, 10);
    let mut transfer = inbox.store.begin(&request, &cancelled).unwrap();
    transfer.part.file.write_all(whole).unwrap();
    transfer.hash.update(whole);
    inbox.store.remove(A).unwrap();
    assert!(inbox.store.complete(A, transfer, &cancelled).is_err());
    assert_eq!(entries(&inbox.root), [] as [&str; 0]);
}

#[test]
fn files_expire_after_fourteen_days_without_use() {
    let inbox = inbox(Limits::default());
    send(&inbox.store, A, "a", b"old").unwrap();
    inbox.store.sweep(SystemTime::now());
    inbox
        .store
        .sweep(SystemTime::now() + Duration::from_secs(13 * 86_400));
    assert_eq!(entries(&inbox.root), [A]);
    inbox.store.sweep(later());
    assert_eq!(entries(&inbox.root), [] as [&str; 0]);
}

/// 読み取り専用にされたファイルも、`file_remove` と掃除で消せる。
#[test]
fn read_only_files_are_deleted() {
    let inbox = inbox(Limits::default());
    for (id, swept) in [(A, false), (B, true)] {
        send(&inbox.store, id, "a", b"x").unwrap();
        let file = inbox.root.join(id).join("a");
        let mut permissions = fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&file, permissions).unwrap();
        if swept {
            inbox.store.sweep(later());
        } else {
            inbox.store.remove(id).unwrap();
        }
        assert_eq!(entries(&inbox.root), [] as [&str; 0]);
    }
}

#[test]
fn a_lease_keeps_a_file_and_counts_the_retention_again() {
    let inbox = inbox(Limits::default());
    send(&inbox.store, A, "a", b"used").unwrap();
    let old = SystemTime::now() - Duration::from_secs(20 * 86_400);
    let file = inbox.root.join(A).join("a");
    age(&file, old);
    let first = inbox.store.lease(A).unwrap();
    let second = inbox.store.lease(A).unwrap();
    assert_eq!(first.dir(), inbox.root.join(A));
    assert!(fs::metadata(&file).unwrap().modified().unwrap() > old);
    inbox.store.sweep(later());
    assert_eq!(
        inbox.store.remove(A).unwrap_err().reason,
        FailureReason::InUse
    );
    drop(first);
    inbox.store.sweep(later());
    assert_eq!(entries(&inbox.root), [A]);
    drop(second);
    inbox.store.sweep(later());
    assert_eq!(entries(&inbox.root), [] as [&str; 0]);
    assert!(inbox.store.lease(A).is_err());
    put(&inbox.store, &piece(B, "b", b"0123", 0, 1)).unwrap();
    assert!(inbox.store.lease(B).is_err(), "still being received");
}

#[test]
fn the_sweep_removes_only_unowned_parts_and_entries_named_like_file_ids() {
    let inbox = inbox(Limits::default());
    put(&inbox.store, &piece(A, "a", b"0123", 0, 1)).unwrap();
    // 前の起動が残した .part と、消し残し。
    fs::write(inbox.root.join(part_of(B)), b"left").unwrap();
    fs::create_dir(inbox.root.join(format!("{C}{TRASH_SUFFIX}"))).unwrap();
    // 名前が file-id でないものと、file-id の名前のただのファイルは、古くても残す。
    fs::write(inbox.root.join("notes.txt"), b"mine").unwrap();
    fs::create_dir(inbox.root.join("folder")).unwrap();
    fs::write(inbox.root.join(C), b"mine").unwrap();
    inbox.store.sweep(later());
    assert_eq!(
        entries(&inbox.root),
        [part_of(A), C.into(), "folder".into(), "notes.txt".into()]
    );
}

#[test]
fn a_part_another_process_is_receiving_is_left_alone() {
    let inbox = inbox(Limits::default());
    send(&inbox.store, B, "b", b"x").unwrap();
    let path = inbox.root.join(part_of(A));
    let other = File::create(&path).unwrap();
    other.try_lock().unwrap();
    inbox.store.sweep(later());
    assert!(path.exists());
    assert_eq!(
        send(&inbox.store, A, "a", b"x").unwrap_err(),
        FailureReason::Busy
    );
    assert!(path.exists());
    drop(other);
    send(&inbox.store, A, "a", b"x").unwrap();
}

#[test]
fn a_folder_the_child_did_not_make_is_neither_used_nor_cleaned() {
    let inbox = inbox(Limits::default());
    private_dir().create(&inbox.root).unwrap();
    // 利用者のファイル。file-id の形の名前でも、目印が無ければ触れない。
    fs::create_dir(inbox.root.join(A)).unwrap();
    fs::write(inbox.root.join(A).join("keep"), b"mine").unwrap();
    fs::write(inbox.root.join(part_of(B)), b"mine").unwrap();
    assert_eq!(
        send(&inbox.store, C, "c", b"x").unwrap_err(),
        FailureReason::Storage
    );
    inbox.store.sweep(later());
    assert!(inbox.store.lease(A).is_err());
    inbox.store.remove(A).unwrap();
    inbox.store.remove(B).unwrap();
    assert_eq!(entries(&inbox.root), [A.into(), part_of(B)]);
    assert!(inbox.root.join(A).join("keep").is_file());
    assert!(!inbox.root.join(MARKER).exists());

    // 空のフォルダは使う。掃除だけでは目印を置かない。
    fs::remove_dir_all(&inbox.root).unwrap();
    private_dir().create(&inbox.root).unwrap();
    inbox.store.sweep(later());
    assert!(!inbox.root.join(MARKER).exists());
    send(&inbox.store, C, "c", b"x").unwrap();
    assert!(inbox.root.join(MARKER).is_file());
}

#[test]
fn nothing_is_created_until_a_file_arrives() {
    let inbox = inbox(Limits::default());
    inbox.store.sweep(later());
    inbox.store.remove(A).unwrap();
    assert!(!inbox.root.exists());
    assert_eq!(
        send(&FileStore::new(None, Limits::default()), A, "a", b"x").unwrap_err(),
        FailureReason::Storage
    );
}

#[cfg(unix)]
#[test]
fn links_are_never_followed() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let outside = tempfile::tempdir().unwrap();
    let kept = outside.path().join("keep");
    fs::write(&kept, b"mine").unwrap();
    fs::set_permissions(outside.path(), fs::Permissions::from_mode(0o700)).unwrap();

    // 置き場そのものが link。Windows の junction ではこの検査だけが守りなので、理由まで確かめる。
    let linked = inbox(Limits::default());
    symlink(outside.path(), &linked.root).unwrap();
    let error = linked
        .store
        .put(&piece(A, "a", b"x", 0, 1), &Arc::default())
        .unwrap_err();
    assert_eq!(error.reason, FailureReason::Storage);
    assert!(error.message.contains("it is a link"), "{}", error.message);
    linked.store.sweep(later());
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 1);

    let inbox = inbox(Limits::default());
    send(&inbox.store, B, "b", b"x").unwrap();
    // `<id>.part` が link なら、link を消して作り直す (指す先には書かない)。
    symlink(&kept, inbox.root.join(part_of(A))).unwrap();
    put(&inbox.store, &piece(A, "a", b"0123", 0, 2)).unwrap();
    assert_eq!(fs::read(&kept).unwrap(), b"mine");
    inbox.store.remove(A).unwrap();
    // `<id>` が link なら、書かない・貸さない。消すときは link だけ。
    symlink(outside.path(), inbox.root.join(A)).unwrap();
    assert_eq!(
        send(&inbox.store, A, "a", b"x").unwrap_err(),
        FailureReason::Exists
    );
    assert!(inbox.store.lease(A).is_err());
    inbox.store.remove(A).unwrap();
    assert!(!inbox.root.join(A).exists());
    // 掃除も、フォルダの中の link の先には触れない。
    fs::set_permissions(inbox.root.join(B), fs::Permissions::from_mode(0o700)).unwrap();
    symlink(outside.path(), inbox.root.join(B).join("in")).unwrap();
    symlink(outside.path(), inbox.root.join(C)).unwrap();
    inbox.store.sweep(later());
    inbox.store.remove(C).unwrap();
    assert_eq!(entries(&inbox.root), [] as [&str; 0]);
    assert_eq!(fs::read(&kept).unwrap(), b"mine");

    // 受け取り中の `.part` を別のものに置き換えられたら、名前を付けない。
    let whole = b"0123";
    put(&inbox.store, &piece(A, "a", whole, 0, 2)).unwrap();
    fs::remove_file(inbox.root.join(part_of(A))).unwrap();
    symlink(&kept, inbox.root.join(part_of(A))).unwrap();
    assert_eq!(
        put(&inbox.store, &piece(A, "a", whole, 2, 2)).unwrap_err(),
        FailureReason::Storage
    );
    assert!(!inbox.root.join(A).exists());
}

#[cfg(unix)]
#[test]
fn a_folder_others_can_read_is_not_used() {
    use std::os::unix::fs::PermissionsExt;
    let inbox = inbox(Limits::default());
    fs::create_dir(&inbox.root).unwrap();
    fs::set_permissions(&inbox.root, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        send(&inbox.store, A, "a", b"x").unwrap_err(),
        FailureReason::Storage
    );
    assert_eq!(fs::read_dir(&inbox.root).unwrap().count(), 0);
}

#[test]
fn the_folder_is_outside_the_child_state_folder() {
    // どの OS でも絶対パスになる起点。
    let base = std::env::temp_dir();
    let at = |name: &str| base.join(name).into_os_string().into_string().unwrap();
    let (home, local, profile) = (at("home"), at("local"), at("profile"));
    let root = |windows, pairs: &[(&str, &str)]| {
        root_in(windows, |key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_owned())
        })
    };
    assert_eq!(
        root(false, &[("HOME", &home)]),
        Some(base.join("home/.local/share/kotoyose-files"))
    );
    assert_eq!(
        root(true, &[("LOCALAPPDATA", &local), ("USERPROFILE", &profile)]),
        Some(base.join("local/kotoyose-files"))
    );
    assert_eq!(
        root(true, &[("LOCALAPPDATA", " "), ("USERPROFILE", &profile)]),
        Some(base.join("profile/AppData/Local/kotoyose-files"))
    );
    assert_eq!(root(false, &[("HOME", "relative")]), None);
    assert_eq!(root(false, &[]), None);
}

#[test]
fn receiving_is_allowed_by_default_only_with_a_workspace_and_the_default_is_not_written() {
    // 保存の検査は、実在する workspace を求める。
    let home = tempfile::tempdir().unwrap();
    let parse = |value: &Value| Policy::parse(&value.to_string()).unwrap();
    let base = json!({"adapters":[],"mcp":{},"workspace_roots":[]});
    let with_root = json!({"adapters":[],"mcp":{},"workspace_roots":[home.path()]});
    assert!(!parse(&base).allows_receive_files());
    assert!(parse(&with_root).allows_receive_files());
    let mut off = with_root.clone();
    off["receive_files"] = json!(false);
    let off = parse(&off);
    assert!(!off.allows_receive_files());
    let mut on = base.clone();
    on["receive_files"] = json!(true);
    assert!(parse(&on).allows_receive_files());
    // 古い版の Child は知らない項目で起動できなくなるので、選ばれていなければ書き出さない。
    let (saved, _) = crate::policy::validate(home.path(), parse(&base), Vec::new()).unwrap();
    assert!(!String::from_utf8(saved).unwrap().contains("receive_files"));
    let (saved, _) = crate::policy::validate(home.path(), off, Vec::new()).unwrap();
    assert!(
        String::from_utf8(saved)
            .unwrap()
            .contains(r#""receive_files": false"#)
    );
}

#[tokio::test]
async fn hello_offers_receiving_only_while_the_policy_allows_it() {
    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    for (policy, offered) in [
        (json!({"workspace_roots":[]}), false),
        (json!({"workspace_roots":[workspace.path()]}), true),
        (
            json!({"workspace_roots":[workspace.path()], "receive_files":false}),
            false,
        ),
        (json!({"workspace_roots":[], "receive_files":true}), true),
    ] {
        write_policy(home.path(), policy.clone());
        let hello = crate::link::hello_frame(
            home.path(),
            crate::delegation_relay::Availability::Unavailable,
        )
        .await
        .unwrap()
        .payload()
        .unwrap();
        let features = hello["features"].as_array().unwrap();
        assert_eq!(
            features.contains(&json!(wire::FEATURE)),
            offered,
            "{policy}"
        );
        assert_eq!(
            features.contains(&json!(kotoyose_protocol::file_adopt::FEATURE)),
            offered,
            "{policy}"
        );
        // 片付けは、受け取りを切っていても応じる。
        assert!(features.contains(&json!(wire::REMOVE_FEATURE)), "{policy}");
    }
}

fn write_policy(home: &Path, mut policy: Value) {
    policy["adapters"] = json!([]);
    policy["mcp"] = json!({});
    fs::write(home.join("policy.json"), policy.to_string()).unwrap();
}

struct Runner {
    pipe: Outbox,
    events: mpsc::Receiver<Event>,
    _task: tokio::task::JoinHandle<()>,
}

async fn runner(home: &Path, store: Arc<FileStore>) -> Runner {
    let pipe = Outbox::default();
    let (sender, events) = mpsc::channel(64);
    let task = tokio::task::spawn_local(crate::native_runner::serve(
        home.to_owned(),
        pipe.clone(),
        sender,
        "ab".repeat(32),
        None,
        Arc::default(),
        store,
    ));
    let mut runner = Runner {
        pipe,
        events,
        _task: task,
    };
    assert_eq!(runner.next().await.envelope.kind, "runner_ready");
    runner.pipe.enable_data(true);
    runner
}

impl Runner {
    async fn next(&mut self) -> Frame {
        match tokio::time::timeout(Duration::from_secs(10), self.events.recv())
            .await
            .expect("frame timeout")
            .expect("runner closed")
        {
            Event::Read(Ok(Some(frame))) => frame,
            _ => panic!("unexpected runner event"),
        }
    }

    /// 要求を送り、応答の kind と payload を返す。
    async fn request(&mut self, stream: u32, kind: &str, payload: Value) -> (String, Value) {
        assert!(self.pipe.push(Frame::new(stream, kind, payload)));
        let reply = self.next().await;
        assert_eq!(reply.envelope.stream, stream);
        assert_eq!(
            Operation::start(kind).unwrap().output(&reply.envelope.kind),
            Some(true)
        );
        assert_eq!(self.next().await.envelope.kind, "runner_stream_done");
        (reply.envelope.kind.clone(), reply.payload().unwrap())
    }
}

#[tokio::test(flavor = "current_thread")]
async fn the_runner_answers_file_frames_and_keeps_transfers_across_restarts() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let home = tempfile::tempdir().unwrap();
            write_policy(home.path(), json!({"workspace_roots":[workspace.path()]}));
            let inbox = inbox(Limits::default());
            let whole = b"0123456789";
            let value = |request: PutRequest| serde_json::to_value(request).unwrap();

            let mut first = runner(home.path(), inbox.store.clone()).await;
            let (kind, reply) = first
                .request(2, wire::PUT, value(piece(A, "a", whole, 0, 4)))
                .await;
            assert_eq!(
                (kind.as_str(), reply),
                (wire::PUT_RESULT, json!({"id":A,"received":4}))
            );
            // runner は暇になると止まる。受け取りは続けられる。
            first
                .pipe
                .priority(Frame::new(0, "runner_shutdown", json!({})));
            assert_eq!(first.next().await.envelope.kind, "runner_stopped");
            let mut second = runner(home.path(), inbox.store.clone()).await;
            let (_, reply) = second
                .request(3, wire::PUT, value(piece(A, "a", whole, 4, 6)))
                .await;
            assert_eq!(reply["received"], 10);
            assert_eq!(
                reply["path"],
                json!(inbox.root.join(A).join("a").to_str().unwrap())
            );
            let (kind, reply) = second.request(4, wire::REMOVE, json!({"id":A})).await;
            assert_eq!(
                (kind.as_str(), reply),
                (wire::REMOVE_RESULT, json!({"id":A}))
            );
            assert!(!inbox.root.join(A).exists());
            let (kind, reply) = second.request(5, wire::REMOVE, json!({})).await;
            assert_eq!(kind, wire::REMOVE_ERROR);
            assert_eq!(reply["reason"], "invalid_request");

            // 受け取りを止めると、chunk は断り、受け取り中のものは消す。片付けはできる。
            second
                .request(6, wire::PUT, value(piece(B, "b", whole, 0, 4)))
                .await;
            write_policy(
                home.path(),
                json!({"workspace_roots":[workspace.path()], "receive_files":false}),
            );
            let (kind, reply) = second
                .request(7, wire::PUT, value(piece(B, "b", whole, 4, 6)))
                .await;
            assert_eq!(kind, wire::PUT_ERROR);
            assert_eq!(reply["reason"], "disabled");
            assert_eq!(entries(&inbox.root), [] as [&str; 0]);
            let (kind, _) = second.request(8, wire::REMOVE, json!({"id":B})).await;
            assert_eq!(kind, wire::REMOVE_RESULT);
        })
        .await;
}

/// 遅い disk の代わりに `disk` を持つ。channel に送ると放し、thread は true を返す。runtime が固まっても試験は
/// 固まらないように、10 秒で放して false を返す。
fn hold_disk(
    store: &Arc<FileStore>,
) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<bool>) {
    let (held, ready) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let store = store.clone();
    let holder = std::thread::spawn(move || {
        let _disk = store.lock_disk();
        held.send(()).unwrap();
        released.recv_timeout(Duration::from_secs(10)).is_ok()
    });
    ready.recv().unwrap();
    (release, holder)
}

/// 条件が成り立つまで待つ。
async fn until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect(what);
}

/// `id` の chunk を書き終えて、名前を付ける前のロックを待っているか。
fn publishing(inbox: &Inbox, id: &str, size: u64) -> bool {
    let busy = inbox
        .store
        .lock()
        .slots
        .get(id)
        .is_some_and(|slot| slot.transfer.is_none());
    busy && fs::metadata(inbox.root.join(part_of(id))).is_ok_and(|meta| meta.len() == size)
}

/// 受け取り場の処理が待たされても、runner の thread (turn の event と heartbeat も回る) は止まらない。
#[tokio::test(flavor = "current_thread")]
async fn a_slow_chunk_does_not_stop_the_async_thread() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let home = tempfile::tempdir().unwrap();
            write_policy(home.path(), json!({"workspace_roots":[workspace.path()]}));
            let inbox = inbox(Limits::default());
            let mut runner = runner(home.path(), inbox.store.clone()).await;
            let value = |request: PutRequest| serde_json::to_value(request).unwrap();
            runner
                .request(2, wire::PUT, value(piece(A, "a", b"0123", 0, 2)))
                .await;
            let (release, holder) = hold_disk(&inbox.store);
            assert!(runner.pipe.push(Frame::new(
                3,
                wire::PUT,
                value(piece(A, "a", b"0123", 2, 2))
            )));
            until("the last piece is being written", || {
                publishing(&inbox, A, 4)
            })
            .await;
            // 待たせている間も、ほかの要求に応える。
            let (kind, _) = runner.request(4, wire::PUT, json!({"id":B})).await;
            assert_eq!(kind, wire::PUT_ERROR);
            release.send(()).unwrap();
            assert!(holder.join().unwrap(), "the async thread was blocked");
            assert_eq!(runner.next().await.envelope.kind, wire::PUT_RESULT);
        })
        .await;
}

/// 取り消しで chunk の task が捨てられたら、blocking の書き込みが後から残すものも消す。
#[tokio::test(flavor = "current_thread")]
async fn a_chunk_cancelled_while_it_is_written_leaves_nothing() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let home = tempfile::tempdir().unwrap();
            write_policy(home.path(), json!({"workspace_roots":[workspace.path()]}));
            let inbox = inbox(Limits::default());
            let mut runner = runner(home.path(), inbox.store.clone()).await;
            let value = |request: PutRequest| serde_json::to_value(request).unwrap();
            runner
                .request(2, wire::PUT, value(piece(A, "a", b"0123", 0, 2)))
                .await;
            let (release, holder) = hold_disk(&inbox.store);
            assert!(runner.pipe.push(Frame::new(
                3,
                wire::PUT,
                value(piece(A, "a", b"0123", 2, 2))
            )));
            until("the last piece is being written", || {
                publishing(&inbox, A, 4)
            })
            .await;
            assert!(
                runner
                    .pipe
                    .priority(Frame::new(3, wire::PUT_CANCEL, json!({})))
            );
            until("the cancel arrives", || {
                inbox
                    .store
                    .lock()
                    .slots
                    .get(A)
                    .is_some_and(|slot| slot.cancelled.load(Ordering::SeqCst))
            })
            .await;
            release.send(()).unwrap();
            assert!(holder.join().unwrap(), "the cancel waited for the disk");
            // 結果は返さない。
            assert_eq!(runner.next().await.envelope.kind, "runner_stream_done");
            until("nothing is left", || {
                entries(&inbox.root).is_empty() && inbox.store.lock().slots.is_empty()
            })
            .await;
        })
        .await;
}

/// Host が何も言わずにやめた受け取りは、次の要求を待たずに消す。
#[tokio::test(flavor = "current_thread")]
async fn a_transfer_the_host_abandoned_is_deleted_without_another_request() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let home = tempfile::tempdir().unwrap();
            write_policy(home.path(), json!({"workspace_roots":[workspace.path()]}));
            let inbox = inbox(Limits {
                idle: Duration::from_millis(100),
                reap: Duration::from_millis(5),
                ..Limits::default()
            });
            let mut runner = runner(home.path(), inbox.store.clone()).await;
            // 2 回目は、task が止まった後にもう一度回ることを確かめる。
            for stream in [2, 3] {
                let request = serde_json::to_value(piece(A, "a", b"0123", 0, 2)).unwrap();
                let (_, reply) = runner.request(stream, wire::PUT, request).await;
                assert_eq!(reply["received"], 2);
                until("the part is deleted and the task stops", || {
                    entries(&inbox.root).is_empty() && !inbox.store.lock().watching
                })
                .await;
            }
        })
        .await;
}

/// 合計には、下の階層と消し残し (`.trash`) も入る。
#[test]
fn the_size_total_counts_every_level_and_the_trash() {
    let inbox = inbox(Limits {
        max_total: 10,
        ..Limits::default()
    });
    send(&inbox.store, A, "a", b"").unwrap();
    make_removable(&inbox.root);
    let trash = format!("{C}{TRASH_SUFFIX}");
    for place in [
        inbox.root.join(A).join("sub").join("deeper"),
        inbox.root.join(&trash).join("sub"),
        inbox.root.join("something-else"),
    ] {
        fs::create_dir_all(&place).unwrap();
        fs::write(place.join("x"), [0; 8]).unwrap();
        assert_eq!(
            send(&inbox.store, B, "b", &[0; 3]).unwrap_err(),
            FailureReason::Quota,
            "{}",
            place.display()
        );
        fs::remove_file(place.join("x")).unwrap();
    }
    // link の先は数えない。
    #[cfg(unix)]
    let outside = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        fs::write(outside.path().join("big"), [0; 100]).unwrap();
        std::os::unix::fs::symlink(outside.path(), inbox.root.join(A).join("folder")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("big"), inbox.root.join(A).join("file"))
            .unwrap();
    }
    send(&inbox.store, B, "b", &[0; 3]).unwrap();
}

#[test]
fn nothing_is_received_while_the_folder_cannot_be_measured() {
    let limits = Limits {
        max_scanned: 6,
        max_depth: 3,
        ..Limits::default()
    };
    let refused = |inbox: &Inbox| {
        let error = inbox
            .store
            .put(&piece(B, "b", b"x", 0, 1), &Arc::default())
            .unwrap_err();
        assert_eq!(error.reason, FailureReason::Storage);
        assert!(
            error.message.contains("could not be measured"),
            "{}",
            error.message
        );
    };
    // 多すぎる。
    let many = inbox(limits);
    send(&many.store, A, "a", b"").unwrap();
    for number in 0..4 {
        fs::write(many.root.join(format!("{number}")), []).unwrap();
    }
    refused(&many);
    fs::remove_file(many.root.join("0")).unwrap();
    send(&many.store, B, "b", b"x").unwrap();
    // 深すぎる。件数の上限で先に断らないようにする。
    let deep = inbox(Limits {
        max_scanned: 100,
        ..limits
    });
    send(&deep.store, A, "a", b"").unwrap();
    make_removable(&deep.root);
    fs::create_dir_all(deep.root.join("1/2/3")).unwrap();
    send(&deep.store, C, "c", b"").unwrap();
    fs::create_dir(deep.root.join("1/2/3/4")).unwrap();
    refused(&deep);
    // 読めない。root は権限を無視するので、そのときは確かめられない。
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let closed = inbox(limits);
        send(&closed.store, A, "a", b"").unwrap();
        let folder = closed.root.join("closed");
        fs::create_dir(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&folder).is_err() {
            refused(&closed);
        }
    }
}

/// 書き込めないフォルダが中にあっても消せる。権限を戻すときに、link の先は変えない。
#[cfg(unix)]
#[test]
fn folders_without_write_permission_are_deleted_and_link_targets_are_not_changed() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let set = |path: &Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    let outside = tempfile::tempdir().unwrap();
    let kept = outside.path().join("kept");
    fs::create_dir(&kept).unwrap();
    fs::write(kept.join("file"), b"mine").unwrap();
    set(&kept, 0o500);

    let inbox = inbox(Limits::default());
    // `<id>` の下に、書き込めないフォルダ・開けないフォルダ・外への link を置く。
    let lock_down = |folder: &Path| {
        set(folder, 0o700);
        for (name, permissions) in [("read-only", 0o500), ("closed", 0o000)] {
            let inner = folder.join(name);
            fs::create_dir_all(inner.join("deeper")).unwrap();
            fs::write(inner.join("deeper").join("file"), b"x").unwrap();
            set(&inner.join("deeper"), 0o500);
            set(&inner, permissions);
        }
        symlink(outside.path(), folder.join("link")).unwrap();
        set(folder, 0o500);
    };
    send(&inbox.store, A, "a", b"x").unwrap();
    lock_down(&inbox.root.join(A));
    inbox.store.remove(A).unwrap();
    assert_eq!(entries(&inbox.root), [] as [&str; 0]);
    send(&inbox.store, B, "b", b"x").unwrap();
    lock_down(&inbox.root.join(B));
    inbox.store.sweep(later());
    assert_eq!(entries(&inbox.root), [] as [&str; 0]);
    // 前の起動が消し残したもの。
    let trash = inbox.root.join(format!("{C}{TRASH_SUFFIX}"));
    fs::create_dir(&trash).unwrap();
    lock_down(&trash);
    inbox.store.sweep(SystemTime::now());
    assert_eq!(entries(&inbox.root), [] as [&str; 0]);

    assert_eq!(mode(&kept), 0o500);
    assert_eq!(fs::read(kept.join("file")).unwrap(), b"mine");
    // chmod そのものも、link は辿らない。
    let link = outside.path().join("link");
    symlink(&kept, &link).unwrap();
    assert!(chmod_no_follow(&link, 0o700).is_err());
    assert_eq!(mode(&kept), 0o500);
    set(&kept, 0o700);
}

/// 掃除と `file_remove` が同じ `.trash` を消すとき、相手が先に消した分の NotFound は失敗にしない。
#[test]
fn what_the_other_removal_deleted_first_is_not_a_failure() {
    let temp = tempfile::tempdir().unwrap();
    let trash = temp.path().join("trash");
    let not_found = || Err(io::Error::from(io::ErrorKind::NotFound));

    // 全部を相手が消した。
    fs::create_dir(&trash).unwrap();
    remove_until_gone(&trash, |path| {
        fs::remove_dir(path).unwrap();
        not_found()
    })
    .unwrap();
    remove_trash(&trash).unwrap();
    // 途中の 1 つを相手が消して、残りがある。
    fs::create_dir(&trash).unwrap();
    let mut calls = 0;
    remove_until_gone(&trash, |path| {
        calls += 1;
        if calls == 1 {
            not_found()
        } else {
            fs::remove_dir(path)
        }
    })
    .unwrap();
    assert!(!trash.exists());
    // 残っているのに消せないのは失敗。
    fs::create_dir(&trash).unwrap();
    for kind in [io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied] {
        let error = remove_until_gone(&trash, |_| Err(kind.into())).unwrap_err();
        assert_eq!(error.kind(), kind);
    }
}

#[test]
fn file_frames_are_operations_with_their_own_cancel_and_terminals() {
    for (start, operation, cancel, result, error) in [
        (
            wire::PUT,
            Operation::FilePut,
            wire::PUT_CANCEL,
            wire::PUT_RESULT,
            wire::PUT_ERROR,
        ),
        (
            wire::REMOVE,
            Operation::FileRemove,
            wire::REMOVE_CANCEL,
            wire::REMOVE_RESULT,
            wire::REMOVE_ERROR,
        ),
    ] {
        assert_eq!(Operation::start(start), Some(operation));
        assert_eq!(operation.cancel(), cancel);
        assert_eq!(operation.output(result), Some(true));
        assert_eq!(operation.output(error), Some(true));
        assert_eq!(operation.output("result"), None);
        let frame = operation.error(3, "no", "");
        assert_eq!(frame.envelope.kind, error);
        let failure: Failure = frame.payload_as().unwrap();
        assert_eq!(failure.reason, FailureReason::Unavailable);
    }
}

/// 直接渡しの frame を runner が往復し、受け取りを切ると受け付けず、取り消しは何も残さない。
#[tokio::test(flavor = "current_thread")]
async fn the_runner_answers_direct_file_frames() {
    use kotoyose_protocol::file_adopt as adopt;
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let home = tempfile::tempdir().unwrap();
            let policy = json!({"workspace_roots":[workspace.path()]});
            write_policy(home.path(), policy.clone());
            let inbox = inbox(Limits::default());
            let mut runner = runner(home.path(), inbox.store.clone()).await;
            let expect = json!({"id":A, "name":"a.bin", "size":4});
            let take = json!({"id":A, "name":"a.bin", "size":4, "sha256":sha(b"data")});
            let folder = inbox.root.join(format!("{A}{}", adopt::EXPECT_SUFFIX));

            let (kind, reply) = runner.request(2, adopt::EXPECT, expect.clone()).await;
            assert_eq!(
                (kind.as_str(), reply),
                (adopt::EXPECT_RESULT, json!({"id":A}))
            );
            fs::write(folder.join(adopt::INCOMING), "data").unwrap();
            let (kind, reply) = runner.request(3, adopt::ADOPT, take.clone()).await;
            assert_eq!(kind, adopt::ADOPT_RESULT);
            let path = inbox.root.join(A).join("a.bin");
            assert_eq!(reply, json!({"id":A, "path":path.to_str().unwrap()}));
            assert!(!folder.exists());
            runner.request(4, wire::REMOVE, json!({"id":A})).await;

            // 処理の途中で取り消すと、何も残らない。
            runner.request(5, adopt::EXPECT, expect.clone()).await;
            fs::write(folder.join(adopt::INCOMING), "data").unwrap();
            let (release, holder) = hold_disk(&inbox.store);
            assert!(runner.pipe.push(Frame::new(6, adopt::ADOPT, take.clone())));
            until("the adopt starts", || {
                let state = inbox.store.lock();
                state.expects.get(A).is_some_and(|e| e.is_adopting())
            })
            .await;
            assert!(
                runner
                    .pipe
                    .priority(Frame::new(6, adopt::ADOPT_CANCEL, json!({})))
            );
            assert_eq!(runner.next().await.envelope.kind, "runner_stream_done");
            release.send(()).unwrap();
            assert!(holder.join().unwrap(), "the cancel waited for the disk");
            until("nothing is left", || entries(&inbox.root).is_empty()).await;

            // 受け取りを切った後は断り、前に作った受け口は残さない。
            runner.request(7, adopt::EXPECT, expect.clone()).await;
            let mut off = policy.clone();
            off["receive_files"] = json!(false);
            write_policy(home.path(), off);
            fs::write(folder.join(adopt::INCOMING), "data").unwrap();
            let (kind, reply) = runner.request(8, adopt::ADOPT, take).await;
            assert_eq!(kind, adopt::ADOPT_ERROR);
            assert_eq!(reply["reason"], "disabled");
            assert_eq!(entries(&inbox.root), [] as [&str; 0]);
            let (kind, reply) = runner.request(9, adopt::EXPECT, expect).await;
            assert_eq!(kind, adopt::EXPECT_ERROR);
            assert_eq!(reply["reason"], "disabled");
            assert_eq!(entries(&inbox.root), [] as [&str; 0]);
        })
        .await;
}

/// 放っておいた受け口は、次の要求が来なくても期限で消える。
#[tokio::test(flavor = "current_thread")]
async fn an_abandoned_folder_is_deleted_without_another_request() {
    use kotoyose_protocol::file_adopt as adopt;
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let home = tempfile::tempdir().unwrap();
            write_policy(home.path(), json!({"workspace_roots":[workspace.path()]}));
            let inbox = inbox(Limits {
                expect_idle: Duration::from_millis(100),
                reap: Duration::from_millis(5),
                ..Limits::default()
            });
            let mut runner = runner(home.path(), inbox.store.clone()).await;
            let expect = json!({"id":A, "name":"a.bin", "size":4});
            let (kind, _) = runner.request(2, adopt::EXPECT, expect).await;
            assert_eq!(kind, adopt::EXPECT_RESULT);
            until("the folder is deleted and the task stops", || {
                entries(&inbox.root).is_empty() && !inbox.store.lock().watching
            })
            .await;
        })
        .await;
}

/// C-5: アプリがフォルダの中を握っていて消せなかった受け口は、握るのをやめた後すぐに消し直す。
#[cfg(windows)]
#[tokio::test(flavor = "current_thread")]
async fn a_folder_the_app_held_is_deleted_soon_after_it_lets_go() {
    use kotoyose_protocol::file_adopt as adopt;
    use std::os::windows::fs::OpenOptionsExt;
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let home = tempfile::tempdir().unwrap();
            write_policy(home.path(), json!({"workspace_roots":[workspace.path()]}));
            let inbox = inbox(Limits {
                reap: Duration::from_millis(5),
                ..Limits::default()
            });
            let mut runner = runner(home.path(), inbox.store.clone()).await;
            let expect = json!({"id":A, "name":"a.bin", "size":4});
            let (kind, _) = runner.request(2, adopt::EXPECT, expect).await;
            assert_eq!(kind, adopt::EXPECT_RESULT);
            let folder = inbox.root.join(format!("{A}{}", adopt::EXPECT_SUFFIX));
            fs::write(folder.join(adopt::INCOMING), "data").unwrap();
            // 共有に削除を含めない。
            let held = OpenOptions::new()
                .read(true)
                .share_mode(0x1 | 0x2)
                .open(folder.join(adopt::INCOMING))
                .unwrap();
            let (kind, _) = runner.request(3, wire::REMOVE, json!({"id":A})).await;
            assert_eq!(kind, wire::REMOVE_ERROR);
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(folder.exists());
            drop(held);
            until("the folder is deleted and the task stops", || {
                !folder.exists() && !inbox.store.lock().watching
            })
            .await;
        })
        .await;
}
