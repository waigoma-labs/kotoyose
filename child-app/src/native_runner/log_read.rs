//! Host からの記録の読み取り。利用者が設定 (`share_logs`) で許したときだけ応える。
use super::emit;
use crate::{frame::Frame, local_log, runner::Event, state::Policy};
use anyhow::{Context, Result, ensure};
use kotoyose_protocol::child_log::{MAX_BYTES, MAX_LINES, READ_RESULT, ReadRequest, ReadResult};
use std::path::Path;
use tokio::sync::mpsc;

pub(super) async fn run(
    sender: &mpsc::Sender<Event>,
    id: u32,
    home: &Path,
    policy: &Policy,
    payload: serde_json::Value,
) -> Result<()> {
    // hello に出さない Child へ古い広告のまま送られてきても、いまの設定で断る。
    ensure!(
        policy.allows_share_logs(),
        "sharing logs is turned off on this Child"
    );
    let request: ReadRequest =
        serde_json::from_value(payload).context("invalid log_read request")?;
    let home = home.to_owned();
    let (lines, more) = tokio::task::spawn_blocking(move || {
        local_log::shared(&home, request.log, request.lines.clamp(1, MAX_LINES))
    })
    .await
    .context("log task failed")?
    .map_err(|error| anyhow::anyhow!("the log could not be read: {}", error.kind()))?;
    let result = prepare(lines, more);
    emit(
        sender,
        Frame::new(id, READ_RESULT, serde_json::to_value(result)?),
    )
    .await
}

/// 伏せてから、大きさの上限まで新しい行を残す。
fn prepare(lines: Vec<String>, more: bool) -> ReadResult {
    // 複数行にまたがる値 (PEM など) も伏せられるよう、つないでから伏せる。
    let text = kotoyose_storage::importer::redact(&lines.join("\n"));
    let mut kept: Vec<String> = Vec::new();
    let mut left = MAX_BYTES;
    let mut truncated = more;
    if !text.is_empty() {
        for line in text.lines().rev() {
            if line.len() > left {
                truncated = true;
                if kept.is_empty() {
                    // 最後の 1 行だけで上限を超えるときは、その末尾を返す。
                    kept.push(line[line.ceil_char_boundary(line.len() - left)..].to_owned());
                }
                break;
            }
            left -= line.len();
            kept.push(line.to_owned());
        }
        kept.reverse();
    }
    ReadResult {
        lines: kept,
        truncated,
    }
}

#[cfg(test)]
#[path = "log_read_tests.rs"]
mod tests;
