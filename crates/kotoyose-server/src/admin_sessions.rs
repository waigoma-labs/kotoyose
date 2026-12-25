//! 管理ログインのセッション。本番の起動はファイルに残し、Host を再起動しても切れないようにする。
//!
//! ファイルには生のセッション ID を書かない。行の鍵は `HMAC-SHA256(管理トークン, 用途の固定文字列 + ID)`
//! なので、ファイルを読まれても Cookie は作れず、トークンを変えると以前のセッションは一致しなくなる。
//! ログには ID・トークン・鍵を出さない。

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};

use axum::http::StatusCode;
use axum::response::Response;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use crate::auth::json_error;

const IDLE: ChronoDuration = ChronoDuration::hours(12);
const ABSOLUTE: ChronoDuration = ChronoDuration::days(7);
/// ログイン画面で `Keep me signed in` を選んだ端末の期限。ホーム画面に置いた Chat は毎日は開かれず、
/// 通知から開いたときに切れていると、承認に答えられない。
const REMEMBERED_IDLE: ChronoDuration = ChronoDuration::days(30);
const REMEMBERED_ABSOLUTE: ChronoDuration = ChronoDuration::days(90);
/// これより先の時刻を持つ行は捨てる。時計が少し戻った分は許す。
const CLOCK_SKEW: ChronoDuration = ChronoDuration::minutes(5);
/// 最終利用時刻だけの変化は、前の書き込みからこの時間がたつまで書かない。
/// そのため再起動の直後は、無操作の期限が最大でこの分だけ早く来る。
const TOUCH_INTERVAL: ChronoDuration = ChronoDuration::minutes(5);
const MAX_SESSIONS: usize = 256;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const FILE_VERSION: u32 = 1;
const KEY_CONTEXT: &[u8] = b"kotoyose-admin-session-v1\0";

type Clock = Box<dyn Fn() -> DateTime<Utc> + Send + Sync>;

#[derive(Clone, Serialize, Deserialize)]
struct AdminSession {
    user: String,
    created_at: DateTime<Utc>,
    last_seen_at: DateTime<Utc>,
    /// 前の版のファイルには無い。前の版は読み飛ばし、短い期限で扱う。
    #[serde(default)]
    remembered: bool,
}

impl AdminSession {
    fn limits(&self) -> (ChronoDuration, ChronoDuration) {
        if self.remembered {
            (REMEMBERED_IDLE, REMEMBERED_ABSOLUTE)
        } else {
            (IDLE, ABSOLUTE)
        }
    }
}

/// Cookie の Max-Age (秒)。セッションの絶対期限と同じ。
pub(crate) fn cookie_max_age(remembered: bool) -> i64 {
    if remembered {
        REMEMBERED_ABSOLUTE.num_seconds()
    } else {
        ABSOLUTE.num_seconds()
    }
}

#[derive(Serialize, Deserialize)]
struct StoredSession {
    key: String,
    #[serde(flatten)]
    session: AdminSession,
}

#[derive(Serialize, Deserialize)]
struct StoredFile {
    version: u32,
    sessions: Vec<StoredSession>,
}

struct SessionFile {
    path: PathBuf,
    key: hmac::Key,
    /// 書き込みを 1 本に並べ、最後に書こうとした時刻を持つ。取る順は、これが先で `sessions` が後。
    /// 中身の写しはこのロックを持ってから取るので、古い内容が後から上書きすることはない。
    written_at: Mutex<Option<DateTime<Utc>>>,
}

/// 32 バイトのランダム ID を持つ管理セッション。`default` はメモリだけに持つ。
pub struct AdminSessionStore {
    /// 鍵は、ファイルを使うときは ID の HMAC、メモリだけのときは ID。
    sessions: Mutex<HashMap<String, AdminSession>>,
    file: Option<SessionFile>,
    clock: Clock,
}

impl Default for AdminSessionStore {
    fn default() -> Self {
        Self {
            sessions: Mutex::default(),
            file: None,
            clock: Box::new(Utc::now),
        }
    }
}

/// `KOTOYOSE_ADMIN_SESSIONS_PATH` を優先し、既定は他の Host 状態と同じ `~/.local/share/kotoyose` の下。
pub(crate) fn default_path() -> PathBuf {
    std::env::var_os("KOTOYOSE_ADMIN_SESSIONS_PATH")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                .join(".local/share/kotoyose/admin-sessions.json")
        })
}

impl AdminSessionStore {
    /// `path` のセッションを読み込み、以後の変化を書き戻す。読めないときは空で始める。
    pub(crate) fn persistent(token: &str, path: PathBuf) -> Self {
        Self::open(token, path, Box::new(Utc::now))
    }

    fn open(token: &str, path: PathBuf, clock: Clock) -> Self {
        let mut sessions = load(&path);
        prune(&mut sessions, clock(), MAX_SESSIONS);
        Self {
            sessions: Mutex::new(sessions),
            file: Some(SessionFile {
                path,
                key: hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes()),
                written_at: Mutex::new(None),
            }),
            clock,
        }
    }

    /// セッション ID と失効時刻。ID はこの戻り値のときだけ平文で渡す。
    /// ファイルへ書けなくてもログインは成功させる。
    pub fn create(
        &self,
        user: &str,
        remembered: bool,
    ) -> Result<(String, DateTime<Utc>), Box<Response>> {
        let mut bytes = [0u8; 32];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| internal("session entropy failed"))?;
        let id = URL_SAFE_NO_PAD.encode(bytes);
        let now = (self.clock)();
        let session = AdminSession {
            user: user.to_owned(),
            created_at: now,
            last_seen_at: now,
            remembered,
        };
        let expires = expires_at(&session);
        {
            let mut sessions = self.lock()?;
            prune(&mut sessions, now, MAX_SESSIONS - 1);
            sessions.insert(self.key_of(&id), session);
        }
        if let Err(error) = self.save() {
            tracing::warn!(%error, "admin session was not saved; it will not survive a restart");
        }
        Ok((id, expires))
    }

    /// 有効ならユーザーと失効時刻を返す。期限切れは削除する。
    pub fn verify(&self, id: &str) -> Result<Option<(String, DateTime<Utc>)>, Box<Response>> {
        let key = self.key_of(id);
        let now = (self.clock)();
        let found = {
            let mut sessions = self.lock()?;
            if sessions
                .get(&key)
                .is_some_and(|session| !usable(session, now))
            {
                sessions.remove(&key);
            }
            sessions.get_mut(&key).map(|session| {
                session.last_seen_at = now;
                (session.user.clone(), expires_at(session))
            })
        };
        if found.is_some() {
            self.save_touch(now);
        }
        Ok(found)
    }

    /// メモリから消してから書く。書けなくてもメモリからは消えたままにする。
    pub fn delete(&self, id: &str) -> Result<bool, Box<Response>> {
        let removed = self.lock()?.remove(&self.key_of(id)).is_some();
        if removed && let Err(error) = self.save() {
            tracing::warn!(
                %error,
                "admin logout was not saved; the session may come back after a restart"
            );
        }
        Ok(removed)
    }

    fn lock(&self) -> Result<MutexGuard<'_, HashMap<String, AdminSession>>, Box<Response>> {
        self.sessions
            .lock()
            .map_err(|_| internal("session store locked"))
    }

    fn key_of(&self, id: &str) -> String {
        let Some(file) = &self.file else {
            return id.to_owned();
        };
        let mut context = hmac::Context::with_key(&file.key);
        context.update(KEY_CONTEXT);
        context.update(id.as_bytes());
        hex::encode(context.sign())
    }

    /// 作成と削除の書き込み。先行する書き込みを待ってから、その時点の内容を書く。
    fn save(&self) -> std::io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let mut written_at = file
            .written_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.write(file, &mut written_at)
    }

    /// 最終利用時刻の書き込み。間隔が空いていないか、別の書き込み中なら何もしない。
    fn save_touch(&self, now: DateTime<Utc>) {
        let Some(file) = &self.file else {
            return;
        };
        let mut written_at = match file.written_at.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        if written_at.is_some_and(|last| (now - last).abs() < TOUCH_INTERVAL) {
            return;
        }
        if let Err(error) = self.write(file, &mut written_at) {
            tracing::warn!(%error, "admin session activity was not saved");
        }
    }

    fn write(
        &self,
        file: &SessionFile,
        written_at: &mut Option<DateTime<Utc>>,
    ) -> std::io::Result<()> {
        let now = (self.clock)();
        // 失敗しても時刻は進め、利用のたびに書き直して warn を繰り返さないようにする。
        *written_at = Some(now);
        let rows = {
            let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            prune(&mut sessions, now, MAX_SESSIONS);
            sessions
                .iter()
                .map(|(key, session)| StoredSession {
                    key: key.clone(),
                    session: session.clone(),
                })
                .collect()
        };
        let bytes = serde_json::to_vec(&StoredFile {
            version: FILE_VERSION,
            sessions: rows,
        })?;
        match std::fs::symlink_metadata(&file.path) {
            Ok(meta) if !meta.is_file() => {
                return Err(std::io::Error::other("path is not a regular file"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        if let Some(parent) = file.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::child_registry::atomic_write(&file.path, &bytes)
            .map_err(|error| std::io::Error::other(error.root_cause().to_string()))
    }
}

/// symlink や通常ファイル以外は読まない (FIFO を開くと起動が止まる)。
fn load(path: &Path) -> HashMap<String, AdminSession> {
    let discard = |reason: String| {
        tracing::warn!(
            path = %path.display(),
            %reason,
            "admin session file ignored; starting with no sessions"
        );
        HashMap::new()
    };
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => return discard("not a regular file".into()),
        Ok(meta) if meta.len() > MAX_FILE_BYTES => return discard("file too large".into()),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return HashMap::new(),
        Err(error) => return discard(error.to_string()),
    }
    let mut bytes = Vec::new();
    if let Err(error) =
        std::fs::File::open(path).and_then(|file| file.take(MAX_FILE_BYTES).read_to_end(&mut bytes))
    {
        return discard(error.to_string());
    }
    let stored: StoredFile = match serde_json::from_slice(&bytes) {
        Ok(stored) => stored,
        // serde の文面は値を含むことがあるので、位置だけを出す。
        Err(error) => {
            return discard(format!(
                "invalid JSON at line {} column {}",
                error.line(),
                error.column()
            ));
        }
    };
    if stored.version != FILE_VERSION {
        return discard("unknown version".into());
    }
    stored
        .sessions
        .into_iter()
        .map(|row| (row.key, row.session))
        .collect()
}

/// 使えない行を捨て、`limit` を超える分は最後に使ったのが古い順に捨てる。
fn prune(sessions: &mut HashMap<String, AdminSession>, now: DateTime<Utc>, limit: usize) {
    sessions.retain(|_, session| usable(session, now));
    let excess = sessions.len().saturating_sub(limit);
    if excess == 0 {
        return;
    }
    let mut oldest: Vec<_> = sessions
        .iter()
        .map(|(key, session)| (session.last_seen_at, session.created_at, key.clone()))
        .collect();
    oldest.sort_unstable();
    for (_, _, key) in oldest.into_iter().take(excess) {
        sessions.remove(&key);
    }
}

fn expires_at(session: &AdminSession) -> DateTime<Utc> {
    let (idle, absolute) = session.limits();
    (session.last_seen_at + idle).min(session.created_at + absolute)
}

/// 期限内で、時刻が未来でない。ファイルの値は範囲外もあり得るので、足し算は `now` の側で行う。
fn usable(session: &AdminSession, now: DateTime<Utc>) -> bool {
    let latest = now + CLOCK_SKEW;
    let (idle, absolute) = session.limits();
    session.created_at <= latest
        && session.last_seen_at <= latest
        && session.created_at > now - absolute
        && session.last_seen_at > now - idle
}

fn internal(detail: &str) -> Box<Response> {
    Box::new(json_error(StatusCode::INTERNAL_SERVER_ERROR, detail))
}

#[cfg(test)]
#[path = "admin_sessions_tests.rs"]
mod tests;
