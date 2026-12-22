//! デスクトップアプリからの直接渡し。同じ機械の利用者のファイルを、Host を通さずに Child が受け取る。
//!
//! 流れ: Host が `file_expect` で空の受け口 `<受け取り場>/<id>.expect/` を作らせる。アプリが中の
//! [`INCOMING`] にファイルを置く (アプリは Child と通信しない)。Host が `file_adopt` を送り、Child が大きさと
//! sha256 を確かめて、分割送信で受けたものと同じ `<受け取り場>/<id>/<name>` に出す。失敗の形は
//! [`Failure`](crate::file_transfer::Failure)。
//!
//! 送る側 (Host) が守ること:
//! - [`FEATURE`] を広告し、[`file_transfer`](crate::file_transfer) の `FEATURE` と `REMOVE_FEATURE` もある
//!   接続にだけ送る。要求は 1 件ずつ別の stream で送る。
//! - 1 つの id の `file_expect` と `file_adopt` は、同じ証明書の Child に送る (接続は替わっていてよい)。
//! - `file_adopt` の `size` は `file_expect` と同じ値にする。画面が数えた大きさと sha256 は、Child が確かめて
//!   `file_adopt_result` を返すまで信用しない。
//! - 応答を待っている間に、同じ id の `file_remove` を送らない。先にその stream を取り消す
//!   (`file_expect_cancel` / `file_adopt_cancel`) か、応答を受け取る。
//! - 失敗・取り消し・期限切れでやめるときは `file_remove` を送る。`file_adopt` の応答を失ったら、Child は
//!   受け取り終えていることがあるので、同じく `file_remove` を送る (`file_adopt` は送り直さない)。
//! - `file_adopt` は 1 回で終わる。Child が処理に入ると、成否によらず受け口と予約は無くなる。送り直してよいのは、
//!   処理に入る前の断り (`unavailable`) だけ。分割送信に切り替えるときも、先に `file_remove` を送る。
//! - Child が再起動すると予約は失われ、その後の `file_adopt` は失敗する。
//!
//! 受ける側 (Child) が守ること:
//! - [`FEATURE`] は、利用者がファイルの受け取りを許しているときだけ広告する。
//! - `file_expect`: `<id>.expect/` を空で作る (Unix は 0700)。大きさの上限・同時数・受け取り場の合計は
//!   `file_put` と同じに数え、`size` を予約する。同じ id のものがあれば `exists`。
//! - `file_adopt`: `<id>.expect/` の [`INCOMING`] を link を辿らずに開き、通常のファイルであること・大きさ・
//!   sha256 を確かめてから `<id>/<name>` に出し、`.expect` を消す。確かめた後に中身が変わらないようにする
//!   (開いた handle で照合し、出した後の実体が同じであることを確かめる)。`.expect` が無ければ失敗で返す。
//! - `file_expect_cancel` / `file_adopt_cancel`: 進行中の処理をやめる。途中のものは公開しない。
//! - `file_remove`: `<id>/` と `<id>.expect/` の両方を消す。取り消した直後の `file_adopt` が残っていれば、
//!   止めてから消す。無くても成功にする。
//! - 10 分使われない `.expect` は掃除で消す (複写中で更新時刻が進んでいるものは消さない)。

use serde::{Deserialize, Serialize};

/// `file_expect` と `file_adopt` に応答できることを示す hello の機能名。
pub const FEATURE: &str = "file-adopt/1";

pub const EXPECT: &str = "file_expect";
pub const EXPECT_RESULT: &str = "file_expect_result";
pub const EXPECT_ERROR: &str = "file_expect_error";
pub const EXPECT_CANCEL: &str = "file_expect_cancel";
pub const ADOPT: &str = "file_adopt";
pub const ADOPT_RESULT: &str = "file_adopt_result";
pub const ADOPT_ERROR: &str = "file_adopt_error";
pub const ADOPT_CANCEL: &str = "file_adopt_cancel";

/// 受け口のフォルダ名の後ろ (`<id>.expect`)。アプリと Child が使う。
pub const EXPECT_SUFFIX: &str = ".expect";
/// 受け口の中の、アプリが複写するファイルの名前。
pub const INCOMING: &str = "incoming";

/// `file_expect` の payload。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpectRequest {
    /// ハイフン付き小文字の uuid。
    pub id: String,
    /// `kotoyose_domain::safe_file_name` を通した後の名前。
    pub name: String,
    pub size: u64,
}

/// `file_expect_result` の payload。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpectResult {
    pub id: String,
}

/// `file_adopt` の payload。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdoptRequest {
    pub id: String,
    pub name: String,
    pub size: u64,
    /// ファイル全体の SHA-256 (小文字 16 進 64 文字)。
    pub sha256: String,
}

/// `file_adopt_result` の payload。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdoptResult {
    pub id: String,
    /// Child の上の絶対パス。
    pub path: String,
}
