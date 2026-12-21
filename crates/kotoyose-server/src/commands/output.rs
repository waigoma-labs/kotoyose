//! コマンドの出力 (stdout と stderr を 1 本にしたもの) の保存。
//!
//! temp フォルダに 2 つまでの区間 (セグメント) ファイルで持つ。現在の区間が `segment_cap` に達したら、
//! 1 つ前の区間を消して新しい区間を始める。保存しているのは常に直近の最大 `2 * segment_cap` バイトで、
//! 消した分があれば `truncated`。読み出し (末尾) と書き込みは同じロックで直列にする (どちらも小さい)。
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

pub(crate) struct Output {
    dir: PathBuf,
    segment_cap: u64,
    inner: Mutex<Inner>,
}

struct Segment {
    path: PathBuf,
    len: u64,
}

struct Inner {
    current: File,
    current_segment: Segment,
    previous: Option<Segment>,
    seq: u64,
    /// これまでに出力された全バイト数 (捨てた分を含む)。
    total: u64,
    dropped: bool,
}

impl Output {
    /// `dir` に区間ファイルを作る。保存の合計の上限は `cap` バイト (区間 2 つ分)。
    pub(crate) fn create(dir: &Path, cap: u64) -> std::io::Result<Self> {
        let segment_cap = (cap / 2).max(1);
        let path = segment_path(dir, 0);
        let current = File::options()
            .create_new(true)
            .read(true)
            .append(true)
            .open(&path)?;
        Ok(Self {
            dir: dir.to_owned(),
            segment_cap,
            inner: Mutex::new(Inner {
                current,
                current_segment: Segment { path, len: 0 },
                previous: None,
                seq: 0,
                total: 0,
                dropped: false,
            }),
        })
    }

    /// 出力を足す。区間が満ちたら古い区間を捨てる。
    pub(crate) fn write(&self, mut data: &[u8]) -> std::io::Result<()> {
        let mut inner = self.inner.lock().unwrap();
        while !data.is_empty() {
            let room = self.segment_cap - inner.current_segment.len;
            if room == 0 {
                self.rotate(&mut inner)?;
                continue;
            }
            let take = usize::try_from(room).unwrap_or(usize::MAX).min(data.len());
            inner.current.write_all(&data[..take])?;
            inner.current_segment.len += take as u64;
            inner.total = inner.total.saturating_add(take as u64);
            data = &data[take..];
        }
        Ok(())
    }

    fn rotate(&self, inner: &mut Inner) -> std::io::Result<()> {
        inner.seq += 1;
        let path = segment_path(&self.dir, inner.seq);
        let next = File::options()
            .create_new(true)
            .read(true)
            .append(true)
            .open(&path)?;
        let finished = std::mem::replace(&mut inner.current, next);
        drop(finished);
        let finished = std::mem::replace(&mut inner.current_segment, Segment { path, len: 0 });
        if let Some(old) = inner.previous.replace(finished) {
            // 1 つ前の区間を捨てる。ここから先頭が欠ける。
            let _ = fs::remove_file(&old.path);
            inner.dropped = true;
        }
        Ok(())
    }

    /// これまでに出力された全バイト数 (捨てた分を含む)。
    pub(crate) fn total(&self) -> u64 {
        self.inner.lock().unwrap().total
    }

    /// 出力の一部が別の場所で捨てられた (Child が上限のために送らなかった)。全バイト数に数え、欠けたことを残す。
    pub(crate) fn note_dropped(&self, bytes: u64) {
        if bytes > 0 {
            let mut inner = self.inner.lock().unwrap();
            inner.total = inner.total.saturating_add(bytes);
            inner.dropped = true;
        }
    }

    /// 先頭を捨てたか。
    pub(crate) fn truncated(&self) -> bool {
        self.inner.lock().unwrap().dropped
    }

    /// 保存している末尾から最大 `n` バイトを返す。
    pub(crate) fn tail(&self, n: usize) -> std::io::Result<Vec<u8>> {
        let mut guard = self.inner.lock().unwrap();
        let inner = &mut *guard;
        let mut tail = read_tail(&mut inner.current, inner.current_segment.len, n)?;
        if tail.len() < n
            && let Some(previous) = &inner.previous
        {
            let mut file = File::open(&previous.path)?;
            let mut head = read_tail(&mut file, previous.len, n - tail.len())?;
            head.append(&mut tail);
            tail = head;
        }
        Ok(tail)
    }

    /// 保存している全バイト数 (上限の確認用)。
    pub(crate) fn stored(&self) -> u64 {
        let inner = self.inner.lock().unwrap();
        inner.current_segment.len + inner.previous.as_ref().map_or(0, |segment| segment.len)
    }
}

fn read_tail(file: &mut File, len: u64, n: usize) -> std::io::Result<Vec<u8>> {
    let take = (n as u64).min(len);
    file.seek(SeekFrom::Start(len - take))?;
    let mut buffer = vec![0; usize::try_from(take).unwrap_or(0)];
    file.read_exact(&mut buffer)?;
    Ok(buffer)
}

fn segment_path(dir: &Path, seq: u64) -> PathBuf {
    dir.join(format!("output-{seq}.log"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_latest_bytes_and_marks_the_dropped_head() {
        let dir = tempfile::tempdir().unwrap();
        let output = Output::create(dir.path(), 8).unwrap();
        output.write(b"abc").unwrap();
        assert_eq!((output.total(), output.truncated()), (3, false));
        assert_eq!(output.tail(100).unwrap(), b"abc");
        // 区間は 4 バイト。8 バイトまでは捨てない。
        output.write(b"defgh").unwrap();
        assert_eq!((output.total(), output.truncated()), (8, false));
        assert_eq!(output.tail(100).unwrap(), b"abcdefgh");
        // 9 バイト目で 3 つ目の区間が始まり、最初の区間を捨てる。
        output.write(b"ijkl").unwrap();
        assert!(output.truncated());
        assert_eq!(output.total(), 12);
        assert_eq!(output.tail(100).unwrap(), b"efghijkl");
        assert_eq!(output.tail(3).unwrap(), b"jkl");
        assert_eq!(output.tail(6).unwrap(), b"ghijkl");
        assert!(output.stored() <= 8);
        let files = fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(files, 2, "at most two segments stay on disk");
    }

    #[test]
    fn a_single_large_write_is_split_across_segments() {
        let dir = tempfile::tempdir().unwrap();
        let output = Output::create(dir.path(), 16).unwrap();
        let data: Vec<u8> = (0..100u8).collect();
        output.write(&data).unwrap();
        assert_eq!(output.total(), 100);
        assert!(output.truncated());
        assert!(output.stored() <= 16);
        assert_eq!(output.tail(5).unwrap(), &data[95..]);
        assert_eq!(
            output.tail(1000).unwrap(),
            &data[100 - output.stored() as usize..]
        );
    }

    #[test]
    fn an_absurd_dropped_count_saturates_instead_of_overflowing() {
        let dir = tempfile::tempdir().unwrap();
        let output = Output::create(dir.path(), 8).unwrap();
        output.write(b"abc").unwrap();
        output.note_dropped(u64::MAX);
        output.note_dropped(u64::MAX);
        assert_eq!(output.total(), u64::MAX);
        assert!(output.truncated());
        // そのあとの書き込みも、数えがあふれて止まらない。
        output.write(b"defgh").unwrap();
        assert_eq!(output.total(), u64::MAX);
        assert_eq!(output.tail(100).unwrap(), b"abcdefgh");
    }
}
