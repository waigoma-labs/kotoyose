use crate::{
    RuntimeError,
    isolation::{CLI_ID_ENV, ProcessGuard},
    marked::kill_marked,
};
use serde_json::{Value, json};
use std::collections::VecDeque;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout},
};

/// JSON 1 行の上限 (送受信とも)。画像は base64 で 1 行に載るため、画像 1 枚 20 MiB x 複数枚が入る 64 MiB とする。
pub(super) const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;

/// `read_ahead` の後に取っておく行の合計の上限。届いたら先読みをやめる (超えるのは最後の 1 行分まで)。
const MAX_AHEAD_BYTES: usize = MAX_LINE_BYTES;

pub(super) struct JsonProcess {
    pub guard: ProcessGuard,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    /// 読みかけの行。`read` は `select!` で捨てられても (cancel されても) 途中の行を失わないよう、
    /// 受け取った分をここに残す。
    partial: Vec<u8>,
    /// 先読みして取っておいた行 (と、先読みで出た読みの失敗)。`read` はここから先に返す。
    ahead: VecDeque<Result<Vec<u8>, RuntimeError>>,
    ahead_bytes: usize,
    /// `close` を済ませた。2 回目以降は何もしない (閉じた後に同じ pid へ kill を送らない)。
    closed: bool,
    /// CLI の環境に付けた印 (`CLI_ID_ENV`) の値。別のプロセスグループへ移った子孫を、閉じるときに探して止める。
    /// 止め終えたら `None`。
    marker: Option<String>,
    next_id: u64,
    stderr: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    stderr_task: tokio::task::JoinHandle<()>,
    secrets: Vec<String>,
}
impl JsonProcess {
    pub fn spawn(mut command: tokio::process::Command) -> Result<Self, RuntimeError> {
        let secrets: Vec<String> = command
            .as_std()
            .get_envs()
            .filter_map(|(key, value)| {
                let key = key.to_string_lossy().to_ascii_uppercase();
                (key.contains("TOKEN") || key.contains("SECRET") || key.contains("API_KEY"))
                    .then(|| value.map(|v| v.to_string_lossy().into_owned()))
                    .flatten()
            })
            .collect();
        let marker = command
            .as_std()
            .get_envs()
            .find(|(key, _)| *key == CLI_ID_ENV)
            .and_then(|(_, value)| Some(value?.to_str()?.to_owned()));
        let mut child = spawn_retrying_busy(&mut command)?;
        let pid = child.id();
        let stderr = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let tail = stderr.clone();
        let mut pipe = child.stderr.take().expect("piped stderr");
        let stderr_task = tokio::spawn(async move {
            let mut buffer = [0u8; 1024];
            while let Ok(n) = pipe.read(&mut buffer).await {
                if n == 0 {
                    break;
                }
                let mut tail = tail.lock().expect("stderr tail");
                tail.extend_from_slice(&buffer[..n]);
                let excess = tail.len().saturating_sub(4096);
                tail.drain(..excess);
            }
        });
        Ok(Self {
            stderr,
            stderr_task,
            secrets,
            stdin: child.stdin.take().expect("piped stdin"),
            stdout: BufReader::new(child.stdout.take().expect("piped stdout")),
            partial: Vec::new(),
            ahead: VecDeque::new(),
            ahead_bytes: 0,
            closed: false,
            marker,
            guard: ProcessGuard(child, pid),
            next_id: 0,
        })
    }
    /// 直近の stderr が、再開先のセッションが無いという Claude Code の終了理由か。
    /// プロセスが終わった直後の stderr は少し遅れて届くため、短く待つ。
    pub async fn resume_target_missing(&mut self) -> bool {
        for _ in 0..20 {
            if self.stderr_task.is_finished() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let tail = self.stderr.lock().expect("stderr tail");
        String::from_utf8_lossy(&tail).contains("No conversation found with session ID")
    }
    pub async fn send(&mut self, value: Value) -> Result<(), RuntimeError> {
        let bytes = Self::encode(&value)?;
        self.send_encoded(&bytes).await
    }
    /// 書く前に決まる失敗 (直列化できない・大きすぎる) を先に確かめる。書き込みの失敗とは別に扱える。
    pub fn encode(value: &Value) -> Result<Vec<u8>, RuntimeError> {
        let mut bytes = serde_json::to_vec(value)?;
        if bytes.len() > MAX_LINE_BYTES {
            return Err(RuntimeError::ProtocolError("message too large".into()));
        }
        bytes.push(b'\n');
        Ok(bytes)
    }
    pub async fn send_encoded(&mut self, bytes: &[u8]) -> Result<(), RuntimeError> {
        let written = async {
            self.stdin.write_all(bytes).await?;
            self.stdin.flush().await
        };
        written.await.map_err(|error| match error.kind() {
            // 子が読まずに終わった。起動の失敗 (I/O の失敗) と混ざらないように、読む側で終了を見つけたときと
            // 同じ失敗にする。
            std::io::ErrorKind::BrokenPipe => {
                RuntimeError::ProcessFailed("process exited unexpectedly".into())
            }
            _ => error.into(),
        })
    }
    /// 次の JSON 1 行を読む。**cancel safe**: `select!` で他の枝に負けて捨てられても、読みかけの行は
    /// `partial` に残り、次の `read` が続きから読む。
    pub async fn read(&mut self) -> Result<Value, RuntimeError> {
        let line = match self.ahead.pop_front() {
            Some(line) => {
                let line = line?;
                self.ahead_bytes -= line.len();
                line
            }
            None => match self.next_line().await? {
                Some(line) => line,
                None => return Err(self.exit_error().await),
            },
        };
        Self::parse(&line)
    }

    /// 次の 1 行を `read` より先に覗く。呼び出し側は、使い切るか `keep` で `read` に回す。
    /// 出力が閉じた・読めない・取っておく量の上限に届いたときは `None` で、失敗は後の `read` が今までどおり返す。
    /// cancel safe。
    pub async fn read_ahead(&mut self) -> Option<(Value, Vec<u8>)> {
        if self.ahead_bytes >= MAX_AHEAD_BYTES {
            return None;
        }
        match self.next_line().await {
            Ok(Some(line)) => match Self::parse(&line) {
                Ok(value) => Some((value, line)),
                Err(_) => {
                    self.keep(line);
                    None
                }
            },
            // 閉じたことは、後の `read` がもう一度読んで見つける (stderr の後始末は 1 回だけにする)。
            Ok(None) => None,
            Err(error) => {
                self.ahead.push_back(Err(error));
                None
            }
        }
    }

    /// `read_ahead` で覗いた行を、読んだ順のまま後の `read` に回す。
    pub fn keep(&mut self, line: Vec<u8>) {
        self.ahead_bytes += line.len();
        self.ahead.push_back(Ok(line));
    }

    fn parse(line: &[u8]) -> Result<Value, RuntimeError> {
        let value: Value = serde_json::from_slice(line)?;
        if !value.is_object() {
            return Err(RuntimeError::ProtocolError("expected object".into()));
        }
        Ok(value)
    }

    /// 次の 1 行のバイト列。出力が閉じていれば `None`。cancel safe (`fill_buf` と `consume` の間に
    /// `await` が無い)。
    async fn next_line(&mut self) -> Result<Option<Vec<u8>>, RuntimeError> {
        loop {
            let buf = self.stdout.fill_buf().await?;
            if buf.is_empty() {
                return Ok(None);
            }
            let n = buf
                .iter()
                .position(|b| *b == b'\n')
                .map_or(buf.len(), |i| i + 1);
            if self.partial.len() + n > MAX_LINE_BYTES {
                return Err(RuntimeError::ProtocolError(
                    "the conversation history with attachments is too large to resume".into(),
                ));
            }
            let complete = buf[n - 1] == b'\n';
            self.partial.extend_from_slice(&buf[..n]);
            self.stdout.consume(n);
            if complete {
                return Ok(Some(std::mem::take(&mut self.partial)));
            }
        }
    }

    /// 出力が閉じた理由。stderr から分類する。
    async fn exit_error(&mut self) -> RuntimeError {
        // stdout が閉じても stderr の EOF は遅れることがある。待機は有界にする。
        let _ = tokio::time::timeout(std::time::Duration::from_millis(200), &mut self.stderr_task)
            .await;
        let tail = self.stderr.lock().expect("stderr tail");
        let context = crate::redact::redact(&String::from_utf8_lossy(&tail), &self.secrets);
        tracing::warn!(stderr = %context, "process exited unexpectedly");
        let classified = RuntimeError::classify_provider(&json!({"message":context}));
        if matches!(
            classified,
            RuntimeError::RateLimited { .. } | RuntimeError::CreditsExhausted { .. }
        ) {
            return classified;
        }
        RuntimeError::ProcessFailed("process exited unexpectedly".into())
    }
    pub async fn read_rpc(&mut self) -> Result<Value, RuntimeError> {
        let value = self.read().await?;
        if value.get("jsonrpc").is_some_and(|v| v != "2.0") {
            return Err(RuntimeError::ProtocolError(
                "invalid JSON-RPC version".into(),
            ));
        }
        Ok(value)
    }
    pub async fn start(&mut self, method: &str, params: Value) -> Result<u64, RuntimeError> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        Ok(id)
    }
    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, RuntimeError> {
        let id = self.start(method, params).await?;
        loop {
            let v = self.read_rpc().await?;
            if v["id"] == id {
                return response(&v);
            }
            if v.get("id").is_some() && v.get("method").is_some() {
                self.send(json!({"jsonrpc":"2.0","id":v["id"],"error":{"code":-32601,"message":"Method not found"}})).await?;
            }
        }
    }
    pub async fn close(&mut self) {
        if std::mem::replace(&mut self.closed, true) {
            return;
        }
        crate::isolation::teardown(&mut self.guard.0).await;
        if let Some(id) = self.marker.clone()
            && tokio::task::spawn_blocking(move || kill_marked(CLI_ID_ENV, &id))
                .await
                .is_ok()
        {
            self.marker = None;
        }
        self.stderr_task.abort();
    }
}
pub(super) fn response(v: &Value) -> Result<Value, RuntimeError> {
    if v.get("error").is_some() && v.get("result").is_some() {
        return Err(RuntimeError::ProtocolError("ambiguous RPC response".into()));
    }
    if let Some(e) = v.get("error") {
        let classified = RuntimeError::classify_provider(e);
        if matches!(
            classified,
            RuntimeError::RateLimited { .. }
                | RuntimeError::CreditsExhausted { .. }
                | RuntimeError::AuthenticationFailed
        ) {
            return Err(classified);
        }
        return Err(match e["code"].as_i64() {
            Some(-32000) => RuntimeError::AuthenticationFailed,
            Some(-32601) => RuntimeError::ProtocolError("method unavailable".into()),
            _ => RuntimeError::ProviderError("RPC rejected".into()),
        });
    }
    v.get("result")
        .cloned()
        .ok_or_else(|| RuntimeError::ProtocolError("missing RPC result".into()))
}

impl Drop for JsonProcess {
    fn drop(&mut self) {
        self.stderr_task.abort();
        // `close` を通らずに捨てられた (取消など)。印は CLI 自身にも付いているので、`guard` より先でもよい。
        // Host の終了でも済ませられるよう、ここで終わるまで待つ。
        if let Some(id) = self.marker.take() {
            kill_marked(CLI_ID_ENV, &id);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[tokio::test]
    async fn drains_stderr_beyond_pipe_capacity_and_redacts_tail() {
        let mut command = crate::isolation::command(
            "sh",
            &[
                "-c".into(),
                "head -c 100000 /dev/zero >&2; printf 'END secret-value sk-ant-token' >&2".into(),
            ],
            None,
        );
        command.env("TEST_API_KEY", "secret-value");
        let mut process = JsonProcess::spawn(command).unwrap();
        let error = tokio::time::timeout(std::time::Duration::from_secs(5), process.read())
            .await
            .unwrap()
            .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("process exited unexpectedly"));
        assert!(!message.contains("secret-value"));
        assert!(process.stderr.lock().unwrap().len() <= 4096);
        process.close().await;
    }
    /// `read` を途中で捨てても、読みかけの行は失われない。
    #[tokio::test]
    async fn a_cancelled_read_keeps_the_partial_line() {
        let command = crate::isolation::command(
            "sh",
            &[
                "-c".into(),
                r#"printf '{"a":'; sleep 0.4; printf '1}\n{"b":2}\n'; sleep 5"#.into(),
            ],
            None,
        );
        let mut process = JsonProcess::spawn(command).unwrap();
        for _ in 0..3 {
            let lost =
                tokio::time::timeout(std::time::Duration::from_millis(80), process.read()).await;
            assert!(lost.is_err(), "the line is not complete yet");
        }
        let first = tokio::time::timeout(std::time::Duration::from_secs(3), process.read())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first, json!({"a":1}));
        let second = process.read().await.unwrap();
        assert_eq!(second, json!({"b":2}));
        process.close().await;
    }
    fn sh(script: &str) -> JsonProcess {
        JsonProcess::spawn(crate::isolation::command(
            "sh",
            &["-c".into(), script.into()],
            None,
        ))
        .unwrap()
    }
    #[tokio::test]
    async fn writing_to_a_process_that_exited_reports_the_exit() {
        let mut process = sh("exit 1");
        // 終わる前の書き込みは成功するので、失敗するまで書く。
        let error = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Err(error) = process.send(json!({})).await {
                    break error;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert!(
            matches!(&error, RuntimeError::ProcessFailed(message) if message == "process exited unexpectedly"),
            "{error:?}"
        );
        process.close().await;
    }
    /// 読みを途中で捨てても、UTF-8 の文字の途中で切れた行が壊れない。
    #[tokio::test]
    async fn a_cancelled_read_keeps_a_split_utf8_character() {
        let mut process = sh(r#"printf '{"a":"\343'; sleep 0.4; printf '\201\202"}\n'; sleep 5"#);
        for _ in 0..3 {
            let lost =
                tokio::time::timeout(std::time::Duration::from_millis(80), process.read()).await;
            assert!(lost.is_err());
        }
        let value = tokio::time::timeout(std::time::Duration::from_secs(3), process.read())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(value, json!({"a":"あ"}));
        process.close().await;
    }
    /// 改行の無い長すぎる行は、読みかけのまま積み上がらず、上限で失敗する。
    #[tokio::test]
    async fn a_line_over_the_limit_fails_instead_of_growing() {
        let mut process = sh("head -c 70000000 /dev/zero | tr '\\000' a; sleep 5");
        let error = tokio::time::timeout(std::time::Duration::from_secs(20), process.read())
            .await
            .unwrap()
            .unwrap_err();
        assert!(matches!(error, RuntimeError::ProtocolError(_)), "{error:?}");
        process.close().await;
    }
    /// 読みかけの行を残したまま EOF になったら、壊れた行を返さず、終了として失敗する。
    #[tokio::test]
    async fn eof_in_the_middle_of_a_line_is_a_process_failure() {
        let mut process = sh(r#"printf '{"a":'"#);
        let error = tokio::time::timeout(std::time::Duration::from_secs(5), process.read())
            .await
            .unwrap()
            .unwrap_err();
        assert!(matches!(error, RuntimeError::ProcessFailed(_)), "{error:?}");
        process.close().await;
    }
    /// CLI とは別のセッションで動くプロセスを残す `sh`。残したプロセスの pid を最初の行で返す。
    #[cfg(target_os = "linux")]
    async fn leaves_a_detached_process(marked: bool) -> (JsonProcess, u32) {
        let mut command = crate::isolation::command(
            "sh",
            &[
                "-c".into(),
                r#"setsid sh -c 'echo "{\"pid\":$$}"; exec sleep 25 >/dev/null 2>&1' & sleep 25"#
                    .into(),
            ],
            None,
        );
        if marked {
            command.env(CLI_ID_ENV, uuid::Uuid::new_v4().simple().to_string());
        }
        let mut process = JsonProcess::spawn(command).unwrap();
        let line = tokio::time::timeout(std::time::Duration::from_secs(5), process.read())
            .await
            .unwrap()
            .unwrap();
        (
            process,
            u32::try_from(line["pid"].as_u64().unwrap()).unwrap(),
        )
    }
    /// 動いているか (回収待ちの zombie は、終わったものとして扱う)。
    #[cfg(target_os = "linux")]
    fn running(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .is_ok_and(|stat| !stat.rsplit_once(") ").unwrap().1.starts_with('Z'))
    }
    #[cfg(target_os = "linux")]
    async fn stopped(pid: u32) -> bool {
        for _ in 0..100 {
            if !running(pid) {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        false
    }
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn closing_stops_marked_processes_outside_the_group() {
        let (mut process, pid) = leaves_a_detached_process(true).await;
        let (mut other, other_pid) = leaves_a_detached_process(true).await;
        process.close().await;
        assert!(stopped(pid).await, "the detached process was left running");
        // 別の CLI のものには触らない。
        assert!(running(other_pid));
        other.close().await;
        assert!(stopped(other_pid).await);
    }
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn dropping_without_close_stops_marked_processes_too() {
        let (process, pid) = leaves_a_detached_process(true).await;
        drop(process);
        assert!(stopped(pid).await, "the detached process was left running");
    }
    /// 印の無い CLI (Claude 以外) の、グループの外のプロセスは今までどおり止めない。
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_unmarked_process_outside_the_group_is_left_alone() {
        let (mut process, pid) = leaves_a_detached_process(false).await;
        process.close().await;
        assert!(running(pid));
        // SAFETY: この試験が起動した、上で生きていると確かめたプロセス。
        unsafe { libc::kill(i32::try_from(pid).unwrap(), libc::SIGKILL) };
    }
    #[test]
    fn rpc_limit_is_retryable() {
        assert!(matches!(
            response(&json!({"error":{"code":429,"message":"RESOURCE_EXHAUSTED"}})),
            Err(RuntimeError::RateLimited { .. })
        ));
    }
}

/// 書き込み直後の実行ファイルは、並行して fork した別プロセスが書き込みの fd を
/// exec まで持ち続ける間 ETXTBSY で起動できない。短く待って数回だけ試し直す。
fn spawn_retrying_busy(
    command: &mut tokio::process::Command,
) -> std::io::Result<tokio::process::Child> {
    let mut attempt = 0u64;
    loop {
        match command.spawn() {
            Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 5 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(10 * attempt));
            }
            other => return other,
        }
    }
}
