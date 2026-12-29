//! コマンドの出力の置き場。親 (`KOTOYOSE_COMMANDS_DIR`、既定は状態フォルダの下) を使ってよいか確かめ、この Host 専用の
//! 置き場 `host_<16 桁の hex>` を作って、ロックファイルを flock で持つ。
//!
//! ```text
//! <base>/                 0700、自分の uid、symlink でない (でなければ使わずに断る)
//!   host_<hex>/           Host (プロセス) ごと。生きている間 `.lock` を flock で持つ
//!     .lock
//!     cmd_<hex>/          コマンドごと (`OutputDir`)
//! ```
//!
//! 起動時の掃除は、ロックを取れた (= 持ち主がもういない) `host_<hex>` の中の `cmd_<hex>` だけを消す。同じ HOME で
//! 別の Host が動いていれば、その `.lock` は取れないので触らない。名前が決まった形に合い、`symlink_metadata` で
//! 本物のフォルダと分かるものだけが対象なので、`KOTOYOSE_COMMANDS_DIR` を誤ってもほかのデータは消えない。
use kotoyose_runtime::secure_files::is_link;
use std::{
    fs::File,
    path::{Path, PathBuf},
};

const LOCK_FILE: &str = ".lock";
const HOST_PREFIX: &str = "host_";
pub(super) const COMMAND_PREFIX: &str = "cmd_";

/// `<prefix><16 桁の小文字の hex>` の形か。
fn is_named(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix).is_some_and(|hex| {
        hex.len() == 16
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

/// 出力の置き場の名前 (`cmd_<16 桁の hex>`) を作る。
pub(super) fn new_command_id() -> String {
    format!(
        "{COMMAND_PREFIX}{}",
        &uuid::Uuid::new_v4().simple().to_string()[..16]
    )
}

/// この Host 専用の置き場。落ちるときに中身ごと消す (ロックは `lock` が閉じるときに外れる)。
pub(super) struct Store {
    root: PathBuf,
    base: PathBuf,
    /// 閉じるとロックが外れる。子プロセスへ渡らない (std は継承しない形で開く)。落ちるまでは必ずある。
    lock: Option<File>,
}

impl Store {
    /// 親を確かめて、この Host の置き場を作る。使えない親は、理由を添えて断る。
    pub(super) fn open(base: &Path) -> Result<Self, String> {
        check_base(base)?;
        let name = format!(
            "{HOST_PREFIX}{}",
            &uuid::Uuid::new_v4().simple().to_string()[..16]
        );
        let root = base.join(name);
        private_dir()
            .create(&root)
            .map_err(|error| format!("cannot create the output folder: {error}"))?;
        let lock = open_lock(&root.join(LOCK_FILE), true)
            .map_err(|error| format!("cannot create the lock file: {error}"))?;
        lock.try_lock()
            .map_err(|error| format!("cannot lock the output folder: {error}"))?;
        Ok(Self {
            root,
            base: base.to_owned(),
            lock: Some(lock),
        })
    }

    /// 前の実行 (すでにいない Host) が残した出力を消す。消した数を返す。
    /// 自分の置き場と、ロックを取れない (生きている Host の) 置き場には触らない。
    pub(super) fn sweep_dead_hosts(&self) -> usize {
        let Ok(entries) = std::fs::read_dir(&self.base) else {
            return 0;
        };
        let mine = self.root.file_name();
        let mut removed = 0;
        for entry in entries.flatten() {
            let name = entry.file_name();
            if Some(name.as_os_str()) == mine
                || !is_named(&name.to_string_lossy(), HOST_PREFIX)
                || !is_real_dir(&entry.path())
            {
                continue;
            }
            removed += sweep_if_dead(&entry.path());
        }
        removed
    }
}

impl Store {
    /// 表に残った行の持ち主 (`host_<hex>`) が、もういないと言い切れるか。言い切れるときだけ true を返す。
    /// - 自分の置き場、決まった名前でないもの、本物のフォルダでないもの、ロックファイルが無いもの: false (触らない)。
    /// - 置き場がない (掃除で消えた): true。
    /// - `.lock` を取れた (flock を持つ Host がいない): true。取れない (生きている Host): false。
    pub(super) fn host_is_gone(&self, name: &str) -> bool {
        if !is_named(name, HOST_PREFIX) || self.root.file_name() == Some(std::ffi::OsStr::new(name))
        {
            return false;
        }
        let root = self.base.join(name);
        match std::fs::symlink_metadata(&root) {
            Err(error) => return error.kind() == std::io::ErrorKind::NotFound,
            Ok(meta) if !meta.file_type().is_dir() || is_link(&meta) => return false,
            Ok(_) => {}
        }
        let lock_path = root.join(LOCK_FILE);
        if !std::fs::symlink_metadata(&lock_path).is_ok_and(|meta| meta.file_type().is_file()) {
            return false;
        }
        open_lock(&lock_path, false).is_ok_and(|lock| lock.try_lock().is_ok())
    }
}

/// `symlink_metadata` で、symlink ではない本物のフォルダと分かるか。
fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir() && !is_link(&meta))
}

/// 自分だけが使えるフォルダを作るための設定。Windows では、親 (`%LOCALAPPDATA%` の下) のアクセス権を引き継ぐ。
pub(super) fn private_dir() -> std::fs::DirBuilder {
    #[cfg_attr(not(unix), expect(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
}

/// 親が、置き場として使えるか。無ければ、自分だけが使える形で作る。
fn check_base(base: &Path) -> Result<(), String> {
    let meta = match std::fs::symlink_metadata(base) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            private_dir()
                .recursive(true)
                .create(base)
                .map_err(|error| format!("cannot create it: {error}"))?;
            std::fs::symlink_metadata(base).map_err(|error| error.to_string())?
        }
        Err(error) => return Err(error.to_string()),
    };
    // Windows の junction も、ここで断る。
    if is_link(&meta) {
        return Err("it is a symbolic link".into());
    }
    if !meta.file_type().is_dir() {
        return Err("it is not a folder".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: `geteuid` は引数も失敗も無い。
        if meta.uid() != unsafe { libc::geteuid() } {
            return Err("it is owned by another user".into());
        }
        if meta.mode() & 0o777 != 0o700 {
            return Err(format!(
                "its permissions are {:04o}, not 0700",
                meta.mode() & 0o777
            ));
        }
    }
    Ok(())
}

/// ロックファイルを開く (symlink は辿らない)。`create` なら無ければ作る (0600)。
fn open_lock(path: &Path, create: bool) -> std::io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(create);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(path)
}

/// 持ち主のいない `host_<hex>` なら、中の `cmd_<hex>` を消して、置き場ごとなくす。消した `cmd_<hex>` の数を返す。
fn sweep_if_dead(root: &Path) -> usize {
    let lock_path = root.join(LOCK_FILE);
    // ロックファイルが無い置き場は、作りかけかもしれないので触らない。
    if !std::fs::symlink_metadata(&lock_path).is_ok_and(|meta| meta.file_type().is_file()) {
        return 0;
    }
    let Ok(lock) = open_lock(&lock_path, false) else {
        return 0;
    };
    // 取れなければ、その Host が生きている。
    if lock.try_lock().is_err() {
        return 0;
    }
    let mut removed = 0;
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if is_named(&entry.file_name().to_string_lossy(), COMMAND_PREFIX)
                && is_real_dir(&path)
                && std::fs::remove_dir_all(&path).is_ok()
            {
                removed += 1;
            }
        }
    }
    // ロックファイルのほかに何も残らなかったときだけ、置き場ごとなくす (知らないものが入っていれば残す)。
    let only_lock = std::fs::read_dir(root).is_ok_and(|entries| {
        entries
            .flatten()
            .all(|entry| entry.file_name() == std::ffi::OsStr::new(LOCK_FILE))
    });
    if only_lock {
        // Windows では、開いたままのファイルがあるフォルダを消せない。
        #[cfg(windows)]
        drop(lock);
        let _ = std::fs::remove_file(&lock_path);
        let _ = std::fs::remove_dir(root);
    }
    removed
}

impl Store {
    pub(super) fn root(&self) -> &Path {
        &self.root
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        // Windows では、開いたままのファイルがあるフォルダを消せない。先にロックを外しても、別の Host の掃除が
        // 同じものを消すだけで、害はない。
        drop(self.lock.take());
        // この Host の置き場。コマンドの状態は Host とともに消えるので、出力も残さない。
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};

    fn private_base() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("commands");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&base)
            .unwrap();
        (temp, base)
    }

    #[test]
    fn names_must_match_the_exact_shape() {
        assert!(is_named("cmd_0123456789abcdef", COMMAND_PREFIX));
        assert!(is_named(&new_command_id(), COMMAND_PREFIX));
        for bad in [
            "cmd_",
            "cmd_0123456789abcde",
            "cmd_0123456789abcdef0",
            "cmd_0123456789ABCDEF",
            "cmd_0123456789abcdeg",
            "cmd_stale",
            "xcmd_0123456789abcdef",
            "host_0123456789abcdef",
            "",
        ] {
            assert!(!is_named(bad, COMMAND_PREFIX), "{bad}");
        }
    }

    #[test]
    fn a_missing_base_is_created_private_and_a_good_one_is_used() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("a/b/commands");
        let store = Store::open(&base).unwrap();
        assert_eq!(
            std::fs::metadata(&base).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(store.root())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        // 2 度目の起動 (別の Host) も同じ親を使える。
        let other = Store::open(&base).unwrap();
        assert_ne!(store.root(), other.root());
    }

    #[test]
    fn an_unsafe_base_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        // symlink (行き先が本物の 0700 のフォルダでも)。
        let real = temp.path().join("real");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&real)
            .unwrap();
        let link = temp.path().join("link");
        symlink(&real, &link).unwrap();
        let error = Store::open(&link).err().unwrap();
        assert!(error.contains("symbolic link"), "{error}");
        // 0700 でない。
        let open = temp.path().join("open");
        std::fs::DirBuilder::new()
            .mode(0o755)
            .create(&open)
            .unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        let error = Store::open(&open).err().unwrap();
        assert!(error.contains("0755"), "{error}");
        // フォルダでない。
        let file = temp.path().join("file");
        std::fs::write(&file, "x").unwrap();
        assert!(Store::open(&file).err().unwrap().contains("not a folder"));
        // 何も作らない・消さない。
        assert_eq!(std::fs::read_dir(&real).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(&open).unwrap().count(), 0);
    }

    /// 持ち主のいない置き場 (ロックは外れている) を、決まった名前で作る。
    fn dead_host(base: &Path, hex: &str, children: &[&str]) -> PathBuf {
        let root = base.join(format!("{HOST_PREFIX}{hex}"));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        std::fs::write(root.join(LOCK_FILE), "").unwrap();
        for child in children {
            std::fs::create_dir(root.join(child)).unwrap();
            std::fs::write(root.join(child).join("output-0.log"), "old").unwrap();
        }
        root
    }

    #[test]
    fn only_correctly_named_real_folders_of_a_dead_host_are_removed() {
        let (_temp, base) = private_base();
        let store = Store::open(&base).unwrap();
        // 別のデータ (誤った親を指した場合を想定)。
        std::fs::write(base.join("notes.txt"), "keep").unwrap();
        std::fs::create_dir(base.join("photos")).unwrap();
        std::fs::create_dir(base.join("cmd_0123456789abcdef")).unwrap();
        std::fs::create_dir(base.join("host_stale")).unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("precious"), "keep").unwrap();
        // 名前の形が合っても、symlink は消さない・辿らない。
        symlink(outside.path(), base.join("host_aaaaaaaaaaaaaaaa")).unwrap();
        // 死んだ Host の置き場: 正しい形の cmd_ だけ消え、そのほかは残る (置き場も残る)。
        let dead = dead_host(
            &base,
            "bbbbbbbbbbbbbbbb",
            &["cmd_0123456789abcdef", "other"],
        );
        symlink(outside.path(), dead.join("cmd_fedcba9876543210")).unwrap();
        std::fs::write(dead.join("cmd_1111111111111111"), "a file").unwrap();
        assert_eq!(store.sweep_dead_hosts(), 1);
        assert!(!dead.join("cmd_0123456789abcdef").exists());
        assert!(dead.join("other").is_dir());
        assert!(dead.join("cmd_fedcba9876543210").symlink_metadata().is_ok());
        assert!(dead.join("cmd_1111111111111111").is_file());
        assert!(outside.path().join("precious").is_file());
        assert!(base.join("notes.txt").is_file());
        assert!(base.join("photos").is_dir());
        assert!(base.join("cmd_0123456789abcdef").is_dir());
        assert!(base.join("host_stale").is_dir());
        assert!(
            base.join("host_aaaaaaaaaaaaaaaa")
                .symlink_metadata()
                .is_ok()
        );
        // 空になった置き場だけが丸ごと消える。
        let empty = dead_host(&base, "cccccccccccccccc", &["cmd_aaaaaaaaaaaaaaaa"]);
        assert_eq!(store.sweep_dead_hosts(), 1);
        assert!(!empty.exists());
        // 自分の置き場には触らない。
        assert!(store.root().is_dir());
    }

    #[test]
    fn a_host_that_holds_its_lock_is_never_swept() {
        let (_temp, base) = private_base();
        // 本物の 2 つの Host: 相手の出力は消さない。
        let first = Store::open(&base).unwrap();
        let second = Store::open(&base).unwrap();
        std::fs::create_dir(first.root().join("cmd_0123456789abcdef")).unwrap();
        assert_eq!(second.sweep_dead_hosts(), 0);
        assert_eq!(first.sweep_dead_hosts(), 0);
        assert!(first.root().join("cmd_0123456789abcdef").is_dir());
        // ロックを持っている間は、名前の形が合う置き場も消さない。外れたら消す。
        let live = dead_host(&base, "dddddddddddddddd", &["cmd_aaaaaaaaaaaaaaaa"]);
        let held = open_lock(&live.join(LOCK_FILE), false).unwrap();
        held.try_lock().unwrap();
        assert_eq!(first.sweep_dead_hosts(), 0);
        assert!(live.join("cmd_aaaaaaaaaaaaaaaa").is_dir());
        drop(held);
        assert_eq!(first.sweep_dead_hosts(), 1);
        assert!(!live.exists());
        // 置き場を持つ Host が落ちたら (置き場ごと消える)、相手の掃除は何もしない。
        let root = first.root().to_owned();
        drop(first);
        assert!(!root.exists());
        assert_eq!(second.sweep_dead_hosts(), 0);
    }

    #[test]
    fn a_dead_host_with_unknown_files_keeps_its_folder_and_lock() {
        let (_temp, base) = private_base();
        let store = Store::open(&base).unwrap();
        let dead = dead_host(&base, "eeeeeeeeeeeeeeee", &["cmd_aaaaaaaaaaaaaaaa"]);
        std::fs::write(dead.join("notes"), "keep").unwrap();
        assert_eq!(store.sweep_dead_hosts(), 1);
        assert!(dead.join("notes").is_file() && dead.join(LOCK_FILE).is_file());
        // 作りかけ (ロックファイルが無い) の置き場は触らない。
        let unfinished = base.join("host_ffffffffffffffff");
        std::fs::create_dir(&unfinished).unwrap();
        std::fs::create_dir(unfinished.join("cmd_aaaaaaaaaaaaaaaa")).unwrap();
        assert_eq!(store.sweep_dead_hosts(), 0);
        assert!(unfinished.join("cmd_aaaaaaaaaaaaaaaa").is_dir());
    }

    #[test]
    fn dropping_a_store_removes_its_folder() {
        let (_temp, base) = private_base();
        let store = Store::open(&base).unwrap();
        let root = store.root().to_owned();
        std::fs::create_dir(root.join("cmd_0123456789abcdef")).unwrap();
        drop(store);
        assert!(!root.exists());
        assert!(base.is_dir());
    }
}
