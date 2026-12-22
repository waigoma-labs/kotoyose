//! Child の受け取り場への書き込み。アプリが作るのは `<root>/<id>.expect/incoming` だけで、ほかは何も
//! 作らず、消すのは自分が作った `incoming` だけ。
//!
//! 受け取り場は Child が作る (目印 [`MARKER`]、空の `<id>.expect/`)。Child が確かめて `<id>/<name>` に出すので、
//! ここでは名前を扱わない。
//!
//! Windows では、root と `.expect` を link を辿らず削除を共有せずに開いたまま書く (その間は差し替えも改名も
//! できない)。空のフォルダは後から junction にできるので、`incoming` を作った後、書く前に、開いた handle の
//! 実体の場所が受け取り場の中かを確かめる。ほかの OS の実装は試験のためだけにある。

use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Instant, SystemTime},
};

use crate::place::{self, Jobs, MAX_FILE_BYTES, Outcome, Refusal, Report};

/// 受け取り場のフォルダ名 (`%LOCALAPPDATA%` の下)。Child と同じ値。
const ROOT_NAME: &str = "kotoyose-files";
/// Child が作る目印のファイル。Child と同じ値。
const MARKER: &str = ".kotoyose-child-inbox";
/// `kotoyose-protocol` の `file_adopt::EXPECT_SUFFIX` と同じ値。
const EXPECT_SUFFIX: &str = ".expect";
/// `kotoyose-protocol` の `file_adopt::INCOMING` と同じ値。
const INCOMING: &str = "incoming";

/// 受け取り場の固定の場所。環境変数が無い・相対パスなら `None`。
pub fn root(var: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    var("LOCALAPPDATA")
        .map(|value| PathBuf::from(value.trim()))
        .filter(|base| base.is_absolute())
        .map(|base| base.join(ROOT_NAME))
}

/// 枠を取って、別の thread で複写する。結果と進みは `report` に渡す (呼んだ thread から呼ぶこともある)。
/// `source` は、呼ぶ側が [`place::check_source_path`] を通したもの。
pub fn submit(
    jobs: &Jobs,
    root: Option<PathBuf>,
    id: String,
    source: Result<PathBuf, Refusal>,
    report: impl Fn(Report) + Clone + Send + 'static,
) {
    let generation = jobs.generation();
    let send = move |id: &str, outcome| {
        report(Report {
            id: id.to_owned(),
            generation,
            outcome,
        });
    };
    let (source, root) = match (source, root) {
        (Ok(source), Some(root)) => (source, root),
        (Err(refusal), _) => return send(&id, Outcome::Refused(refusal)),
        (_, None) => return send(&id, Outcome::Refused(Refusal::NotHere)),
    };
    let Some(job) = jobs.begin(&id) else {
        return send(&id, Outcome::Refused(Refusal::Busy));
    };
    let failed = send.clone();
    let spawned = std::thread::Builder::new()
        .name("place-file".into())
        .spawn(move || {
            let id = job.id().to_owned();
            let result = transfer(&root, &source, &id, job.cancelled(), |copied, size| {
                send(&id, Outcome::Progress { copied, size });
            });
            // 応答を受けたページがすぐ次を頼めるように、先に枠を空ける。
            drop(job);
            send(
                &id,
                match result {
                    Ok((size, sha256)) => Outcome::Done { size, sha256 },
                    Err(refusal) => Outcome::Refused(refusal),
                },
            );
        });
    if spawned.is_err() {
        failed(&id, Outcome::Refused(Refusal::Failed));
    }
}

/// `source` を `<root>/<id>.expect/incoming` に複写して、大きさと sha256 を返す。失敗したら `incoming` は残さない。
fn transfer(
    root: &Path,
    source: &Path,
    id: &str,
    cancelled: &AtomicBool,
    mut progress: impl FnMut(u64, u64),
) -> Result<(u64, String), Refusal> {
    if !place::is_file_id(id) {
        return Err(Refusal::Failed);
    }
    let (mut input, before) = open_source(source)?;
    let size = before.len();
    if size > MAX_FILE_BYTES {
        return Err(Refusal::Failed);
    }
    if cancelled.load(Ordering::SeqCst) {
        return Err(Refusal::Cancelled);
    }
    let mut slot = Slot::claim(root, id)?;
    let sha256 = place::copy(
        &mut input,
        &mut slot.file,
        size,
        cancelled,
        Instant::now,
        |file, copied| {
            // Child は更新時刻が進んでいる受け口を掃除しない。書き込みだけでは時刻が遅れることがある。
            let _ = file.set_modified(SystemTime::now());
            progress(copied, size);
        },
    )?;
    let after = input.metadata().map_err(|_| Refusal::Unreadable)?;
    if after.len() != size || after.modified().ok() != before.modified().ok() {
        return Err(Refusal::Unreadable);
    }
    if cancelled.load(Ordering::SeqCst) {
        return Err(Refusal::Cancelled);
    }
    slot.keep = true;
    Ok((size, sha256))
}

/// 元のファイルを開く。通常のファイルでなければ断る。
fn open_source(path: &Path) -> Result<(File, fs::Metadata), Refusal> {
    // 開く前にも確かめる (フォルダや pipe を開きに行かない)。
    if !fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
        return Err(Refusal::Unreadable);
    }
    let file = os::open_source(path).map_err(|_| Refusal::Unreadable)?;
    let meta = file.metadata().map_err(|_| Refusal::Unreadable)?;
    if !meta.is_file() || !os::is_disk_file(&file) {
        return Err(Refusal::Unreadable);
    }
    Ok((file, meta))
}

/// 書き込み中の `incoming`。`keep` を立てずに落とすと消える。
struct Slot {
    file: File,
    path: PathBuf,
    keep: bool,
    /// 書いている間、開いたままにする (`.expect`、root)。
    _pinned: [File; 2],
}

impl Slot {
    /// 受け口を確かめて、`incoming` を新しく作る。受け口が無い・使えないときは `not_here`。
    fn claim(root: &Path, id: &str) -> Result<Self, Refusal> {
        let not_here = |_| Refusal::NotHere;
        let root_dir = os::pin_dir(root).map_err(not_here)?;
        if !fs::symlink_metadata(root.join(MARKER)).is_ok_and(|meta| meta.is_file()) {
            return Err(Refusal::NotHere);
        }
        let name = format!("{id}{EXPECT_SUFFIX}");
        let folder = root.join(&name);
        let folder_dir = os::pin_dir(&folder).map_err(not_here)?;
        if fs::read_dir(&folder).map_err(not_here)?.next().is_some() {
            return Err(Refusal::NotHere);
        }
        let path = folder.join(INCOMING);
        let file = os::create_new(&path).map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound => Refusal::NotHere,
            _ => Refusal::Disk,
        })?;
        let slot = Self {
            file,
            path,
            keep: false,
            _pinned: [folder_dir, root_dir],
        };
        let [folder_dir, root_dir] = &slot._pinned;
        if !os::is_inside(root_dir, folder_dir, &slot.file, &name, INCOMING) {
            return Err(Refusal::NotHere);
        }
        Ok(slot)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if !self.keep {
            os::discard(&self.file, &self.path);
        }
    }
}

#[cfg(windows)]
mod os {
    use std::{
        ffi::OsString,
        fs::{File, OpenOptions},
        io,
        os::windows::{
            ffi::OsStringExt,
            fs::{MetadataExt, OpenOptionsExt},
            io::AsRawHandle,
        },
        path::{Path, PathBuf},
    };

    use windows_sys::Win32::{
        Foundation::{GENERIC_WRITE, HANDLE},
        Storage::FileSystem::{
            DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
            FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, FILE_TYPE_DISK, FileDispositionInfo, GetFileType,
            GetFinalPathNameByHandleW, SetFileInformationByHandle, VOLUME_NAME_DOS,
        },
    };

    /// 書き込みを共有しない。複写の間に元の中身は変わらない (書き込み中のファイルは開けず、断る)。
    pub fn open_source(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(path)
    }

    pub fn is_disk_file(file: &File) -> bool {
        // SAFETY: `file` が開いている間の handle。
        unsafe { GetFileType(handle(file)) == FILE_TYPE_DISK }
    }

    /// link を辿らずにフォルダを開く。削除を共有しないので、開いている間は消せず、改名もできない。
    pub fn pin_dir(path: &Path) -> io::Result<File> {
        let folder = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let attributes = folder.metadata()?.file_attributes();
        if attributes & FILE_ATTRIBUTE_DIRECTORY == 0
            || attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(io::Error::other("not a plain folder"));
        }
        Ok(folder)
    }

    pub fn create_new(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            // `DELETE` は、失敗したときにこの handle で消すため。
            .access_mode(GENERIC_WRITE | DELETE | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    /// 開いた実体が `root\<folder>\<name>` にあるか。
    pub fn is_inside(root: &File, folder: &File, file: &File, name: &str, leaf: &str) -> bool {
        let (Some(root), Some(folder), Some(file)) =
            (final_path(root), final_path(folder), final_path(file))
        else {
            return false;
        };
        folder == root.join(name) && file == folder.join(leaf)
    }

    /// パスではなく handle で消すので、消えるのは自分が作ったファイルだけ。
    pub fn discard(file: &File, _path: &Path) {
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: 開いている handle と、その情報の型と大きさを渡す。
        unsafe {
            SetFileInformationByHandle(
                handle(file),
                FileDispositionInfo,
                (&raw const info).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            );
        }
    }

    fn handle(file: &File) -> HANDLE {
        file.as_raw_handle() as HANDLE
    }

    fn final_path(file: &File) -> Option<PathBuf> {
        let mut buffer = vec![0u16; 32_768];
        // SAFETY: 開いている handle と、長さを合わせた buffer。
        let length = unsafe {
            GetFinalPathNameByHandleW(
                handle(file),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        } as usize;
        (length > 0 && length < buffer.len())
            .then(|| PathBuf::from(OsString::from_wide(&buffer[..length])))
    }
}

/// 試験のためだけの実装 (アプリは Windows だけ)。
#[cfg(not(windows))]
mod os {
    use std::{
        fs::{self, File, OpenOptions},
        io,
        path::Path,
    };

    pub fn open_source(path: &Path) -> io::Result<File> {
        File::open(path)
    }

    pub fn is_disk_file(_: &File) -> bool {
        true
    }

    pub fn pin_dir(path: &Path) -> io::Result<File> {
        if !fs::symlink_metadata(path)?.is_dir() {
            return Err(io::Error::other("not a plain folder"));
        }
        File::open(path)
    }

    pub fn create_new(path: &Path) -> io::Result<File> {
        OpenOptions::new().write(true).create_new(true).open(path)
    }

    pub fn is_inside(_: &File, _: &File, _: &File, _: &str, _: &str) -> bool {
        true
    }

    pub fn discard(_: &File, path: &Path) {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, time::Duration};

    use super::*;

    const ID: &str = "0f8b2c1a-1111-4222-8333-944455556666";

    struct Fixture {
        temp: tempfile::TempDir,
        root: PathBuf,
        source: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join(ROOT_NAME);
            fs::create_dir(&root).unwrap();
            fs::write(root.join(MARKER), b"").unwrap();
            fs::create_dir(root.join(format!("{ID}{EXPECT_SUFFIX}"))).unwrap();
            let source = temp.path().join("source.bin");
            fs::write(&source, b"abc").unwrap();
            Self { temp, root, source }
        }

        fn folder(&self) -> PathBuf {
            self.root.join(format!("{ID}{EXPECT_SUFFIX}"))
        }

        fn incoming(&self) -> PathBuf {
            self.folder().join(INCOMING)
        }

        fn transfer(&self) -> Result<(u64, String), Refusal> {
            transfer(
                &self.root,
                &self.source,
                ID,
                &AtomicBool::new(false),
                |_, _| {},
            )
        }
    }

    #[test]
    fn the_root_is_fixed_under_local_app_data() {
        let base = std::env::temp_dir();
        let text = base.to_str().unwrap().to_owned();
        assert_eq!(
            root(|key| (key == "LOCALAPPDATA").then(|| text.clone())),
            Some(base.join("kotoyose-files"))
        );
        assert_eq!(root(|_| None), None);
        assert_eq!(root(|_| Some("relative".into())), None);
        assert_eq!(root(|_| Some("  ".into())), None);
    }

    #[test]
    fn copies_into_the_expected_folder() {
        let fixture = Fixture::new();
        let (size, sha256) = fixture.transfer().unwrap();
        assert_eq!(size, 3);
        assert!(sha256.starts_with("ba7816bf"));
        assert_eq!(fs::read(fixture.incoming()).unwrap(), b"abc");
    }

    #[test]
    fn without_the_marker_or_an_empty_folder_it_is_not_here() {
        let fixture = Fixture::new();
        fs::remove_file(fixture.root.join(MARKER)).unwrap();
        assert_eq!(fixture.transfer(), Err(Refusal::NotHere));
        fs::create_dir(fixture.root.join(MARKER)).unwrap();
        assert_eq!(fixture.transfer(), Err(Refusal::NotHere));
        assert!(!fixture.incoming().exists());

        let fixture = Fixture::new();
        fs::remove_dir(fixture.folder()).unwrap();
        assert_eq!(fixture.transfer(), Err(Refusal::NotHere));
        fs::write(fixture.folder(), b"").unwrap();
        assert_eq!(fixture.transfer(), Err(Refusal::NotHere));

        // ほかのものがあるフォルダには書かず、何も消さない。
        for name in [INCOMING, "other"] {
            let fixture = Fixture::new();
            fs::write(fixture.folder().join(name), b"keep").unwrap();
            assert_eq!(fixture.transfer(), Err(Refusal::NotHere), "{name}");
            assert_eq!(fs::read(fixture.folder().join(name)).unwrap(), b"keep");
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed() {
        use std::os::unix::fs::symlink;

        let fixture = Fixture::new();
        let outside = fixture.temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::remove_dir(fixture.folder()).unwrap();
        symlink(&outside, fixture.folder()).unwrap();
        assert_eq!(fixture.transfer(), Err(Refusal::NotHere));
        assert!(fs::read_dir(&outside).unwrap().next().is_none());

        let fixture = Fixture::new();
        let real = fixture.temp.path().join("real");
        fs::rename(&fixture.root, &real).unwrap();
        symlink(&real, &fixture.root).unwrap();
        assert_eq!(fixture.transfer(), Err(Refusal::NotHere));
        assert!(!fixture.incoming().exists());
    }

    #[test]
    fn a_missing_or_irregular_source_is_unreadable() {
        let mut fixture = Fixture::new();
        for source in [
            fixture.temp.path().join("missing"),
            fixture.temp.path().to_owned(),
        ] {
            fixture.source = source;
            assert_eq!(fixture.transfer(), Err(Refusal::Unreadable));
            assert!(!fixture.incoming().exists());
        }
    }

    #[test]
    fn a_source_over_the_limit_is_refused() {
        let fixture = Fixture::new();
        File::options()
            .write(true)
            .open(&fixture.source)
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();
        assert_eq!(fixture.transfer(), Err(Refusal::Failed));
        assert!(!fixture.incoming().exists());
    }

    #[test]
    fn a_source_changed_during_the_copy_leaves_nothing() {
        let fixture = Fixture::new();
        let result = transfer(
            &fixture.root,
            &fixture.source,
            ID,
            &AtomicBool::new(false),
            |_, _| fs::write(&fixture.source, b"abcdef").unwrap(),
        );
        assert_eq!(result, Err(Refusal::Unreadable));
        assert!(!fixture.incoming().exists());
        assert!(fixture.folder().is_dir());
    }

    #[test]
    fn cancelling_removes_what_was_written() {
        let fixture = Fixture::new();
        let cancelled = AtomicBool::new(false);
        let result = transfer(&fixture.root, &fixture.source, ID, &cancelled, |_, _| {
            assert!(fixture.incoming().exists());
            cancelled.store(true, Ordering::SeqCst);
        });
        assert_eq!(result, Err(Refusal::Cancelled));
        assert!(!fixture.incoming().exists());
    }

    fn outcomes(receiver: &mpsc::Receiver<Report>) -> Vec<Outcome> {
        let mut outcomes = Vec::new();
        loop {
            let report = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(report.id, ID);
            let done = !matches!(report.outcome, Outcome::Progress { .. });
            outcomes.push(report.outcome);
            if done {
                return outcomes;
            }
        }
    }

    #[test]
    fn submit_reports_progress_and_the_result_and_frees_the_slot() {
        let fixture = Fixture::new();
        let jobs = Jobs::default();
        let (sender, receiver) = mpsc::channel();
        let submit = |root: Option<PathBuf>, source| {
            let sender = sender.clone();
            super::submit(&jobs, root, ID.into(), source, move |report| {
                sender.send(report).unwrap();
            });
            outcomes(&receiver)
        };
        let root = || Some(fixture.root.clone());
        let done = submit(root(), Ok(fixture.source.clone()));
        assert_eq!(done[0], Outcome::Progress { copied: 0, size: 3 });
        assert!(matches!(done[1], Outcome::Done { size: 3, .. }));
        assert!(jobs.begin(ID).is_some(), "the slot is free");

        let refused = |refusal| vec![Outcome::Refused(refusal)];
        assert_eq!(
            submit(root(), Err(Refusal::NoFile)),
            refused(Refusal::NoFile)
        );
        assert_eq!(
            submit(None, Ok(fixture.source.clone())),
            refused(Refusal::NotHere)
        );
        let _running = jobs.begin(ID).unwrap();
        assert_eq!(
            submit(root(), Ok(fixture.source.clone())),
            refused(Refusal::Busy)
        );
    }
}
