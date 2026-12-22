//! Host から Child への添付ファイルの分割送信。
//!
//! 要求は 1 件ずつ別の stream で送り、応答を待ってから次を送る。転送は再開しない: 切断・失敗・取り消しで
//! Child は受け取り中の内容を消すので、送り直しは `offset` 0 から。転送全体をやめるときは `file_remove` を送る
//! (chunk の間には取り消す stream が無い)。
//!
//! 送る側が守ること:
//! - 1 つのファイルの chunk は、前の応答を受け取ってから送る。間が 120 秒空くと、Child は受け取りを捨てる。
//! - `last` の chunk は、Child が全体の照合と書き出しを終えてから応答するので、長い timeout で待つ。
//! - `last` の応答を失ったら、`offset` 0 から送り直す。`exists` が返ったら (受け取りは終わっていた)、
//!   `file_remove` を送ってから `offset` 0 で送り直す。
//! - 取り消しや失敗の直後は、Child が前の chunk をまだ書いていて `busy` を返すことがある。
//!   間を置いて送り直す。
//! - `file_put` の応答を待っている間に、同じ id の `file_remove` を送らない。先にその stream を取り消す
//!   (`file_put_cancel`) か、応答を受け取る。
//! - ファイルを送るのを全体としてやめるときは、`file_remove` を送る。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// `file_put` を受け付けることを示す hello の機能名。
///
/// これを広告した Child にだけ `file_put` を送る。Child は利用者が受け取りを許しているときだけ広告する。
pub const FEATURE: &str = "file-receive/1";

/// `file_remove` に応答できることを示す hello の機能名。
///
/// 受け取りを切った後も前に受け取ったファイルを片付けられるように、Child は常に広告する。
/// これがあって [`FEATURE`] が無い Child は受け取りを切っていて、両方とも無い Child は古い版。
pub const REMOVE_FEATURE: &str = "file-remove/1";

pub const PUT: &str = "file_put";
pub const PUT_RESULT: &str = "file_put_result";
pub const PUT_ERROR: &str = "file_put_error";
pub const PUT_CANCEL: &str = "file_put_cancel";
pub const REMOVE: &str = "file_remove";
pub const REMOVE_RESULT: &str = "file_remove_result";
pub const REMOVE_ERROR: &str = "file_remove_error";
pub const REMOVE_CANCEL: &str = "file_remove_cancel";

/// `file_chunk` に応答できる (Child のファイルを download させられる) ことを示す hello の機能名。
pub const DOWNLOAD_FEATURE: &str = "file-download/1";

pub const CHUNK: &str = "file_chunk";
pub const CHUNK_RESULT: &str = "file_chunk_result";
pub const CHUNK_ERROR: &str = "file_chunk_error";
pub const CHUNK_CANCEL: &str = "file_chunk_cancel";

/// 1 つの Child が同時に処理する download の数の上限。
pub const MAX_DOWNLOADS: usize = 2;

/// `file_chunk`: ファイルの `offset` から最大 `len` バイト (上限は [`CHUNK_BYTES`]) を読む。
///
/// Child は要求のたびに開き直して、roots と保護された場所を検査する。送る側は、応答の `size`・`mtime_ns`・
/// `identity` が最初の応答から変わったら中止する。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkRequest {
    pub path: String,
    pub roots: Vec<String>,
    pub offset: u64,
    pub len: u64,
}

/// `file_chunk_result`。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkResult {
    /// base64。`min(len, CHUNK_BYTES, size - offset)` バイト。
    pub data: String,
    pub size: u64,
    /// 更新時刻 (UNIX epoch からのナノ秒。取れない環境では 0)。
    pub mtime_ns: u64,
    /// 開いた実体の識別子 (volume と file の番号)。取れない環境では空。
    #[serde(default)]
    pub identity: String,
    /// 開いた実体のファイル名。
    pub name: String,
}

/// `file_chunk_error` の理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChunkFailureReason {
    OutsideRoots,
    NotFound,
    Invalid,
    /// 資格情報・Kotoyose の状態などの場所。
    Protected,
    TooLarge,
    /// 読んでいる間にファイルが変わった。
    Changed,
    /// この Child は今は受けられない。間を置けば通ることがある。
    Busy,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkFailure {
    pub reason: ChunkFailureReason,
    pub message: String,
}

/// `file_put` 1 件が運ぶ生バイト数の上限。base64 で約 683 KiB になり、通常レコード (1 MiB) に収まる。
pub const CHUNK_BYTES: usize = 512 * 1024;
/// Child が受け取る 1 ファイルの大きさの上限。
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Child の受け取り場の合計の上限 (受け取り中のものは、申告された大きさで数える)。
pub const MAX_TOTAL_BYTES: u64 = 10 * 1024 * 1024 * 1024;
/// 1 つの Child が同時に受け取るファイルの数の上限。
pub const MAX_TRANSFERS: usize = 2;

/// 1 つの turn で agent に見せるファイルの数の上限 (`files` と `earlier_files` の合計。同じ id は 1 つ)。
pub const MAX_TURN_FILES: usize = 32;

/// turn に付けたファイルが Child に無くて、turn を始められないときの error の文。
///
/// Host はこの文との完全一致で見分けて、付け直しを案内する。変えると、古い版の相手が見分けられなくなる。
pub const ATTACHED_FILE_GONE: &str =
    "An attached file is no longer on this computer. Attach it again.";

/// turn の開始要求に足す、agent に見せる受け取りファイルの id。パスは送らない (Child が自分の置き場から作る)。
///
/// Host は [`TurnFiles::add_to`] で `TurnStartRequest::extra` に足す。この項目を知らない Child は読み飛ばすので、
/// ファイルがあるときは、[`REMOVE_FEATURE`] を広告していない Child に turn を送らない。受け取りを切った Child
/// ([`FEATURE`] が無い) も、持っているファイルは見せる。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnFiles {
    /// この turn に付けたファイル。1 つでも Child に無ければ、turn は始まらずに失敗する。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// 同じ会話で前に送ったファイル。Child に残っているものだけを見せる。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier_files: Vec<String>,
}

impl TurnFiles {
    /// 開始要求の追加項目に足す。空の一覧は項目ごと付けない。
    pub fn add_to(&self, extra: &mut Map<String, Value>) {
        if let Ok(Value::Object(fields)) = serde_json::to_value(self) {
            extra.extend(fields);
        }
    }
}

/// `file_put` の payload。
///
/// `id`・`name`・`size`・`sha256` は、同じファイルのすべての chunk で同じ値にする。`name` は
/// `kotoyose_domain::safe_file_name` を通した後の形だけを Child が受け付ける。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutRequest {
    /// ハイフン付き小文字の uuid。
    pub id: String,
    pub name: String,
    pub size: u64,
    /// ファイル全体の SHA-256 (小文字 16 進 64 文字)。
    pub sha256: String,
    /// この chunk の先頭の位置。それまでに送った量と違えば、転送は失敗する。
    pub offset: u64,
    /// 生バイトの base64。
    pub data: String,
    /// この chunk でファイルが終わる (`offset + data の長さ == size`) ときだけ true。
    pub last: bool,
}

/// `file_put_result` の payload。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutResult {
    pub id: String,
    /// Child が受け取った量。
    pub received: u64,
    /// `last` の応答だけに付く、Child の上の絶対パス。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// `file_remove` の payload。受け取り中のものも、受け取り終えたものも消す。無くても成功にする。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveRequest {
    pub id: String,
}

/// `file_remove_result` の payload。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveResult {
    pub id: String,
}

/// 失敗の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureReason {
    /// この Child はファイルを受け取らない設定。
    Disabled,
    /// id・名前・大きさ・sha256・data の形がおかしい。
    InvalidRequest,
    /// 1 ファイルの上限を超える。
    TooLarge,
    /// 受け取り場の合計の上限を超える。
    Quota,
    /// 同時に受け取れる数を超えるか、同じ id の chunk を処理中。
    Busy,
    /// その id は受け取り終えている。上書きはしないので、先に `file_remove` を送る。
    Exists,
    /// `offset` がそれまでの量と違う。
    OffsetMismatch,
    /// 送られた量が `size` と合わない。
    SizeMismatch,
    /// 中身の SHA-256 が合わない。
    Sha256Mismatch,
    /// turn が使っているので消せない。
    InUse,
    /// 受け取り場を使えないか、書き込みに失敗した。
    Storage,
    /// Child がいまは処理できない (設定の適用中・更新待ち・混雑)。
    Unavailable,
    /// この版が知らない種類。
    #[serde(other)]
    Other,
}

/// `file_put_error` / `file_remove_error` の payload。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub reason: FailureReason,
    /// 画面に出せる英語の文。
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MAX_RECORD, encode_frame};
    use serde_json::json;

    #[test]
    fn a_full_chunk_fits_in_an_ordinary_record() {
        let request = PutRequest {
            id: "f".repeat(36),
            // 名前は 255 バイトまで。
            name: "あ".repeat(85),
            size: MAX_FILE_BYTES,
            sha256: "0".repeat(64),
            offset: MAX_FILE_BYTES,
            data: "A".repeat(CHUNK_BYTES.div_ceil(3) * 4),
            last: false,
        };
        let frame = encode_frame(1_000_000_000, PUT, &serde_json::to_value(request).unwrap());
        assert!(frame.unwrap().len() < MAX_RECORD);
    }

    #[test]
    fn turn_files_ride_on_the_start_request_and_are_optional() {
        let mut start: crate::TurnStartRequest =
            serde_json::from_value(json!({"alias":"a","prompt":{"text":"hi"}})).unwrap();
        TurnFiles::default().add_to(&mut start.extra);
        let old = serde_json::to_value(&start).unwrap();
        assert_eq!(old, json!({"alias":"a","prompt":{"text":"hi"}}));
        assert_eq!(TurnFiles::deserialize(&old).unwrap(), TurnFiles::default());
        let files = TurnFiles {
            files: vec!["x".into()],
            earlier_files: vec!["y".into()],
        };
        files.add_to(&mut start.extra);
        let new = serde_json::to_value(&start).unwrap();
        assert_eq!(new["files"], json!(["x"]));
        assert_eq!(new["earlier_files"], json!(["y"]));
        assert_eq!(TurnFiles::deserialize(&new).unwrap(), files);
    }

    #[test]
    fn reasons_use_fixed_words_and_an_unknown_one_still_parses() {
        assert_eq!(
            serde_json::to_value(Failure {
                reason: FailureReason::Sha256Mismatch,
                message: "no".into(),
            })
            .unwrap(),
            json!({"reason":"sha256_mismatch","message":"no"})
        );
        let failure: Failure =
            serde_json::from_value(json!({"reason":"something_new","message":"no"})).unwrap();
        assert_eq!(failure.reason, FailureReason::Other);
        let result: PutResult = serde_json::from_value(json!({"id":"a","received":3})).unwrap();
        assert_eq!(result.path, None);
    }
}
