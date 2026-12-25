//! VAPID の秘密鍵の保存。秘密の保存先と同じく、持ち主だけが読めるファイル (0600) に置く。
//! API・ログ・設定・Secrets の一覧には出さない。

use super::crypto::VapidKey;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// `KOTOYOSE_VAPID_KEY_PATH` を優先し、既定は他の Host 状態と同じ `~/.local/share/kotoyose` の下。
pub(crate) fn default_path() -> PathBuf {
    std::env::var_os("KOTOYOSE_VAPID_KEY_PATH")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                .join(".local/share/kotoyose/vapid.key")
        })
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "not a VAPID key file")
}

fn read(path: &Path) -> io::Result<VapidKey> {
    let text = std::fs::read_to_string(path)?;
    let pkcs8 = URL_SAFE_NO_PAD.decode(text.trim()).map_err(|_| invalid())?;
    VapidKey::from_pkcs8(&pkcs8).map_err(|_| invalid())
}

/// 鍵を読む。無ければ作る。読めないファイルは作り直さない (登録済みの端末が全部届かなくなるため)。
pub(crate) fn load_or_create(path: &Path) -> io::Result<VapidKey> {
    match read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        result => return result,
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let pkcs8 = VapidKey::generate().map_err(io::Error::other)?;
    let temporary = parent.join(format!(".vapid-{}", uuid::Uuid::new_v4()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let written = (|| {
        let mut file = options.open(&temporary)?;
        file.write_all(URL_SAFE_NO_PAD.encode(&pkcs8).as_bytes())?;
        file.sync_all()?;
        // 書き切った内容だけを置き、先に作られた鍵は上書きしない。
        std::fs::hard_link(&temporary, path)
    })();
    let _ = std::fs::remove_file(&temporary);
    match written {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ => read(path),
    }
}
