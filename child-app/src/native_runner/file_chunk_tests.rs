//! Child の download 用の chunk 読み取り。
use super::run;
use crate::{
    frame::{Frame, Operation},
    native_runner::protected::Protected,
    runner::Event,
    state::Policy,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use kotoyose_protocol::file_transfer::{CHUNK_BYTES, DOWNLOAD_FEATURE};
use kotoyose_runtime::folders::shown;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tokio::sync::mpsc;

struct Place {
    _dir: tempfile::TempDir,
    base: PathBuf,
    root: PathBuf,
}

/// `root` が Place、`root/state` と `root/inbox` は Child の状態と受け取り場。
fn place() -> Place {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("root");
    for folder in ["state", "inbox"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    Place {
        _dir: dir,
        base,
        root,
    }
}

async fn chunk_in(place: &Place, roots: &[&Path], path: &Path, offset: u64, len: u64) -> Frame {
    let policy = Policy {
        workspace_roots: vec![place.root.clone()],
        ..Policy::default()
    };
    let protected = Protected::new(&place.root.join("state"), Some(&place.root.join("inbox")));
    let (tx, mut rx) = mpsc::channel(4);
    let payload = json!({"path": path, "roots": roots, "offset": offset, "len": len});
    run(&tx, 7, &policy, protected, &payload).await.unwrap();
    match rx.recv().await {
        Some(Event::Read(Ok(Some(frame)))) => frame,
        _ => panic!("no frame emitted"),
    }
}

async fn chunk(place: &Place, path: &Path, offset: u64, len: u64) -> Value {
    chunk_in(place, &[&place.base], path, offset, len)
        .await
        .payload()
        .unwrap()
}

fn data(reply: &Value) -> Vec<u8> {
    STANDARD
        .decode(reply["data"].as_str().expect("data"))
        .unwrap()
}

#[test]
fn file_chunk_frames_and_feature() {
    let op = Operation::FileChunk;
    assert_eq!(Operation::start("file_chunk"), Some(op));
    assert_eq!(op.cancel(), "file_chunk_cancel");
    assert_eq!(op.output("file_chunk_result"), Some(true));
    assert_eq!(op.output("file_chunk_error"), Some(true));
    assert!(crate::native_runner::features("linux-x64", false).contains(&DOWNLOAD_FEATURE));
}

#[tokio::test]
async fn chunks_split_at_the_limit_and_join_back() {
    let place = place();
    let path = place.root.join("日本語の 名前 (1).bin");
    let body: Vec<u8> = (0..CHUNK_BYTES + 1).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, &body).unwrap();

    // 上限より大きい len は切り詰める。結果は通常レコードに収まる (`Frame::try_new` が通る)。
    let first = chunk(&place, &path, 0, u64::MAX).await;
    assert_eq!(data(&first).len(), CHUNK_BYTES);
    assert_eq!(first["size"], body.len());
    assert_eq!(first["name"], "日本語の 名前 (1).bin");
    let second = chunk(&place, &path, CHUNK_BYTES as u64, CHUNK_BYTES as u64).await;
    assert_eq!(data(&second).len(), 1);
    assert_eq!([data(&first), data(&second)].concat(), body);
    // Host は Windows の `\\?\` を外した形で送ってくる。
    let plain = chunk(&place, Path::new(&shown(&path)), 0, 4).await;
    assert_eq!(data(&plain), body[..4]);
    for key in ["size", "mtime_ns", "identity"] {
        assert_eq!(first[key], second[key], "{key}");
    }
    assert!(!first["identity"].as_str().unwrap().is_empty());

    // 終わりの位置は空、その先は「変わった」。
    let end = chunk(&place, &path, body.len() as u64, 10).await;
    assert!(data(&end).is_empty());
    let past = chunk(&place, &path, body.len() as u64 + 1, 10).await;
    assert_eq!(past["reason"], "changed");

    std::fs::write(place.root.join("empty"), "").unwrap();
    let empty = chunk(&place, &place.root.join("empty"), 0, CHUNK_BYTES as u64).await;
    assert_eq!(empty["size"], 0);
    assert!(data(&empty).is_empty());
}

#[tokio::test]
async fn a_rewrite_or_replacement_is_visible_in_the_stamp() {
    let place = place();
    let path = place.root.join("a.txt");
    std::fs::write(&path, "aaaa").unwrap();
    let past = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    let set_time = |path: &Path| {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(past)
            .unwrap();
    };
    set_time(&path);
    let first = chunk(&place, &path, 0, 2).await;

    std::fs::write(&path, "bbbb").unwrap();
    let rewritten = chunk(&place, &path, 2, 2).await;
    assert_eq!(rewritten["size"], first["size"]);
    assert_ne!(rewritten["mtime_ns"], first["mtime_ns"]);

    // 大きさと時刻を揃えた別のファイルに差し替えても、実体の識別子で分かる。
    let other = place.root.join("other");
    std::fs::write(&other, "cccc").unwrap();
    set_time(&other);
    std::fs::rename(&other, &path).unwrap();
    let replaced = chunk(&place, &path, 2, 2).await;
    assert_eq!(replaced["mtime_ns"], first["mtime_ns"]);
    assert_ne!(replaced["identity"], first["identity"]);
}

#[tokio::test]
async fn refuses_outside_protected_and_non_files() {
    let place = place();
    for path in [
        "state/key.pem",
        "inbox/received.txt",
        "a.txt",
        "narrow/b.txt",
    ] {
        let path = place.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "secret").unwrap();
    }
    std::fs::write(place.base.join("outside.txt"), "secret").unwrap();
    let root = &place.root;
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut cases = vec![
        (root.join("state/key.pem"), "protected"),
        (root.join("inbox/received.txt"), "protected"),
        (place.base.join("outside.txt"), "outside_roots"),
        (root.join("none"), "not_found"),
        (root.join("narrow"), "not_found"),
        (PathBuf::from("a.txt"), "invalid"),
        // `\\?\` 付きのパスは `join` が `..` を畳むので、Host が送る形の文字列で組み立てる。
        (
            PathBuf::from(
                [&shown(root), "narrow", "..", "a.txt"].join(std::path::MAIN_SEPARATOR_STR),
            ),
            "invalid",
        ),
    ];
    #[cfg(unix)]
    {
        // link は解決した先で判定する。
        std::os::unix::fs::symlink(place.base.join("outside.txt"), root.join("out")).unwrap();
        std::os::unix::fs::symlink(&place.base, root.join("up")).unwrap();
        std::os::unix::fs::symlink(root.join("state/key.pem"), root.join("key")).unwrap();
        cases.extend([
            (root.join("out"), "outside_roots"),
            (root.join("up/outside.txt"), "outside_roots"),
            (root.join("key"), "protected"),
        ]);
    }
    for (path, reason) in cases {
        let reply = chunk(&place, &path, 0, 100).await;
        assert_eq!(reply["reason"], reason, "{}", path.display());
        assert!(reply.get("data").is_none());
    }
    // Place の roots が狭ければ、policy の内側でも読まない。
    let reply = chunk_in(&place, &[&root.join("narrow")], &root.join("a.txt"), 0, 9).await;
    assert_eq!(reply.payload().unwrap()["reason"], "outside_roots");
}

#[tokio::test]
async fn refuses_a_file_over_the_size_limit() {
    let place = place();
    let path = place.root.join("huge");
    let limit = kotoyose_protocol::file_transfer::MAX_FILE_BYTES;
    // 中身を書かない疎なファイル。
    std::fs::File::create(&path)
        .unwrap()
        .set_len(limit + 1)
        .unwrap();
    assert_eq!(chunk(&place, &path, 0, 1).await["reason"], "too_large");
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(limit)
        .unwrap();
    assert_eq!(chunk(&place, &path, 0, 1).await["size"], limit);
}

/// C-7: UNC と device path は、開きに行く (相手の機械に接続する) 前に断る。
#[cfg(windows)]
#[tokio::test]
async fn a_remote_or_device_path_is_refused_before_it_is_touched() {
    let place = place();
    for path in [
        r"\\nowhere.invalid\share\a.txt",
        r"\\?\UNC\nowhere.invalid\share\a.txt",
        r"\\.\C:\a.txt",
    ] {
        let reply = chunk(&place, Path::new(path), 0, 1).await;
        assert_eq!(reply["reason"], "outside_roots", "{path}");
    }
}
