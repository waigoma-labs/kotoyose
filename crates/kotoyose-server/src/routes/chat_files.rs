//! 添付ファイルを turn に組み込む: 渡してよいかの判定、本文に足すブロック、会話との結び付き、
//! agent に見せるフォルダ。upload と置き場は `crate::files`。

use super::{chat_combo::ComboRun, chat_turn::TurnOrigin};
use crate::{
    ADMIN_OWNER,
    child_hub::ChildFeature,
    error::AppError,
    files::{child_of, same_computer},
    state::AppState,
};
use axum::http::StatusCode;
use futures_util::StreamExt;
use kotoyose_domain::TurnEvent;
use kotoyose_domain::{ConfigV2, Connection, Driver, FileRefusal, Placement, files_allowed};
use kotoyose_protocol::{
    ChatCompletionRequest, ChatMessage, ContentPart, MessageContent,
    file_transfer::{self, TurnFiles},
};
use kotoyose_runtime::{FileDirs, TurnStream};
use kotoyose_storage::{FileRecord, FileState, HOST_MACHINE};
use serde_json::Value;
use std::sync::{Arc, Mutex};

/// 1 回の送信に付けられる数。
pub(crate) const MAX_ATTACHED: usize = 10;
/// 1 turn に見せるフォルダの数。まとめて送るキューの添付もこの数まで。
pub(crate) const MAX_SHOWN: usize = 32;
/// 委譲の親を辿る段数の上限。
const MAX_LINEAGE: usize = 8;

/// 添付を付けられない理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileProblem {
    Invalid,
    TooMany,
    TooManyQueued,
    Gone,
    NotReady,
    OtherMachine,
    ChildOffline,
    ChildOutdated,
    /// 会話にこの Child のファイルがあり (本文にパスが残る)、この接続には読ませられない。
    ChildHistory(FileRefusal),
    MixedMachines,
    QueuedWithoutConsent,
    Refused(FileRefusal),
}

impl FileProblem {
    const ALL: [Self; 15] = [
        Self::Invalid,
        Self::TooMany,
        Self::TooManyQueued,
        Self::Gone,
        Self::NotReady,
        Self::OtherMachine,
        Self::ChildOffline,
        Self::ChildOutdated,
        Self::ChildHistory(FileRefusal::ConsentNeeded),
        Self::ChildHistory(FileRefusal::ConsentUnavailable),
        Self::MixedMachines,
        Self::QueuedWithoutConsent,
        Self::Refused(FileRefusal::NoFileTools),
        Self::Refused(FileRefusal::ConsentNeeded),
        Self::Refused(FileRefusal::ConsentUnavailable),
    ];

    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Invalid => "files must be a list of attached file ids",
            Self::TooMany => "At most 10 files can be attached to one message.",
            Self::TooManyQueued => "At most 32 files can be queued in a conversation.",
            Self::Gone => "An attached file is no longer available. Attach it again.",
            Self::NotReady => {
                "An attached file has not finished uploading. Wait for it, then send again."
            }
            Self::OtherMachine => {
                "An attached file is on a different machine than this model runs on. Attach it again."
            }
            Self::ChildOffline => {
                "The Child that has the attached files is offline. Reconnect it, then send again."
            }
            Self::ChildOutdated => "Update the Child app to use attached files.",
            Self::ChildHistory(FileRefusal::ConsentNeeded) => {
                "This conversation has files on this Child. Allow sharing the attached files with this model, or choose a model that does not train on data."
            }
            Self::ChildHistory(_) => {
                "This conversation has files on this Child, so this model cannot continue it. Choose a model that does not train on data."
            }
            Self::MixedMachines => {
                "This model runs on more than one machine, so files cannot be attached. Choose another model."
            }
            Self::QueuedWithoutConsent => {
                "A queued message with files was added without folder sharing for this model. Delete it and add it again with folder sharing allowed."
            }
            Self::Refused(refusal) => refusal.message(),
        }
    }

    /// 応答の文が添付の理由なら、その固定の文。キューの送信が、理由を利用者へ伝えるために使う。
    pub(crate) fn message_of(detail: &str) -> Option<&'static str> {
        Self::ALL
            .into_iter()
            .map(Self::message)
            .find(|message| *message == detail)
    }
}

impl From<FileProblem> for AppError {
    fn from(problem: FileProblem) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, problem.message())
    }
}

/// この turn に添付したファイル。
#[derive(Debug, Clone)]
pub(crate) struct Attached {
    pub record: FileRecord,
    /// ファイルを置いた機械の上の実パス。
    pub path: String,
}

/// 本文の `files` を、重複の無い id の並びにする。
pub(crate) fn parse_ids(value: Option<Value>) -> Result<Vec<String>, FileProblem> {
    let values = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(values)) => values,
        Some(_) => return Err(FileProblem::Invalid),
    };
    let mut ids: Vec<String> = Vec::with_capacity(values.len());
    for value in values {
        let Value::String(id) = value else {
            return Err(FileProblem::Invalid);
        };
        if uuid::Uuid::parse_str(&id).is_err() {
            return Err(FileProblem::Invalid);
        }
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

/// この turn の利用者が、学習されうる接続へファイルを渡すと同意したか。委譲の依頼には同意が無い。
///
/// Child の turn の同意はファイルを渡してよいかだけに使うので、キューの送信は作業フォルダが無くても、積んだ
/// ときの place に結び付けた同意を使う (`TurnOrigin::Queued`)。
pub(crate) fn consent(origin: &TurnOrigin, body: &ChatCompletionRequest, on_child: bool) -> bool {
    if on_child && let TurnOrigin::Queued { child_consent, .. } = origin {
        return *child_consent;
    }
    !origin.is_child()
        && body
            .selection
            .as_ref()
            .is_some_and(|selection| selection.allow_training_workspace)
}

/// この行がいま使えるなら、ファイルのある機械の上のパス。
pub(crate) async fn usable_on(state: &AppState, record: &FileRecord) -> Option<String> {
    match child_of(&record.machine) {
        Some(child) => state.files.child_copy(&state.sessions, record, child).await,
        None => state.files.usable(&state.sessions, record).await,
    }
}

/// 会話 (`conversations`) で送ったファイルがこの Child に残っていれば、読ませられない接続を断る。本文に
/// パスが残っていて、Child の agent は後の turn でも読める。`openai` はファイルを読めないので断らない。
pub(crate) async fn check_history<'a>(
    state: &AppState,
    owner: &str,
    child: &str,
    connections: impl IntoIterator<Item = &'a Connection>,
    consent: bool,
    conversations: &[&str],
) -> Result<(), AppError> {
    if owner != ADMIN_OWNER {
        return Ok(());
    }
    let Some(refusal) = connections
        .into_iter()
        .filter(|connection| connection.driver != Driver::Openai)
        .find_map(|connection| files_allowed(connection, consent).err())
    else {
        return Ok(());
    };
    for conversation in conversations {
        for record in state.sessions.sent_files(conversation).await? {
            if record.owner == owner
                // 身元は照合しない。登録し直した同じ機械には、受け取った分と本文の path が残る。
                && state
                    .files
                    .sent_copy(&state.sessions, &record, child)
                    .await
                    .is_some()
            {
                return Err(FileProblem::ChildHistory(refusal).into());
            }
        }
    }
    Ok(())
}

/// 場所の turn が動く機械 (`files.machine` と同じ書き方)。
pub(crate) fn machine(placement: &Placement) -> String {
    match placement {
        Placement::Child(child) => format!("child:{child}"),
        Placement::Local | Placement::Isolated => HOST_MACHINE.to_owned(),
    }
}

/// 候補の alias がすべて同じ機械で動くなら、その機械。
pub(crate) fn single_machine(config: &ConfigV2, names: &[String]) -> Option<String> {
    let mut machines = names
        .iter()
        .map(|name| config.aliases.get(name).map(|alias| machine(&alias.place)));
    let first = machines.next()??;
    machines
        .all(|other| other.as_ref() == Some(&first))
        .then_some(first)
}

/// 全候補 (pool・combo) がファイルを読めて、ファイルのある機械で動くことを確かめる。
/// 1 つでも通らなければ断る (候補が切り替わると読めなくなるため)。
pub(crate) async fn check(
    state: &AppState,
    config: &ConfigV2,
    names: &[String],
    combo: Option<&ComboRun>,
    owner: &str,
    consent: bool,
    ids: &[String],
) -> Result<Vec<Attached>, AppError> {
    let target = single_machine(config, names).ok_or(FileProblem::MixedMachines)?;
    for connection in connections(config, names, combo)? {
        files_allowed(connection, consent).map_err(FileProblem::Refused)?;
    }
    // ファイルを知らない Child は指定を読み飛ばすので、送らない。
    if let Some(child) = child_of(&target) {
        match state
            .child_hub
            .child_feature(child, file_transfer::REMOVE_FEATURE)
        {
            ChildFeature::Offline => return Err(FileProblem::ChildOffline.into()),
            ChildFeature::Unsupported => return Err(FileProblem::ChildOutdated.into()),
            ChildFeature::Supported => {}
        }
    }
    let mut files = Vec::with_capacity(ids.len());
    for id in ids {
        let record = state
            .sessions
            .get_file(owner, id)
            .await?
            .ok_or(FileProblem::Gone)?;
        match record.state {
            FileState::Ready => {}
            FileState::Failed => return Err(FileProblem::Gone.into()),
            FileState::Receiving | FileState::Delivering => {
                return Err(FileProblem::NotReady.into());
            }
        }
        if record.machine != target {
            return Err(FileProblem::OtherMachine.into());
        }
        let path = usable_on(state, &record).await.ok_or(FileProblem::Gone)?;
        files.push(Attached { record, path });
    }
    Ok(files)
}

/// 会話で送ったファイルのうち、いまも使えるものがあるか。画面が Child の同意と注意書きを出すかを決める。
pub(crate) async fn has_files(state: &AppState, conversation: &str) -> Result<bool, AppError> {
    for record in state.sessions.sent_files(conversation).await? {
        if record.owner != ADMIN_OWNER {
            continue;
        }
        // Child の分は `check_history` と同じ基準にする。違うと、同意の欄を出さずに送りを断ることになる。
        let found = match child_of(&record.machine) {
            Some(child) => state.files.sent_copy(&state.sessions, &record, child).await,
            None => state.files.usable(&state.sessions, &record).await,
        };
        if found.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 候補ごとの接続。
pub(crate) fn connections<'a>(
    config: &'a ConfigV2,
    names: &[String],
    combo: Option<&ComboRun>,
) -> Result<Vec<&'a Connection>, AppError> {
    names
        .iter()
        .map(|name| {
            combo
                .and_then(|run| run.targets.get(name))
                .map(|target| &target.connection)
                .or_else(|| config.aliases.get(name).map(|alias| &alias.connection))
                .and_then(|connection| config.connections.get(connection))
                .ok_or_else(|| AppError::new(StatusCode::NOT_FOUND, "model not found"))
        })
        .collect()
}

/// 1 ファイル分のブロック。今のテキスト添付と同じ形にして、札・タイトル・キューの分離をそのまま使う。
fn block(file: &Attached) -> String {
    let record = &file.record;
    // 名前は受け取りで正規化済みで、`"` や `<` を含まない。
    let mut lines = vec![
        format!("<attached_file name=\"{}\">", record.name),
        "This file was saved on the machine that runs this turn. Its contents are not included here; read it from disk.".to_owned(),
        format!("id: {}", record.id),
        format!("path: {}", file.path),
        format!("machine: {}", machine_label(&record.machine)),
        format!("size: {} bytes", record.size),
    ];
    if let Some(sha256) = &record.sha256 {
        lines.push(format!("sha256: {sha256}"));
    }
    lines.extend([
        "When you produce a file the user should download, link it as a Markdown file:// URL of its absolute path (percent-encode spaces).".to_owned(),
        "</attached_file>".to_owned(),
    ]);
    lines.join("\n")
}

fn machine_label(machine: &str) -> String {
    match machine.strip_prefix("child:") {
        Some(child) => format!("child \"{child}\""),
        None => machine.to_owned(),
    }
}

/// 本文の先頭へブロックを足す。画面と同じ「添付、空行、本文」の並びにする。
pub(crate) fn prepend_content(content: &mut MessageContent, files: &[Attached]) {
    if files.is_empty() {
        return;
    }
    let blocks = files.iter().map(block).collect::<Vec<_>>().join("\n\n");
    let join = |text: &str| {
        if text.is_empty() {
            blocks.clone()
        } else {
            format!("{blocks}\n\n{text}")
        }
    };
    match content {
        MessageContent::Text(text) => *text = join(text),
        // 本文の編集は最初のテキストの先頭を添付とみなすので、別の部品にせず繋げる。
        MessageContent::Parts(parts) => {
            let first = parts.iter_mut().find_map(|part| match part {
                ContentPart::Text { text } => Some(text),
                ContentPart::ImageUrl { .. } => None,
            });
            match first {
                Some(text) => *text = join(text),
                None => parts.insert(0, ContentPart::Text { text: join("") }),
            }
        }
    }
}

/// 最後の user メッセージの先頭へブロックを足す。
pub(crate) fn prepend(messages: &mut Vec<ChatMessage>, files: &[Attached]) {
    if files.is_empty() {
        return;
    }
    if let Some(message) = messages.iter_mut().rfind(|message| message.role == "user") {
        prepend_content(&mut message.content, files);
        return;
    }
    let mut content = MessageContent::Text(String::new());
    prepend_content(&mut content, files);
    messages.push(ChatMessage {
        role: "user".into(),
        content,
    });
}

/// この要求が会話に付けた結び付き。turn が始まらず会話も無いままなら、外す (`undo`)。途中で打ち切られた
/// 場合は、落とすときに外す。
#[derive(Default)]
pub(crate) struct Links {
    added: Mutex<Vec<Added>>,
}

struct Added {
    state: Arc<AppState>,
    conversation: String,
    ids: Vec<String>,
}

impl Links {
    /// 結び付ける前に呼ぶ。`ids` のうち、まだ結び付いていないものだけを覚える (前からあるものは外さない)。
    pub(crate) async fn note(
        &self,
        state: &Arc<AppState>,
        conversation: &str,
        mut ids: Vec<String>,
    ) -> Result<(), AppError> {
        if ids.is_empty() {
            return Ok(());
        }
        let existing = state.sessions.conversation_files(conversation).await?;
        ids.retain(|id| !existing.iter().any(|file| file.id == *id));
        if !ids.is_empty() {
            self.added.lock().unwrap().push(Added {
                state: state.clone(),
                conversation: conversation.to_owned(),
                ids,
            });
        }
        Ok(())
    }

    /// turn が始まった。結び付きを残す。
    pub(crate) fn keep(&self) {
        self.added.lock().unwrap().clear();
    }

    /// 始まらなかった。会話が実在しなければ、覚えた結び付きを外す。
    pub(crate) async fn undo(&self) {
        let added = std::mem::take(&mut *self.added.lock().unwrap());
        unlink(added).await;
    }
}

impl Drop for Links {
    fn drop(&mut self) {
        let added = std::mem::take(self.added.get_mut().unwrap());
        if !added.is_empty() {
            tokio::spawn(unlink(added));
        }
    }
}

async fn unlink(added: Vec<Added>) {
    for added in added {
        if let Err(error) = added
            .state
            .sessions
            .unlink_absent_conversation(&added.conversation, &added.ids)
            .await
        {
            // 残った結び付きは、ファイルの期限で消える。
            tracing::warn!(%error, "removing the links of a turn that did not start failed");
        }
    }
}

/// 添付を会話に結び付ける。結び付いたファイルは他の操作で消えないので、そのあとで実体を確かめ直す。
pub(crate) async fn link(
    state: &Arc<AppState>,
    conversation: &str,
    files: &[Attached],
    links: &Links,
) -> Result<(), AppError> {
    let ids = files.iter().map(|file| file.record.id.clone()).collect();
    links.note(state, conversation, ids).await?;
    let now = chrono::Utc::now();
    for file in files {
        if !state
            .sessions
            .link_file(conversation, &file.record.id, now)
            .await?
            || usable_on(state, &file.record).await.is_none()
        {
            return Err(FileProblem::Gone.into());
        }
    }
    Ok(())
}

/// この turn に見せる候補の行: この turn に付けたものを先頭に、会話 (委譲の子は、親を辿った元の会話まで) で
/// 送ったものを新しい順に。
async fn candidates_for(
    state: &AppState,
    owner: &str,
    conversation: &str,
    origin: &TurnOrigin,
    attached: &[Attached],
) -> Result<Vec<FileRecord>, AppError> {
    // この turn に付けたものは、結び付ける前でも先頭に入れる。
    let mut records: Vec<FileRecord> = attached.iter().map(|file| file.record.clone()).collect();
    // 積んだだけで送っていないファイルは見せない (同意していない文のファイルが、後の同意で渡るため)。
    records.extend(state.sessions.sent_files(conversation).await?);
    // 子の会話を続けた turn がさらに委譲すると孫になるので、親の親も辿る。
    let mut seen = vec![conversation.to_owned()];
    let mut parent = origin
        .delegated_from()
        .map(|from| from.parent_conversation_key.clone());
    while let Some(key) = parent.take() {
        if seen.len() > MAX_LINEAGE || seen.contains(&key) {
            break;
        }
        records.extend(state.sessions.sent_files(&key).await?);
        parent = state.sessions.delegation_parent(owner, &key).await?;
        seen.push(key);
    }
    let mut ids = std::collections::HashSet::new();
    records.retain(|record| record.owner == owner && ids.insert(record.id.clone()));
    Ok(records)
}

/// Host の turn の agent に見せるフォルダ。実体のある Host のファイルを `MAX_SHOWN` 件まで。渡してよい接続かは
/// 呼び出し側が判定する。
pub(crate) async fn shown(
    state: &AppState,
    owner: &str,
    conversation: &str,
    origin: &TurnOrigin,
    attached: &[Attached],
) -> Result<FileDirs, AppError> {
    // ファイルを持てるのは管理者だけ。同じ会話キーを使う API キーの turn には見せない。
    if owner != ADMIN_OWNER {
        return Ok(FileDirs::default());
    }
    let mut ids: Vec<String> = Vec::new();
    let mut dirs = Vec::new();
    for record in candidates_for(state, owner, conversation, origin, attached).await? {
        if dirs.len() >= MAX_SHOWN {
            break;
        }
        let Some(path) = state.files.usable(&state.sessions, &record).await else {
            continue;
        };
        if let Some(dir) = std::path::Path::new(&path).parent() {
            dirs.push(dir.to_owned());
            ids.push(record.id);
        }
    }
    if dirs.is_empty() {
        return Ok(FileDirs::default());
    }
    let Some(root) = state.files.root_path(&state.sessions).await else {
        return Ok(FileDirs::default());
    };
    state.sessions.touch_files(&ids, chrono::Utc::now()).await?;
    Ok(FileDirs { root, dirs })
}

/// Child の turn に載せる id。`files` はこの turn に付けたもの、`earlier_files` はその Child にある前のもの。
/// 合計 `MAX_SHOWN` 件まで。渡してよい接続かは呼び出し側が判定する。
///
/// id を載せるときは、照合した相手の身元も返す。turn の開始要求はその身元の接続にだけ送ること。
pub(crate) async fn shown_on_child(
    state: &AppState,
    owner: &str,
    conversation: &str,
    origin: &TurnOrigin,
    attached: &[Attached],
    child: &str,
) -> Result<(TurnFiles, Option<String>), AppError> {
    if owner != ADMIN_OWNER {
        return Ok(Default::default());
    }
    // この 1 回の接続で、付けたものと前のものの両方を照合する。
    let Some(link) = state.child_hub.child_link(child) else {
        if attached.is_empty() {
            return Ok(Default::default());
        }
        return Err(FileProblem::ChildOffline.into());
    };
    if !attached
        .iter()
        .all(|file| same_computer(&link, &file.record.identity))
    {
        return Err(FileProblem::Gone.into());
    }
    let files: Vec<String> = attached.iter().map(|file| file.record.id.clone()).collect();
    let mut earlier_files = Vec::new();
    for record in candidates_for(state, owner, conversation, origin, attached).await? {
        if files.len() + earlier_files.len() >= MAX_SHOWN {
            break;
        }
        if !files.contains(&record.id)
            && same_computer(&link, &record.identity)
            && state
                .files
                .sent_copy(&state.sessions, &record, child)
                .await
                .is_some()
        {
            earlier_files.push(record.id);
        }
    }
    let ids: Vec<String> = files.iter().chain(&earlier_files).cloned().collect();
    if ids.is_empty() {
        return Ok(Default::default());
    }
    state.sessions.touch_files(&ids, chrono::Utc::now()).await?;
    let turn = TurnFiles {
        files,
        earlier_files,
    };
    Ok((turn, Some(link.identity)))
}

/// Child が、付けたファイルを失くしていたときの文 (child-app の `file_receive.rs` と同じ文)。要求の形には
/// 理由の語が無いので、文で見分ける。
const CHILD_LOST_FILE: &str = "An attached file is no longer on this computer. Attach it again.";

/// 付けたファイルが Child に無くて始まらなかった turn は、利用者に付け直しを案内する。どれが無いかは
/// 分からないので、付けた行をすべて失くした扱いにする。
pub(crate) fn watch_lost(
    stream: TurnStream,
    state: Arc<AppState>,
    child: String,
    files: Vec<String>,
) -> TurnStream {
    if files.is_empty() {
        return stream;
    }
    let lost = Arc::new((state, child, files));
    Box::pin(stream.then(move |event| {
        let lost = lost.clone();
        async move {
            let TurnEvent::Error {
                code,
                message,
                retryable,
            } = event
            else {
                return event;
            };
            if message != CHILD_LOST_FILE {
                return TurnEvent::Error {
                    code,
                    message,
                    retryable,
                };
            }
            let (state, child, files) = &*lost;
            for id in files {
                if let Err(error) = state.sessions.file_lost(id).await {
                    tracing::warn!(%error, "recording a file lost by a Child failed");
                }
            }
            TurnEvent::Error {
                code: "attached_file_lost".into(),
                message: format!("{child} no longer has an attached file. Attach it again."),
                retryable: false,
            }
        }
    }))
}

#[cfg(test)]
#[path = "chat_files_tests.rs"]
mod tests;
