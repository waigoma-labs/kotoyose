//! 直接渡し (`kotoyose_protocol::file_adopt`) の受け付け。作るときに Child に受け口を頼み、`complete` で
//! 確かめを頼む状態にする。`file_adopt` を送るのは `deliver` の task。
//!
//! Host が持つのは名前・大きさ・sha256・パスだけで、実体は持たない。大きさと sha256 は画面が送った値なので、
//! Child が確かめて受け取るまで行は `ready` にならない。

use super::{FileInbox, Started, UploadError, failed};
use crate::child_hub::ChildLink;
use axum::http::StatusCode;
use chrono::Utc;
use kotoyose_protocol::file_adopt as wire;
use kotoyose_storage::{FileRecord, FileState, SessionRepository};
use serde::Deserialize;
use serde_json::json;
use std::time::{Duration, Instant};

/// 受け口を作るだけなので短く待つ。画面は応答を待っている。
const EXPECT_TIMEOUT: Duration = Duration::from_secs(10);

/// 直接渡しの行の `complete` の本文。
#[derive(Deserialize)]
pub(crate) struct Declared {
    size: u64,
    sha256: String,
}

impl FileInbox {
    /// `link` の Child に受け口を作らせて、直接渡しの行を作る。受け口を作れなければ行を残さず `None`
    /// (呼び出し側は Host 経由の受け取りにする)。`link` は添付できることを確かめた接続。
    pub(crate) async fn begin_direct(
        &self,
        sessions: &SessionRepository,
        owner: &str,
        name: &str,
        size: u64,
        link: &ChildLink,
    ) -> Result<Option<Started>, UploadError> {
        let Some(hub) = self.deliveries.hub() else {
            return Ok(None);
        };
        self.check_size(size)?;
        let root = self.root(sessions).await?;
        let id = uuid::Uuid::new_v4().to_string();
        let name = kotoyose_domain::safe_file_name(name);
        let now = Utc::now();
        let row = FileRecord {
            id: id.clone(),
            owner: owner.to_owned(),
            name: name.clone(),
            size: i64::try_from(size).unwrap_or(i64::MAX),
            sha256: None,
            state: FileState::Receiving,
            machine: format!("child:{}", link.name),
            identity: link.identity.clone(),
            direct: true,
            inbox: root.id().to_owned(),
            path: None,
            created_at: now,
            last_used_at: now,
        };
        // 行を作る前に一覧へ載せる。掃除が受け取り中のものを消さないようにするため。
        self.directs
            .lock()
            .unwrap()
            .insert(id.clone(), Instant::now());
        // Host の実体が無いので、合計の上限には当たらない。
        if let Err(error) = sessions
            .insert_file(&row, self.limits.max_total_bytes)
            .await
        {
            self.directs.lock().unwrap().remove(&id);
            return Err(error.into());
        }
        let request = wire::ExpectRequest {
            id: id.clone(),
            name: name.clone(),
            size,
        };
        let reply = hub
            .request_control_on(
                link,
                wire::EXPECT,
                json!(request),
                self.deliveries.reply_timeout(EXPECT_TIMEOUT),
                wire::EXPECT_CANCEL,
            )
            .await;
        let expected = matches!(&reply, Ok((kind, payload)) if kind == wire::EXPECT_RESULT
            && payload["id"] == json!(id));
        if !expected {
            tracing::warn!(
                child = link.name,
                ?reply,
                "a Child could not expect a file; receiving it on the Host instead"
            );
            // 行を消し、作られていたかもしれない受け口も消す。
            self.discard(sessions, owner, &id, root.id()).await;
            return Ok(None);
        }
        Ok(Some(Started { id, name }))
    }

    /// 直接渡しの行なら返す。
    pub(crate) async fn direct_row(
        &self,
        sessions: &SessionRepository,
        owner: &str,
        id: &str,
    ) -> Result<Option<FileRecord>, UploadError> {
        Ok(self
            .row(sessions, owner, id)
            .await?
            .filter(|row| row.direct))
    }

    /// 直接渡しの行の `complete`。受け取り中なら `Delivering` にする。戻り値は [`FileInbox::complete`] と同じ。
    pub(crate) async fn complete_direct(
        &self,
        sessions: &SessionRepository,
        row: &FileRecord,
        declared: Option<Declared>,
    ) -> Result<(String, FileState, bool), UploadError> {
        let mut first = false;
        if row.state == FileState::Receiving {
            let invalid = |detail: &str| failed(StatusCode::UNPROCESSABLE_ENTITY, detail);
            let Some(Declared { size, sha256 }) = declared else {
                return Err(invalid("size and sha256 are required."));
            };
            if i64::try_from(size) != Ok(row.size) {
                return Err(invalid("The size does not match this upload."));
            }
            let hex = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
            if sha256.len() != 64 || !sha256.bytes().all(hex) {
                return Err(invalid("sha256 must be 64 lowercase hex digits."));
            }
            first = sessions.adopt_file(&row.id, &sha256, Utc::now()).await?;
            self.directs.lock().unwrap().remove(&row.id);
        }
        let (sha256, state) = self.completed(sessions, &row.owner, &row.id).await?;
        Ok((sha256, state, first))
    }
}
