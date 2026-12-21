//! Child でバックグラウンドのコマンドを動かすフレーム (v2.6 の 3d)。
//!
//! 1 本のコマンドが 1 つの stream を持つ。Host が `command_start` を送ると、Child は検査して起動し、次を返す。
//!
//! - `command_status` (`state: "started"`): 起動できた。続けて動いている間、
//! - `command_output`: stdout と stderr を 1 本にした出力の断片 (base64)。何度でも。
//! - `command_exit`: 終わり。**終端**。
//! - `command_error`: 起動できなかった、または Child 側の都合で続けられない。**終端**。
//!
//! 止めるのは Host の `command_cancel` (同じ stream)。Child はプロセスツリーごと止め、**その後の frame は返さない**
//! (Child の多重化は取消のあとの出力を捨てる)。Host は取消を送った時点で、自分で終わりの状態を決める。
//!
//! 版の取り決めは hello の機能名 (`FEATURE`)。広告しない Child には `command_start` を送らない。
//! 知らない kind は、どちらの側も黙って読み捨てる (他の frame と同じ)。
//!
//! 出力は Child 側で伏せない。伏せは Host の既存の経路 (`Redactor`) で行う。

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

/// Child がコマンドを動かせることを示す hello の機能名。
///
/// これを広告した Child にだけ `command_start` を送る。広告しない Child の turn には `start_command` を出さない。
pub const FEATURE: &str = "commands/1";

pub const START: &str = "command_start";
pub const STATUS: &str = "command_status";
pub const OUTPUT: &str = "command_output";
pub const EXIT: &str = "command_exit";
pub const ERROR: &str = "command_error";
pub const CANCEL: &str = "command_cancel";

/// 出力の 1 断片の生バイト数の上限。base64 にしても通常レコード (1 MiB) に十分収まる。
pub const OUTPUT_CHUNK_BYTES: usize = 32 * 1024;

/// 命令の長さの上限 (バイト)。Host の `start_command` と同じ。
pub const MAX_COMMAND_BYTES: usize = 32 * 1024;

/// Child が出力を送り切った後も、最後の部分だけは取っておく大きさ (バイト)。`output_limit_bytes` を超えた分は
/// この大きさの末尾だけが終わりに送られ、間は `dropped_bytes` に数える。
pub const OUTPUT_TAIL_KEEP_BYTES: usize = 256 * 1024;

/// `command_start` (Host → Child)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartRequest {
    /// Host の台帳の ID。Child は印として使うだけで、意味は持たない。
    pub command_id: String,
    pub command: String,
    /// その会話の turn の作業フォルダ (Child の上の絶対パス)。Child は自分の policy の `workspace_roots` の内側か確かめる。
    pub root: String,
    /// `root` の内側の cwd。相対なら `root` から。省略なら `root`。`..`・symlink・junction で `root` を出るなら Child が断る。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// 時間の上限 (秒)。Child は超えたら止めて `timeout` を返す。
    pub timeout_seconds: u64,
    /// Host が保存する出力の上限 (バイト)。Child は、これを超える分を送らずに末尾だけ取っておく。
    pub output_limit_bytes: u64,
}

/// `command_status` の状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// プロセスを起動した。
    Started,
}

/// `command_status` (Child → Host)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub state: State,
    /// Child が実際に使う cwd (実パス)。
    pub cwd: String,
    /// 使ったシェル (`sh` / `powershell`)。
    pub shell: String,
}

/// `command_output` (Child → Host)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Output {
    /// 生バイトの標準 base64。
    pub data: String,
}

impl Output {
    pub fn new(bytes: &[u8]) -> Self {
        Self {
            data: STANDARD.encode(bytes),
        }
    }

    /// 生バイトへ戻す。長さは `OUTPUT_CHUNK_BYTES` までに限る。
    pub fn decode(&self) -> Option<Vec<u8>> {
        // 復号の前に長さで弾き、巨大な文字列から大きな確保をしない。
        if self.data.len() > OUTPUT_CHUNK_BYTES.div_ceil(3) * 4 {
            return None;
        }
        STANDARD
            .decode(&self.data)
            .ok()
            .filter(|bytes| bytes.len() <= OUTPUT_CHUNK_BYTES)
    }
}

/// `command_exit` の終わり方。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitStatus {
    /// 自分で終わった (終了コードは 0 とは限らない)。
    Exited,
    /// Child が時間の上限で止めた。
    Timeout,
    /// 終わり方を確かめられなかった。
    Lost,
}

/// `command_exit` (Child → Host)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exit {
    pub status: ExitStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Unix で、シグナルで終わったときの番号。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    /// 上限のために送らなかった出力のバイト数 (0 なら欠けなし)。
    #[serde(default)]
    pub dropped_bytes: u64,
    /// 利用者に見せる理由 (`lost` で、Child の都合で止めたとき。Host は出力の末尾に添える)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `command_error` (Child → Host)。メッセージはそのまま利用者と agent に見える。コマンドの中身や環境は載せない。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Error {
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn start_round_trips_and_omits_an_absent_cwd() {
        let request = StartRequest {
            command_id: "cmd_0123456789abcdef".into(),
            command: "cargo test".into(),
            root: "/work".into(),
            cwd: None,
            timeout_seconds: 3600,
            output_limit_bytes: 8 * 1024 * 1024,
        };
        let value = serde_json::to_value(&request).unwrap();
        assert!(value.get("cwd").is_none());
        assert_eq!(
            serde_json::from_value::<StartRequest>(value).unwrap(),
            request
        );
        let with_cwd = StartRequest {
            cwd: Some("sub".into()),
            ..request
        };
        let value = serde_json::to_value(&with_cwd).unwrap();
        assert_eq!(value["cwd"], "sub");
        assert_eq!(
            serde_json::from_value::<StartRequest>(value).unwrap(),
            with_cwd
        );
    }

    #[test]
    fn output_carries_arbitrary_bytes_and_rejects_oversize_or_bad_base64() {
        let bytes: Vec<u8> = (0..=255).collect();
        assert_eq!(Output::new(&bytes).decode().unwrap(), bytes);
        let full = vec![7u8; OUTPUT_CHUNK_BYTES];
        assert_eq!(Output::new(&full).decode().unwrap(), full);
        assert!(
            Output::new(&vec![7u8; OUTPUT_CHUNK_BYTES + 1])
                .decode()
                .is_none()
        );
        assert!(
            Output {
                data: "not base64!".into()
            }
            .decode()
            .is_none()
        );
        assert!(
            Output {
                data: "A".repeat(OUTPUT_CHUNK_BYTES * 2)
            }
            .decode()
            .is_none()
        );
    }

    #[test]
    fn status_and_exit_use_the_wire_names_and_tolerate_missing_fields() {
        let status = Status {
            state: State::Started,
            cwd: "/work".into(),
            shell: "sh".into(),
        };
        assert_eq!(
            serde_json::to_value(&status).unwrap(),
            json!({"state":"started","cwd":"/work","shell":"sh"})
        );
        for (wire, status) in [
            ("exited", ExitStatus::Exited),
            ("timeout", ExitStatus::Timeout),
            ("lost", ExitStatus::Lost),
        ] {
            let exit: Exit = serde_json::from_value(json!({"status": wire})).unwrap();
            assert_eq!(exit.status, status);
            assert_eq!(
                (exit.exit_code, exit.signal, exit.dropped_bytes),
                (None, None, 0)
            );
        }
        let exit = Exit {
            status: ExitStatus::Exited,
            exit_code: Some(2),
            signal: None,
            dropped_bytes: 9,
            reason: None,
        };
        assert_eq!(
            serde_json::to_value(&exit).unwrap(),
            json!({"status":"exited","exit_code":2,"dropped_bytes":9})
        );
        // 理由は Child が止めたときだけ載り、無ければ項目ごと無い (古い Host も読める)。
        let stopped = Exit {
            status: ExitStatus::Lost,
            exit_code: None,
            signal: None,
            dropped_bytes: 0,
            reason: Some("The Child's policy is being applied".into()),
        };
        assert_eq!(
            serde_json::to_value(&stopped).unwrap(),
            json!({"status":"lost","dropped_bytes":0,"reason":"The Child's policy is being applied"})
        );
        // 知らない終わり方は読めない (Host はそれを `lost` として扱う)。
        assert!(serde_json::from_value::<Exit>(json!({"status": "vanished"})).is_err());
    }

    #[test]
    fn frames_fit_the_ordinary_record_limit() {
        let chunk = Output::new(&vec![0xff; OUTPUT_CHUNK_BYTES]);
        let payload = serde_json::to_value(&chunk).unwrap();
        crate::encode_frame(5, OUTPUT, &payload).unwrap();
        let start = StartRequest {
            command_id: "cmd_0123456789abcdef".into(),
            command: "x".repeat(MAX_COMMAND_BYTES),
            root: "/work".into(),
            cwd: Some("sub".into()),
            timeout_seconds: 60,
            output_limit_bytes: 1,
        };
        crate::encode_frame(5, START, &serde_json::to_value(&start).unwrap()).unwrap();
    }
}
