//! Host と Child の取り込みで、照合と完了行の保存をまとめる。
use super::{AppError, AppState, is_own};
use kotoyose_runtime::redact::Redactor;
use kotoyose_storage::{
    SessionImport,
    importer::{self, launcher::Origin},
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const MAX_ROWS: usize = 64;
const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Counts {
    pub imported: usize,
    pub duplicates: usize,
    pub skipped_own: usize,
    /// 取り込んだ turn のうち、ツールが始めたセッションのもの。
    pub by_tool: usize,
    /// 正しい時刻で取り込み直すために取り除いた旧パーサの行数。
    pub replaced: usize,
}

pub(crate) struct ImportWriter<'a> {
    state: &'a AppState,
    source: String,
    child: Option<Redactor>,
    own: HashMap<String, bool>,
    backfilled: HashSet<String>,
    updates: Vec<(String, Value)>,
    swept: HashSet<String>,
    pending: Vec<SessionImport>,
    bytes: usize,
    pub counts: Counts,
}

impl<'a> ImportWriter<'a> {
    pub(crate) fn new(state: &'a AppState, child: Option<&str>) -> Self {
        Self {
            state,
            source: child.map_or_else(|| "import".into(), |name| format!("child:{name}")),
            child: child.map(|_| Redactor::default()),
            own: HashMap::new(),
            backfilled: HashSet::new(),
            updates: Vec::new(),
            swept: HashSet::new(),
            pending: Vec::new(),
            bytes: 0,
            counts: Counts::default(),
        }
    }

    fn redact(&self, text: &mut String) {
        match &self.child {
            Some(redactor) => redactor.redact_string(text),
            None => importer::redact_in_place(text),
        }
    }

    /// 分類のない過去の行だけを更新する。旧キーで重複したときはそのキーだけが対象。
    fn schedule_backfill(&mut self, row: &SessionImport, matched: Option<&str>) {
        let keys = match matched {
            Some(key) => [Some(key), None],
            None => [Some(row.key.as_str()), row.legacy_key()],
        };
        for key in keys.into_iter().flatten() {
            if !self.backfilled.contains(key)
                && let Some(fields) = row.fields()
            {
                self.backfilled.insert(key.to_owned());
                self.updates.push((key.to_owned(), fields));
            }
        }
    }

    pub(crate) async fn push(
        &mut self,
        mut row: SessionImport,
        sweep_epoch: bool,
    ) -> Result<(), AppError> {
        if row.origin() == Origin::Own {
            self.counts.skipped_own += 1;
            self.flush().await?;
            self.schedule_backfill(&row, None);
            return Ok(());
        }
        // Cursor の旧パーサが書いた epoch 行は、完全な収集で正しい日時が来たときだけ置き換える。
        if sweep_epoch
            && row.turn.received_at != chrono::DateTime::UNIX_EPOCH
            && !self.swept.contains(&row.key)
        {
            self.flush().await?;
            let deleted = self
                .state
                .sessions
                .delete_epoch_import_rows(&row.key, &self.source)
                .await?;
            self.counts.replaced += usize::try_from(deleted).unwrap_or(0);
            self.swept.insert(row.key.clone());
        }
        self.redact(&mut row.turn.prompt);
        let size = row.turn.prompt.len() + row.turn.response.len();
        if self.pending.len() >= MAX_ROWS || self.bytes + size > MAX_TEXT_BYTES {
            self.flush().await?;
        }
        self.bytes += size;
        self.pending.push(row);
        Ok(())
    }

    pub(crate) async fn flush(&mut self) -> Result<(), AppError> {
        if self.pending.is_empty() && self.updates.is_empty() {
            return Ok(());
        }
        let batch = std::mem::take(&mut self.pending);
        self.bytes = 0;
        let matches = self.state.sessions.import_matches(&batch).await?;
        let mut accepted: Vec<SessionImport> = Vec::with_capacity(batch.len());
        for (mut row, stored) in batch.into_iter().zip(matches) {
            // 同じ収集結果に再送が含まれることがある。未保存の行も照合する。
            let earlier = accepted.iter().find(|prev| {
                prev.turn.received_at == row.turn.received_at
                    && (prev.key == row.key || Some(prev.key.as_str()) == row.legacy_key())
                    && prev.turn.prompt == row.turn.prompt
            });
            if let Some(key) = earlier.map(|r| r.key.as_str()).or(stored.as_deref()) {
                self.counts.duplicates += 1;
                self.schedule_backfill(&row, Some(key));
                continue;
            }
            if self.child.is_none()
                && is_own(self.state, &mut self.own, &row.turn.session_id).await?
            {
                self.counts.skipped_own += 1;
                continue;
            }
            self.redact(&mut row.turn.response);
            if let Some(title) = &mut row.turn.session_title {
                self.redact(title);
            }
            self.schedule_backfill(&row, None);
            self.counts.by_tool += usize::from(row.origin() == Origin::Tool);
            accepted.push(row);
        }
        let count = accepted.len();
        self.state
            .sessions
            .record_imports(&self.source, accepted)
            .await?;
        // 同じバッチ内で後から起動元が分かったときも、先に届いた行へ分類を書き足す。
        for (key, fields) in self.updates.drain(..) {
            self.state
                .sessions
                .backfill_import_origin(&key, &self.source, &fields)
                .await?;
        }
        self.counts.imported += count;
        Ok(())
    }
}
