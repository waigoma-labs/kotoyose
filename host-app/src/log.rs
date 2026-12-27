//! サーバーの出力と、見張り役の記録。大きくなったら 1 つ前へ送る。
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

const LIMIT: u64 = 4 * 1024 * 1024;
pub const FILE_NAME: &str = "host.log";
const PREVIOUS: &str = "host.log.1";

pub struct Log {
    folder: PathBuf,
    limit: u64,
    file: Mutex<Option<(File, u64)>>,
}

impl Log {
    pub fn new(folder: PathBuf) -> Self {
        Self::with_limit(folder, LIMIT)
    }

    fn with_limit(folder: PathBuf, limit: u64) -> Self {
        Self {
            folder,
            limit,
            file: Mutex::new(None),
        }
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// 見張り役の 1 行。
    pub fn note(&self, line: &str) {
        self.write(format!("[kotoyose-host] {line}\n").as_bytes());
    }

    /// 書けなくても、Host は止めない。
    pub fn write(&self, bytes: &[u8]) {
        let mut slot = self.file.lock().unwrap_or_else(|error| error.into_inner());
        if self.append(&mut slot, bytes).is_err() {
            *slot = None;
        }
    }

    fn append(&self, slot: &mut Option<(File, u64)>, bytes: &[u8]) -> io::Result<()> {
        let path = self.folder.join(FILE_NAME);
        if slot.is_none() {
            fs::create_dir_all(&self.folder)?;
            let file = OpenOptions::new().create(true).append(true).open(&path)?;
            let size = file.metadata()?.len();
            *slot = Some((file, size));
        }
        if slot.as_ref().is_some_and(|(_, size)| *size >= self.limit) {
            // Windows では、開いたままのファイルの名前を変えられない。
            *slot = None;
            fs::rename(&path, self.folder.join(PREVIOUS))?;
            *slot = Some((File::create(&path)?, 0));
        }
        if let Some((file, size)) = slot {
            file.write_all(bytes)?;
            *size += bytes.len() as u64;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_one_previous_file_and_continues_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("logs");
        let read = |name: &str| fs::read_to_string(folder.join(name)).unwrap();
        let log = Log::with_limit(folder.clone(), 10);
        log.write(b"0123456789");
        log.write(b"next\n");
        assert_eq!(read(PREVIOUS), "0123456789");
        drop(log);
        let log = Log::with_limit(folder.clone(), 10);
        log.write(b"more\n!");
        log.note("x");
        assert_eq!(read(PREVIOUS), "next\nmore\n!");
        assert_eq!(read(FILE_NAME), "[kotoyose-host] x\n");
    }
}
