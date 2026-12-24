//! root 内の 1 ファイルの読み取り。実パス (symlink 解決後) で root 内にある通常ファイルだけを開く。
use crate::folders::{canonical_roots, check_lexical, inside, shown};
use kotoyose_protocol::{FileReadResult, FolderErrorReason};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};
use thiserror::Error;

/// 1 回に返す本文の上限 (1 MiB)。
pub const FILE_READ_LIMIT: u64 = 1_048_576;

/// ファイル読み取りの拒否理由。パスや OS のエラー本文は含めない。
#[derive(Debug, Error, PartialEq, Eq)]
pub enum FileError {
    #[error("path must be absolute")]
    NotAbsolute,
    #[error("path must not contain '..'")]
    ParentSegment,
    #[error("path is outside the allowed roots")]
    OutsideRoots,
    #[error("file does not exist")]
    NotFound,
    #[error("file operation failed")]
    Io,
}

impl FileError {
    /// Child が送る構造化理由。`Io` は文面だけで足りるので理由を付けない。
    pub fn reason(&self) -> Option<FolderErrorReason> {
        match self {
            Self::OutsideRoots => Some(FolderErrorReason::OutsideRoots),
            Self::NotFound => Some(FolderErrorReason::NotFound),
            Self::NotAbsolute | Self::ParentSegment => Some(FolderErrorReason::Invalid),
            Self::Io => None,
        }
    }
}

/// 読んだバイト列を `(本文, 切り詰め済みか, バイナリか)` にする。
/// `bytes` は最大 `max + 1` バイトまで読んだもので、`max` を超えた分があれば切り詰めとみなす
/// (ディスク上のサイズには頼らない)。`max` へ切り、さらに UTF-8 の文字境界まで戻す。
/// NUL バイトを含む、または UTF-8 として不正なら本文は空で `binary` を立てる。
pub fn file_content(bytes: &[u8], max: usize) -> (String, bool, bool) {
    let truncated = bytes.len() > max;
    let cut = &bytes[..bytes.len().min(max)];
    if cut.contains(&0) {
        return (String::new(), truncated, true);
    }
    match std::str::from_utf8(cut) {
        Ok(text) => (text.to_owned(), truncated, false),
        // 切った末尾が文字の途中なら、その不完全な文字だけを落とす。
        Err(error) if truncated && error.error_len().is_none() => {
            let valid = &cut[..error.valid_up_to()];
            (
                std::str::from_utf8(valid).unwrap_or_default().to_owned(),
                true,
                false,
            )
        }
        Err(_) => (String::new(), truncated, true),
    }
}

/// FIFO などで open が塞がらないよう、非ブロッキング・symlink 非追従・制御端末なしで開く。
#[cfg(unix)]
fn open_regular(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_NOCTTY)
        .open(path)
}

#[cfg(not(unix))]
fn open_regular(path: &Path) -> std::io::Result<File> {
    // open の前に種別を確かめる (特殊ファイルを開かない)。
    if !std::fs::metadata(path)?.is_file() {
        return Err(std::io::ErrorKind::NotFound.into());
    }
    File::open(path)
}

/// 開いた fd が指す実際のパス。canonicalize から open までの間にパスが差し替えられても、
/// パスをたどり直さずに fd そのものから取る。取れない環境では None (呼び出し側で断る)。
#[cfg(target_os = "linux")]
fn opened_path(file: &File) -> Option<PathBuf> {
    use std::os::fd::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()
}

#[cfg(target_os = "macos")]
fn opened_path(file: &File) -> Option<PathBuf> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    let mut buf = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: F_GETPATH は PATH_MAX 以上の領域へ NUL 終端のパスを書く。
    let rc = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) };
    if rc == -1 {
        return None;
    }
    let len = buf.iter().position(|b| *b == 0)?;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&buf[..len])))
}

#[cfg(windows)]
fn opened_path(file: &File) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_NAME_NORMALIZED, GetFinalPathNameByHandleW, VOLUME_NAME_DOS,
    };
    let handle = file.as_raw_handle();
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: handle は開いている File のもので、buf の長さを渡している。
        let len = unsafe {
            GetFinalPathNameByHandleW(
                handle,
                buf.as_mut_ptr(),
                buf.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        } as usize;
        if len == 0 {
            return None;
        }
        if len < buf.len() {
            // `\\?\` 付きで返る。std の canonicalize (roots 側) も同じ形なので、そのまま比べられる。
            return Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..len])));
        }
        buf.resize(len + 1, 0);
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn opened_path(_: &File) -> Option<PathBuf> {
    None
}

/// canonicalize から open までの間にパスが差し替えられていないかを、開いた fd の実パスで確かめる。
/// root の内側ならその実パスを返す。実パスが取れない環境では None (読ませない)。
fn opened_inside(file: &File, roots: &[PathBuf]) -> Option<PathBuf> {
    opened_path(file).filter(|resolved| inside(resolved, roots))
}

/// `path` そのものが通常ファイルで、開いた実体が `roots` の内側のときだけ開く。symlink はたどらない。
/// `roots` は実パスで渡す。
pub(crate) fn open_unlinked(path: &Path, roots: &[PathBuf]) -> Option<File> {
    if !std::fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let file = open_regular(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    opened_inside(&file, roots)?;
    Some(file)
}

/// 検査を通して開いた、root 内の通常ファイル。
#[derive(Debug)]
pub struct OpenedFile {
    pub file: File,
    /// 開いた時点の `fstat` の大きさ。
    pub size: u64,
    /// 開いた fd が指す実パス。呼び出し側が場所で追加の拒否をするときは、要求されたパスではなくこれを使う。
    pub path: PathBuf,
}

/// 更新時刻 (UNIX epoch からのナノ秒)。取れない環境では 0。
pub fn modified_ns(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| {
            u64::try_from(since.as_nanos()).unwrap_or(u64::MAX)
        })
}

/// 開いた実体の識別子。同じパスが別のファイルに差し替わると変わる。取れない環境では None。
#[cfg(unix)]
pub fn identity(file: &File) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata().ok()?;
    Some(format!("{}:{}", meta.dev(), meta.ino()))
}

#[cfg(windows)]
pub fn identity(file: &File) -> Option<String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    // SAFETY: 全項目が整数の構造体で、0 は有効な値。
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: handle は開いている File のもので、info は書き込める領域。
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    (ok != 0).then(|| {
        format!(
            "{}:{}:{}",
            info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
        )
    })
}

#[cfg(not(any(unix, windows)))]
pub fn identity(_: &File) -> Option<String> {
    None
}

/// Windows の path の字面の種類。
enum WindowsForm {
    Local,
    Device,
    /// `server`・`share` から先の要素 (小文字)。
    Unc(Vec<String>),
}

fn windows_form(path: &str) -> WindowsForm {
    let path = path.replace('/', "\\");
    let Some(rest) = path.strip_prefix(r"\\") else {
        return WindowsForm::Local;
    };
    let unc = |rest: &str| {
        WindowsForm::Unc(
            rest.split('\\')
                .filter(|part| !part.is_empty())
                .map(str::to_lowercase)
                .collect(),
        )
    };
    if let Some(verbatim) = rest.strip_prefix(r"?\") {
        // `\\?\C:\…` は手元の drive。canonicalize が返す形。
        let drive = matches!(verbatim.as_bytes(), [letter, b':'] | [letter, b':', b'\\', ..]
            if letter.is_ascii_alphabetic());
        if drive {
            return WindowsForm::Local;
        }
        return match verbatim.get(..4) {
            Some(prefix) if prefix.eq_ignore_ascii_case(r"UNC\") => unc(&verbatim[4..]),
            _ => WindowsForm::Device,
        };
    }
    if rest == "." || rest == "?" || rest.starts_with(r".\") {
        return WindowsForm::Device;
    }
    unc(rest)
}

/// 開く前に断る UNC / device path か。Windows では UNC を開きに行くだけで相手の機械に認証するので、
/// 触る前に字面で決める。`roots` に UNC があれば、その下は通す。
pub(crate) fn refused_before_opening<'a>(
    path: &str,
    roots: impl IntoIterator<Item = &'a Path>,
) -> bool {
    match windows_form(path) {
        WindowsForm::Local => false,
        WindowsForm::Device => true,
        WindowsForm::Unc(parts) => !roots.into_iter().any(|root| {
            matches!(windows_form(&root.to_string_lossy()), WindowsForm::Unc(root)
                if root.len() >= 2 && parts.starts_with(&root))
        }),
    }
}

/// `path` の通常ファイルを読み取り専用で開く。実パスが `roots` の内側でなければ開かない。
pub fn open_file(path: &Path, roots: &[PathBuf]) -> Result<OpenedFile, FileError> {
    check_lexical(path).map_err(|error| match error {
        crate::folders::FolderError::ParentSegment => FileError::ParentSegment,
        _ => FileError::NotAbsolute,
    })?;
    let canonical = canonical_roots(roots);
    // 割り当てた drive の root は実パスが UNC になるので、設定の形と実パスの両方と比べる。
    if cfg!(windows)
        && refused_before_opening(
            &path.to_string_lossy(),
            roots.iter().chain(&canonical).map(PathBuf::as_path),
        )
    {
        return Err(FileError::OutsideRoots);
    }
    let roots = canonical;
    let actual = path.canonicalize().map_err(|_| FileError::NotFound)?;
    if !inside(&actual, &roots) {
        return Err(FileError::OutsideRoots);
    }
    let file = open_regular(&actual).map_err(|_| FileError::NotFound)?;
    let meta = file.metadata().map_err(|_| FileError::Io)?;
    if !meta.is_file() {
        return Err(FileError::NotFound);
    }
    let path = opened_inside(&file, &roots).ok_or(FileError::OutsideRoots)?;
    Ok(OpenedFile {
        file,
        size: meta.len(),
        path,
    })
}

/// `path` の通常ファイルを先頭 `max_bytes` (上限 `FILE_READ_LIMIT`) まで読む。読み取り専用。
pub fn read_file(
    path: &Path,
    roots: &[PathBuf],
    max_bytes: u64,
) -> Result<FileReadResult, FileError> {
    read_opened(open_file(path, roots)?, max_bytes)
}

/// [`open_file`] で開いたファイルを先頭 `max_bytes` まで読む。場所で追加の拒否をする呼び出し側は、
/// 開いてから中身を読むまでの間に判定する。
pub fn read_opened(opened: OpenedFile, max_bytes: u64) -> Result<FileReadResult, FileError> {
    let OpenedFile { file, size, path } = opened;
    let max = max_bytes.min(FILE_READ_LIMIT);
    // 切り詰めの判定を fstat のサイズに頼らないよう、1 バイト多く読む。
    let mut bytes = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| FileError::Io)?;
    let (content, truncated, binary) = file_content(&bytes, max as usize);
    Ok(FileReadResult {
        path: shown(&path),
        size,
        truncated,
        binary,
        content,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn roots(dir: &Path) -> Vec<PathBuf> {
        vec![dir.to_path_buf()]
    }

    #[test]
    fn reads_a_file_inside_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a.txt"), "héllo").unwrap();
        let result = read_file(
            &tmp.path().join("a.txt"),
            &roots(tmp.path()),
            FILE_READ_LIMIT,
        )
        .unwrap();
        assert_eq!(result.content, "héllo");
        assert_eq!(result.size, 6);
        assert!(!result.truncated && !result.binary);
        assert!(result.path.ends_with("a.txt"));
    }

    #[test]
    fn rejects_outside_relative_dotdot_directory_and_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        fs::create_dir(&root).unwrap();
        fs::write(tmp.path().join("out.txt"), "x").unwrap();
        fs::create_dir(root.join("dir")).unwrap();
        let read = |p: &Path| read_file(p, &roots(&root), FILE_READ_LIMIT);
        assert_eq!(
            read(&tmp.path().join("out.txt")),
            Err(FileError::OutsideRoots)
        );
        assert_eq!(read(Path::new("a.txt")), Err(FileError::NotAbsolute));
        assert_eq!(
            read(&root.join("../out.txt")),
            Err(FileError::ParentSegment)
        );
        assert_eq!(read(&root.join("dir")), Err(FileError::NotFound));
        assert_eq!(read(&root.join("none.txt")), Err(FileError::NotFound));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_a_symlink_escaping_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        fs::create_dir(&root).unwrap();
        fs::write(tmp.path().join("secret.txt"), "x").unwrap();
        std::os::unix::fs::symlink(tmp.path().join("secret.txt"), root.join("link.txt")).unwrap();
        assert_eq!(
            read_file(&root.join("link.txt"), &roots(&root), FILE_READ_LIMIT),
            Err(FileError::OutsideRoots)
        );
    }

    #[test]
    fn truncates_at_a_char_boundary() {
        // 「あ」は 3 バイト。4 バイトで切ると 2 文字目の途中になる。
        // 4 バイト読んだ (max=3 + 1) 本文は、max=3 で切ると 1 文字だけ残る。
        let (content, truncated, binary) = file_content(&"ああ".as_bytes()[..4], 3);
        assert_eq!((content.as_str(), truncated, binary), ("あ", true, false));
        // max=4 で 5 バイト読んだ場合は、2 文字目の途中で切れるので 1 文字に戻す。
        let (content, truncated, _) = file_content(&"ああ".as_bytes()[..5], 4);
        assert_eq!((content.as_str(), truncated), ("あ", true));
        let (content, truncated, _) = file_content("ああ".as_bytes(), 6);
        assert_eq!((content.as_str(), truncated), ("ああ", false));
    }

    #[test]
    fn marks_nul_and_invalid_utf8_as_binary() {
        assert_eq!(file_content(b"a\0b", 10), (String::new(), false, true));
        assert_eq!(
            file_content(&[0xff, 0xfe, b'a'], 10),
            (String::new(), false, true)
        );
    }

    #[test]
    fn caps_max_bytes_at_the_limit_and_reports_truncation() {
        let tmp = tempfile::tempdir().unwrap();
        let big = "あ".repeat(400_000); // 1_200_000 バイト
        fs::write(tmp.path().join("big.txt"), &big).unwrap();
        let result = read_file(&tmp.path().join("big.txt"), &roots(tmp.path()), u64::MAX).unwrap();
        assert!(result.truncated && !result.binary);
        assert_eq!(result.size, 1_200_000);
        assert!(result.content.len() <= FILE_READ_LIMIT as usize);
        assert!(result.content.chars().all(|c| c == 'あ'));
        let small = read_file(&tmp.path().join("big.txt"), &roots(tmp.path()), 3).unwrap();
        assert_eq!(small.content, "あ");
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_rejected_without_blocking() {
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("pipe");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        // 読み手も書き手もいない FIFO を open しても塞がらず、通常ファイルではないので拒否する。
        assert_eq!(
            read_file(&fifo, &roots(tmp.path()), FILE_READ_LIMIT),
            Err(FileError::NotFound)
        );
    }

    #[test]
    fn the_opened_path_comes_from_the_file_itself() {
        let dir = tempfile::tempdir().unwrap();
        let inside_dir = dir.path().join("in");
        let other = dir.path().join("other");
        std::fs::create_dir_all(&inside_dir).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(inside_dir.join("a.txt"), "x").unwrap();
        let file = File::open(inside_dir.join("a.txt")).unwrap();
        let resolved = opened_path(&file).expect("the platform can resolve an open file");
        assert_eq!(resolved, inside_dir.join("a.txt").canonicalize().unwrap());
        assert_eq!(
            opened_inside(&file, &canonical_roots(std::slice::from_ref(&inside_dir))),
            Some(resolved)
        );
        assert_eq!(opened_inside(&file, &canonical_roots(&[other])), None);
    }

    #[test]
    fn truncation_does_not_depend_on_the_reported_size() {
        // サイズが小さく見えても、max を超える本文があれば切り詰め、文字の途中は落とす。
        let (content, truncated, binary) = file_content(&"あああ".as_bytes()[..5], 4);
        assert_eq!((content.as_str(), truncated, binary), ("あ", true, false));
    }

    /// C-7: UNC と device path の字面の判定。Windows の規則を、どの OS でも確かめる。
    #[test]
    fn remote_and_device_paths_are_told_apart_from_local_ones_by_their_text() {
        let refused = |path: &str, roots: &[&str]| {
            refused_before_opening(path, roots.iter().map(|root| Path::new(*root)))
        };
        let local = [r"C:\a", "C:/a", r"\\?\C:\a", r"\\?\c:\", "/home/a", r"a\b"];
        for path in local {
            assert!(!refused(path, &[]), "{path}");
        }
        let remote = [
            r"\\server\share\a",
            "//server/share/a",
            r"\/server/share/a",
            r"\\?\UNC\server\share\a",
            r"\\?\unc\server\share\a",
        ];
        for path in remote {
            assert!(refused(path, &[r"C:\work"]), "{path}");
            // UNC の root の下は、書き方が違っても通す。
            for root in [r"\\Server\Share", r"\\?\UNC\server\share\"] {
                assert!(!refused(path, &[r"C:\work", root]), "{path} {root}");
            }
            // 別の share、もっと深い root、share の無い root では通さない。
            for root in [
                r"\\server\other",
                r"\\server\share\deeper",
                r"\\server",
                r"\\",
            ] {
                assert!(refused(path, &[root]), "{path} {root}");
            }
        }
        for path in [
            r"\\.\C:\a",
            r"\\.\pipe\x",
            r"\\.\UNC\server\share\a",
            r"\\?\GLOBALROOT\Device\x",
            r"\\?\Volume{0}\a",
            r"\\?\C:a",
            "//./C:/a",
        ] {
            assert!(refused(path, &[r"\\server\share"]), "{path}");
        }
    }
}
