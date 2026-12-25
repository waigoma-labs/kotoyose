use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};

use super::*;

/// 試験が進める時計。
#[derive(Clone)]
struct TestClock(Arc<Mutex<DateTime<Utc>>>);

impl TestClock {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(Utc::now())))
    }

    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }

    fn advance(&self, by: Duration) {
        *self.0.lock().unwrap() += by;
    }

    fn open(&self, token: &str, path: &Path) -> AdminSessionStore {
        let clock = self.clone();
        AdminSessionStore::open(token, path.to_owned(), Box::new(move || clock.now()))
    }
}

struct World {
    _dir: tempfile::TempDir,
    path: PathBuf,
    clock: TestClock,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            path: dir.path().join("state/admin-sessions.json"),
            _dir: dir,
            clock: TestClock::new(),
        }
    }

    fn open(&self) -> AdminSessionStore {
        self.clock.open("token", &self.path)
    }

    fn stored(&self) -> StoredFile {
        serde_json::from_slice(&std::fs::read(&self.path).unwrap()).unwrap()
    }

    fn write_rows(&self, rows: Vec<StoredSession>) {
        std::fs::create_dir_all(self.path.parent().unwrap()).unwrap();
        let file = StoredFile {
            version: FILE_VERSION,
            sessions: rows,
        };
        std::fs::write(&self.path, serde_json::to_vec(&file).unwrap()).unwrap();
    }
}

fn create(store: &AdminSessionStore) -> String {
    store.create("admin", false).map_err(|_| ()).unwrap().0
}

fn alive(store: &AdminSessionStore, id: &str) -> bool {
    store.verify(id).map_err(|_| ()).unwrap().is_some()
}

fn delete(store: &AdminSessionStore, id: &str) -> bool {
    store.delete(id).map_err(|_| ()).unwrap()
}

#[test]
fn a_rebuilt_store_accepts_the_same_id_only_with_the_same_token() {
    let world = World::new();
    let id = create(&world.open());
    let restored = world.open();
    let (user, _) = restored.verify(&id).map_err(|_| ()).unwrap().unwrap();
    assert_eq!(user, "admin");
    assert!(!alive(&world.clock.open("changed", &world.path), &id));
    assert!(!alive(&restored, "unknown"));
}

#[test]
fn logout_holds_after_rebuild() {
    let world = World::new();
    let store = world.open();
    let kept = create(&store);
    let removed = create(&store);
    assert!(delete(&store, &removed));
    let restored = world.open();
    assert!(!alive(&restored, &removed));
    assert!(alive(&restored, &kept));
}

#[test]
fn the_file_holds_neither_the_id_nor_the_token() {
    let world = World::new();
    let store = world.clock.open("very-secret-token", &world.path);
    let id = create(&store);
    let text = std::fs::read_to_string(&world.path).unwrap();
    assert!(!text.contains(&id));
    assert!(!text.contains("very-secret-token"));
}

#[cfg(unix)]
#[test]
fn the_file_is_private_and_replaces_loose_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::new();
    let mode = || std::fs::metadata(&world.path).unwrap().permissions().mode() & 0o777;
    let store = world.open();
    create(&store);
    assert_eq!(mode(), 0o600);
    std::fs::set_permissions(&world.path, std::fs::Permissions::from_mode(0o644)).unwrap();
    create(&store);
    assert_eq!(mode(), 0o600);
    let names: Vec<_> = std::fs::read_dir(world.path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["admin-sessions.json"], "no temporary file is left");
}

#[test]
fn idle_and_absolute_limits_survive_rebuild() {
    let world = World::new();
    let idle = create(&world.open());
    world.clock.advance(IDLE);
    assert!(!alive(&world.open(), &idle));

    let used = create(&world.open());
    let store = world.open();
    // 無操作の期限より短い間隔で使い続けても、作成から 7 日で切れる。
    for _ in 0..(7 * 24 / 11) {
        world.clock.advance(Duration::hours(11));
        assert!(alive(&store, &used));
    }
    world.clock.advance(Duration::hours(11));
    assert!(!alive(&world.open(), &used));
}

#[test]
fn a_remembered_device_lasts_longer_and_older_files_keep_the_short_limits() {
    let world = World::new();
    let store = world.open();
    let id = store.create("admin", true).map_err(|_| ()).unwrap().0;
    let short = create(&store);
    world.clock.advance(Duration::days(29));
    let reopened = world.open();
    assert!(alive(&reopened, &id));
    assert!(!alive(&reopened, &short));
    // 使い続けても、作成から 90 日で切れる。
    for _ in 0..2 {
        world.clock.advance(Duration::days(29));
        assert!(alive(&reopened, &id));
    }
    world.clock.advance(Duration::days(3));
    assert!(!alive(&world.open(), &id));

    let old = r#"{"user":"admin","created_at":"2026-12-01T00:00:00Z","last_seen_at":"2026-12-01T00:00:00Z"}"#;
    assert!(
        !serde_json::from_str::<AdminSession>(old)
            .unwrap()
            .remembered
    );
}

#[test]
fn expired_and_future_rows_are_dropped_on_load() {
    let world = World::new();
    let now = world.clock.now();
    let row = |key: &str, created: DateTime<Utc>, seen: DateTime<Utc>| StoredSession {
        key: key.into(),
        session: AdminSession {
            user: "admin".into(),
            created_at: created,
            last_seen_at: seen,
            remembered: false,
        },
    };
    world.write_rows(vec![
        row("fresh", now, now),
        row(
            "small-skew",
            now + Duration::minutes(1),
            now + Duration::minutes(1),
        ),
        row("future-created", now + Duration::hours(1), now),
        row("future-seen", now, now + Duration::hours(1)),
        row("idle", now - Duration::days(1), now - IDLE),
        row("absolute", now - ABSOLUTE, now),
        row(
            "extreme",
            DateTime::<Utc>::MAX_UTC,
            DateTime::<Utc>::MAX_UTC,
        ),
    ]);
    let store = world.open();
    let mut keys: Vec<_> = store.sessions.lock().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, ["fresh", "small-skew"]);
    // 次の書き込みでファイルからも消える。
    create(&store);
    assert_eq!(world.stored().sessions.len(), 3);
}

#[test]
fn expired_rows_are_dropped_on_write() {
    let world = World::new();
    let store = world.open();
    create(&store);
    world.clock.advance(IDLE);
    create(&store);
    assert_eq!(world.stored().sessions.len(), 1);
}

#[test]
fn the_oldest_session_is_dropped_at_the_limit() {
    let world = World::new();
    let store = world.open();
    let first = create(&store);
    world.clock.advance(Duration::seconds(1));
    let second = create(&store);
    for _ in 2..MAX_SESSIONS {
        world.clock.advance(Duration::seconds(1));
        create(&store);
    }
    world.clock.advance(Duration::seconds(1));
    // 使ったものは残り、最後に使ったのが一番古いものが消える。
    assert!(alive(&store, &first));
    let newest = create(&store);
    assert_eq!(world.stored().sessions.len(), MAX_SESSIONS);
    let restored = world.open();
    assert!(alive(&restored, &first));
    assert!(alive(&restored, &newest));
    assert!(!alive(&restored, &second));
}

#[test]
fn broken_and_unknown_files_start_empty_and_are_replaced() {
    for content in [
        "not json".to_owned(),
        r#"{"version":1,"sessions":[{"key":"k"}]}"#.to_owned(),
        r#"{"version":2,"sessions":[]}"#.to_owned(),
        " ".repeat(MAX_FILE_BYTES as usize + 1),
    ] {
        let world = World::new();
        std::fs::create_dir_all(world.path.parent().unwrap()).unwrap();
        std::fs::write(&world.path, content).unwrap();
        let store = world.open();
        assert!(store.sessions.lock().unwrap().is_empty());
        let id = create(&store);
        assert!(alive(&world.open(), &id));
    }
}

#[cfg(unix)]
#[test]
fn a_symlink_is_neither_read_nor_written() {
    let world = World::new();
    let id = create(&world.open());
    let target = world.path.with_file_name("target.json");
    std::fs::rename(&world.path, &target).unwrap();
    std::os::unix::fs::symlink(&target, &world.path).unwrap();
    let before = std::fs::read(&target).unwrap();
    let store = world.open();
    assert!(!alive(&store, &id));
    let created = create(&store);
    assert!(alive(&store, &created), "login still succeeds");
    assert_eq!(std::fs::read(&target).unwrap(), before);
    assert!(std::fs::symlink_metadata(&world.path).unwrap().is_symlink());
}

#[test]
fn login_and_logout_work_in_memory_when_the_file_cannot_be_written() {
    let world = World::new();
    // 置き場のフォルダの位置に通常ファイルを置くと、作成も書き込みもできない。
    std::fs::write(world.path.parent().unwrap(), b"").unwrap();
    let store = world.open();
    let id = create(&store);
    assert!(alive(&store, &id));
    assert!(delete(&store, &id));
    assert!(!alive(&store, &id));
}

#[test]
fn activity_is_written_at_most_once_per_interval() {
    let world = World::new();
    let store = world.open();
    let id = create(&store);
    let created = world.clock.now();
    let seen = || world.stored().sessions[0].session.last_seen_at;

    world.clock.advance(TOUCH_INTERVAL - Duration::seconds(1));
    assert!(alive(&store, &id));
    assert_eq!(seen(), created);

    world.clock.advance(Duration::seconds(1));
    assert!(alive(&store, &id));
    assert_eq!(seen(), world.clock.now());

    let written = world.clock.now();
    world.clock.advance(Duration::seconds(1));
    assert!(alive(&store, &id));
    assert_eq!(seen(), written);
}

#[test]
fn concurrent_creates_and_deletes_are_all_persisted() {
    let world = World::new();
    let store = world.open();
    let doomed: Vec<_> = (0..16).map(|_| create(&store)).collect();
    let created = std::thread::scope(|scope| {
        let deletes: Vec<_> = doomed
            .iter()
            .map(|id| {
                let store = &store;
                scope.spawn(move || assert!(delete(store, id)))
            })
            .collect();
        let creates: Vec<_> = (0..16).map(|_| scope.spawn(|| create(&store))).collect();
        deletes.into_iter().for_each(|task| task.join().unwrap());
        creates
            .into_iter()
            .map(|task| task.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(world.stored().sessions.len(), created.len());
    let restored = world.open();
    assert!(created.iter().all(|id| alive(&restored, id)));
    assert!(doomed.iter().all(|id| !alive(&restored, id)));
}

#[test]
fn the_default_store_has_no_file() {
    let store = AdminSessionStore::default();
    assert!(store.file.is_none());
    let id = create(&store);
    assert!(alive(&store, &id));
}
