//! `/admin/files`: 添付の分割 upload と、受け取りフォルダの後片付け。置き場は試験ごとの一時フォルダ。
//! KOTOYOSE_TEST_DATABASE_URL (使い捨て DB) があれば PostgreSQL で動く。その場合は `--test-threads=1` で回す。
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use http_body_util::BodyExt;
use kotoyose_domain::{ConfigV2, Isolation, Machine, Place};
use kotoyose_server::files::{CHUNK_BYTES, FileInbox, FileLimits};
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::{InteractionRecord, SessionRepository, StoragePool, init_schema};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const USER: &str = "kotoyose-service";
const PASS: &str = "test-token";
/// "hello world" の sha256。
const HELLO_SHA256: &str = "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9";

/// `alias` で置き先を決める試験に使う alias。Host で動くものと Child で動くもの。
const ALIASES: &str = "
version: 2
connections:
  host: {driver: claude, auth: {kind: subscription}}
  away: {driver: claude, on: 'child:win', auth: {kind: subscription}}
aliases:
  here: {connection: host, model: m}
  there: {connection: away, model: m, place: 'child:win'}
";

/// 受け取り終えたフォルダは書き込めないので、消す前に戻す。
struct Tmp(tempfile::TempDir);

impl Drop for Tmp {
    fn drop(&mut self) {
        unlock(self.0.path());
    }
}

/// `path` とその下のフォルダを書き込めるようにする。symlink は辿らない。
fn unlock(path: &Path) {
    #[cfg(not(unix))]
    let _ = path;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
            return;
        }
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
        for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
            unlock(&entry.path());
        }
    }
}

struct World {
    _tmp: Tmp,
    base: PathBuf,
    inbox: PathBuf,
    state: Arc<AppState>,
    app: axum::Router,
}

async fn pool() -> StoragePool {
    let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") else {
        return StoragePool::memory();
    };
    let pool = sqlx::PgPool::connect(&url).await.unwrap();
    init_schema(&pool).await.unwrap();
    sqlx::query("DELETE FROM kotoyose.files")
        .execute(&pool)
        .await
        .unwrap();
    StoragePool::from(pool)
}

async fn world_with(limits: FileLimits, prepare: impl FnOnce(&Path)) -> World {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    prepare(&base);
    world_on(Tmp(tmp), limits, pool().await)
}

/// `tmp` の下の置き場と、`pool` の台帳を使う Host。
fn world_on(tmp: Tmp, limits: FileLimits, pool: StoragePool) -> World {
    let base = tmp.0.path().canonicalize().unwrap();
    let inbox = base.join("inbox");
    let mut config = ConfigV2::from_yaml_str(ALIASES).unwrap();
    for (name, on) in [
        ("work", Machine::Host),
        ("remote", Machine::Child("win".into())),
    ] {
        config.places.insert(
            name.into(),
            Place {
                on,
                isolation: Isolation::default(),
                cwd: None,
                roots: vec![],
                description: None,
            },
        );
    }
    let mut state = AppState::new(
        config,
        None,
        pool,
        AdminAuthConfig::new(USER, Some(PASS.into())),
        None,
    );
    Arc::get_mut(&mut state).unwrap().files = Arc::new(FileInbox::new(inbox.clone(), limits));
    let app = build_router(state.clone());
    World {
        _tmp: tmp,
        base,
        inbox,
        state,
        app,
    }
}

async fn world() -> World {
    world_with(FileLimits::default(), |_| {}).await
}

fn request(method: &str, uri: &str, csrf: bool, body: Body) -> Request<Body> {
    let mut request = Request::builder()
        .method(method)
        .uri(format!("http://localhost{uri}"))
        .header("host", "localhost")
        .header(
            "authorization",
            format!("Basic {}", STANDARD.encode(format!("{USER}:{PASS}"))),
        );
    if csrf {
        request = request
            .header("x-kotoyose-admin", "1")
            .header("origin", "http://localhost");
    }
    request
        .header("content-type", "application/json")
        .body(body)
        .unwrap()
}

impl World {
    async fn send(&self, request: Request<Body>) -> (StatusCode, Value) {
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn call(&self, method: &str, uri: &str, body: Body) -> (StatusCode, Value) {
        self.send(request(method, uri, true, body)).await
    }

    async fn create(&self, name: &str, size: u64, place: &str) -> (StatusCode, Value) {
        let body = json!({"name": name, "size": size, "place": place}).to_string();
        self.call("POST", "/admin/files", Body::from(body)).await
    }

    async fn start(&self, name: &str, size: u64) -> String {
        let (status, body) = self.create(name, size, "work").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["id"].as_str().unwrap().to_owned()
    }

    async fn put(&self, id: &str, offset: u64, bytes: &[u8]) -> (StatusCode, Value) {
        let uri = format!("/admin/files/{id}/content?offset={offset}");
        self.call("PUT", &uri, Body::from(bytes.to_vec())).await
    }

    async fn complete(&self, id: &str) -> (StatusCode, Value) {
        self.call(
            "POST",
            &format!("/admin/files/{id}/complete"),
            Body::empty(),
        )
        .await
    }

    async fn status(&self, id: &str) -> (StatusCode, Value) {
        self.call("GET", &format!("/admin/files/{id}"), Body::empty())
            .await
    }

    async fn delete(&self, id: &str) -> (StatusCode, Value) {
        self.call("DELETE", &format!("/admin/files/{id}"), Body::empty())
            .await
    }

    async fn upload(&self, name: &str, bytes: &[u8]) -> String {
        let id = self.start(name, bytes.len() as u64).await;
        assert_eq!(self.put(&id, 0, bytes).await.0, StatusCode::OK);
        assert_eq!(self.complete(&id).await.0, StatusCode::OK);
        id
    }

    fn part(&self, id: &str) -> PathBuf {
        self.inbox.join(format!("{id}.part"))
    }

    async fn conversation_with(&self, key: &str, file: &str) {
        self.state
            .sessions
            .record_received(InteractionRecord {
                conversation_key: Some(key.into()),
                model: "m".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(
            self.state
                .sessions
                .link_file(key, file, chrono::Utc::now())
                .await
                .unwrap()
        );
    }

    /// Host を止めて、置き場と台帳だけを残す。
    fn stop(self) -> (Tmp, PathBuf, Arc<SessionRepository>) {
        let sessions = self.state.sessions.clone();
        (self._tmp, self.inbox, sessions)
    }
}

#[tokio::test]
async fn an_alias_chooses_the_machine_and_exactly_one_target_is_required() {
    let world = world().await;
    let create = |target: Value| {
        let mut body = json!({"name": "a.zip", "size": 1});
        for (name, value) in target.as_object().unwrap() {
            body[name] = value.clone();
        }
        world.call("POST", "/admin/files", Body::from(body.to_string()))
    };
    for target in [json!({"alias": "here"}), json!({"place": "work"})] {
        let (status, body) = create(target).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["machine"], "host");
    }
    for (target, expected) in [
        (json!({}), StatusCode::UNPROCESSABLE_ENTITY),
        (
            json!({"alias": "here", "place": "work"}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        // Child への送り出しはまだ無い。
        (json!({"alias": "there"}), StatusCode::UNPROCESSABLE_ENTITY),
        (json!({"alias": "unknown"}), StatusCode::NOT_FOUND),
    ] {
        let (status, body) = create(target.clone()).await;
        assert_eq!(status, expected, "{target}: {body}");
    }
}

#[tokio::test]
async fn uploads_in_chunks_and_places_the_file_under_its_own_folder() {
    let world = world().await;
    let (status, body) = world.create("../CLAUDE.md", 11, "work").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "_..CLAUDE.md");
    assert_eq!(body["chunk_bytes"], CHUNK_BYTES);
    assert_eq!(body["received"], 0);
    let id = body["id"].as_str().unwrap().to_owned();

    assert_eq!(world.put(&id, 0, b"hello ").await.1["received"], 6);
    let (status, body) = world.status(&id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["state"], "receiving");
    assert_eq!(body["received"], 6);
    assert_eq!(body["delivery"], Value::Null);

    // offset が違えば、今の位置を返す。同じ chunk の送り直しも二重に書かない。
    for offset in [0, 9] {
        let (status, body) = world.put(&id, offset, b"world").await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["received"], 6);
    }
    // 宣言した大きさを超える分は書かない。
    let (status, _) = world.put(&id, 6, b"world!").await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let (status, body) = world.complete(&id).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["received"], 6);

    assert_eq!(world.put(&id, 6, b"world").await.1["received"], 11);
    for _ in 0..2 {
        let (status, body) = world.complete(&id).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["sha256"], HELLO_SHA256);
        assert_eq!(body["state"], "ready");
    }
    let file = world.inbox.join(&id).join("_..CLAUDE.md");
    assert_eq!(std::fs::read(&file).unwrap(), b"hello world");
    assert!(!world.part(&id).exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&world.inbox), 0o700);
        assert_eq!(mode(&world.inbox.join(&id)), 0o500);
        assert_eq!(mode(&file), 0o400);
    }
    let row = world
        .state
        .sessions
        .get_file("admin", &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.machine, "host");
    assert_eq!(row.path.as_deref(), file.to_str());

    // 完了後の chunk は、終わった位置を返す。
    let (status, body) = world.put(&id, 0, b"x").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["received"], 11);
    assert_eq!(world.status(&id).await.1["received"], 11);
}

#[tokio::test]
async fn an_empty_file_can_be_completed_at_once() {
    let world = world().await;
    let id = world.start("empty.bin", 0).await;
    assert_eq!(world.complete(&id).await.0, StatusCode::OK);
    assert_eq!(
        std::fs::read(world.inbox.join(&id).join("empty.bin")).unwrap(),
        b""
    );
}

#[tokio::test]
async fn refuses_places_that_are_unknown_or_on_a_child() {
    let world = world().await;
    let (status, body) = world.create("a.zip", 1, "remote").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body["detail"],
        "Attaching files for a Child is not supported yet. Choose a place on the Host."
    );
    let (status, _) = world.create("a.zip", 1, "nowhere").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(world.state.sessions.file_ids().await.unwrap().is_empty());
}

#[tokio::test]
async fn enforces_the_size_total_and_concurrency_limits() {
    let limits = FileLimits {
        max_file_bytes: 10,
        max_total_bytes: 25,
        max_uploads: 2,
        ..FileLimits::default()
    };
    let world = world_with(limits, |_| {}).await;
    assert_eq!(
        world.create("big", 11, "work").await.0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let first = world.start("one", 10).await;
    let second = world.start("two", 10).await;
    let (status, body) = world.create("three", 1, "work").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    // 取り消すと枠と予約が空く。
    assert_eq!(world.delete(&second).await.0, StatusCode::NO_CONTENT);
    assert!(!world.part(&second).exists());
    assert_eq!(world.status(&second).await.0, StatusCode::NOT_FOUND);
    // 合計は、まだ受け取っていない分も予約した大きさで数える。
    assert_eq!(world.put(&first, 0, &[1; 10]).await.0, StatusCode::OK);
    assert_eq!(world.complete(&first).await.0, StatusCode::OK);
    world.start("four", 10).await;
    let (status, body) = world.create("five", 6, "work").await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    world.start("six", 5).await;
}

#[tokio::test]
async fn an_abandoned_upload_stops_counting_toward_the_concurrency_limit() {
    let limits = FileLimits {
        max_uploads: 1,
        idle: Duration::from_millis(200),
        ..FileLimits::default()
    };
    let world = world_with(limits, |_| {}).await;
    let first = world.start("one", 2).await;
    assert_eq!(
        world.create("two", 2, "work").await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    let second = world.start("two", 2).await;
    // 放置した側を再開するのは、枠が空いてから。
    assert_eq!(
        world.put(&first, 0, b"a").await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(world.delete(&second).await.0, StatusCode::NO_CONTENT);
    assert_eq!(world.put(&first, 0, b"a").await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_chunk_larger_than_the_limit_is_refused() {
    let world = world().await;
    let id = world.start("big", CHUNK_BYTES as u64 * 2).await;
    let (status, body) = world.put(&id, 0, &vec![0; CHUNK_BYTES + 1]).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(body["detail"], "A chunk can be at most 4 MiB.");
    // 4 MiB ちょうどは通る (axum の既定の 2 MB では切れない)。
    let (status, body) = world.put(&id, 0, &vec![0; CHUNK_BYTES]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn refuses_new_work_while_draining() {
    let world = world().await;
    let id = world.start("a", 1).await;
    world.state.work.drain(true);
    for (status, _) in [
        world.create("b", 1, "work").await,
        world.put(&id, 0, b"x").await,
        world.complete(&id).await,
    ] {
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }
    world.state.work.drain(false);
    assert_eq!(world.put(&id, 0, b"x").await.0, StatusCode::OK);
    assert_eq!(world.state.work.count(), 0);
}

#[tokio::test]
async fn every_change_needs_the_csrf_header() {
    let world = world().await;
    let id = world.start("a", 1).await;
    for (method, uri) in [
        ("POST", "/admin/files".to_owned()),
        ("PUT", format!("/admin/files/{id}/content?offset=0")),
        ("POST", format!("/admin/files/{id}/complete")),
        ("DELETE", format!("/admin/files/{id}")),
    ] {
        let body = Body::from(json!({"name": "a", "size": 1, "place": "work"}).to_string());
        let (status, _) = world.send(request(method, &uri, false, body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
    }
    assert_eq!(world.status(&id).await.1["received"], 0);
    let anonymous = Request::builder()
        .uri(format!("http://localhost/admin/files/{id}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(world.send(anonymous).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn ids_that_are_not_file_ids_touch_nothing() {
    let world = world().await;
    world.upload("a", b"x").await;
    for id in [
        "nope",
        "..",
        "%2E%2E",
        "00000000-0000-0000-0000-000000000000",
    ] {
        assert_eq!(world.status(id).await.0, StatusCode::NOT_FOUND, "{id}");
        assert_eq!(
            world.put(id, 0, b"x").await.0,
            StatusCode::NOT_FOUND,
            "{id}"
        );
        assert_eq!(world.complete(id).await.0, StatusCode::NOT_FOUND, "{id}");
        assert_eq!(world.delete(id).await.0, StatusCode::NOT_FOUND, "{id}");
    }
}

#[tokio::test]
async fn deleting_a_conversation_removes_the_files_only_it_used() {
    let world = world().await;
    let (only, shared) = (
        world.upload("only", b"1").await,
        world.upload("shared", b"2").await,
    );
    let run = uuid::Uuid::new_v4().simple().to_string();
    let (first, second) = (format!("first-{run}"), format!("second-{run}"));
    world.conversation_with(&first, &only).await;
    world.conversation_with(&first, &shared).await;
    world.conversation_with(&second, &shared).await;
    let (status, body) = world.delete(&only).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    // provider を絞った部分削除では消さない。
    let uri = format!("/admin/sessions/{first}?provider=none");
    assert_eq!(
        world.call("DELETE", &uri, Body::empty()).await.0,
        StatusCode::NO_CONTENT
    );
    assert!(world.inbox.join(&only).exists());

    let uri = format!("/admin/sessions/{first}");
    assert_eq!(
        world.call("DELETE", &uri, Body::empty()).await.0,
        StatusCode::NO_CONTENT
    );
    assert!(!world.inbox.join(&only).exists());
    assert!(world.inbox.join(&shared).join("shared").exists());
    assert_eq!(world.status(&only).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_restart_drops_unfinished_uploads_and_folders_without_a_row() {
    let world = world().await;
    let ready = world.upload("ready", b"1").await;
    let receiving = world.start("half", 2).await;
    assert_eq!(world.put(&receiving, 0, b"a").await.0, StatusCode::OK);
    let orphan = uuid::Uuid::new_v4().to_string();
    std::fs::create_dir(world.inbox.join(&orphan)).unwrap();
    std::fs::write(world.inbox.join(&orphan).join("left"), "x").unwrap();
    std::fs::write(world.inbox.join("notes.txt"), "mine").unwrap();
    std::fs::create_dir(world.inbox.join("photos")).unwrap();
    let (_tmp, inbox, sessions) = world.stop();

    let restarted = FileInbox::new(inbox.clone(), FileLimits::default());
    restarted.recover(&sessions).await;
    assert!(!inbox.join(format!("{receiving}.part")).exists());
    assert!(
        sessions
            .get_file("admin", &receiving)
            .await
            .unwrap()
            .is_none()
    );
    assert!(inbox.join(&ready).join("ready").exists());
    // メモリ版は行が再起動で消えるので、行の無いフォルダは保持の期間だけ残す。
    assert_eq!(inbox.join(&orphan).exists(), !sessions.is_persistent());
    drop(restarted);

    let later = FileInbox::new(
        inbox.clone(),
        FileLimits {
            retention: Duration::ZERO,
            ..FileLimits::default()
        },
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
    later.sweep(&sessions).await;
    assert!(!inbox.join(&orphan).exists());
    // file-id の形でないものには触らない。
    assert!(inbox.join("notes.txt").exists());
    assert!(inbox.join("photos").exists());
}

#[tokio::test]
async fn the_sweep_expires_old_files_but_keeps_uploads_in_progress() {
    let limits = FileLimits {
        retention: Duration::ZERO,
        ..FileLimits::default()
    };
    let world = world_with(limits, |_| {}).await;
    let linked = world.upload("linked", b"1").await;
    let unlinked = world.upload("unlinked", b"2").await;
    let receiving = world.start("half", 2).await;
    let key = format!("sweep-{}", uuid::Uuid::new_v4().simple());
    world.conversation_with(&key, &linked).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    world.state.files.sweep(&world.state.sessions).await;
    // 使っていない期間を過ぎた結び付きのあるものは消え、24 時間たたない未使用のものも保持の期限で消える。
    assert!(!world.inbox.join(&linked).exists());
    assert!(!world.inbox.join(&unlinked).exists());
    assert!(world.part(&receiving).exists());
    assert_eq!(world.put(&receiving, 0, b"ab").await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_second_host_cannot_use_the_same_folder() {
    let world = world().await;
    let ready = world.upload("ready", b"1").await;
    let limits = FileLimits {
        retention: Duration::ZERO,
        unlinked: Duration::ZERO,
        ..FileLimits::default()
    };
    let other = FileInbox::new(world.inbox.clone(), limits);
    // 別の台帳を持つ Host が掃除しても、こちらのファイルは消えない。
    let empty = SessionRepository::new(StoragePool::memory());
    tokio::time::sleep(Duration::from_millis(20)).await;
    other.recover(&empty).await;
    other.sweep(&empty).await;
    assert!(world.inbox.join(&ready).join("ready").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn a_root_that_is_a_symlink_or_shared_is_not_used() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let linked = world_with(FileLimits::default(), |base| {
        std::fs::create_dir(base.join("elsewhere")).unwrap();
        std::fs::set_permissions(
            base.join("elsewhere"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        symlink(base.join("elsewhere"), base.join("inbox")).unwrap();
    })
    .await;
    let open = world_with(FileLimits::default(), |base| {
        std::fs::create_dir(base.join("inbox")).unwrap();
        std::fs::set_permissions(base.join("inbox"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    })
    .await;
    for world in [&linked, &open] {
        let (status, body) = world.create("a", 1, "work").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert!(world.state.sessions.file_ids().await.unwrap().is_empty());
    }
    // 末尾に `/` を付けた指定でも、symlink は使わない。
    let slashed = PathBuf::from(format!("{}/", linked.inbox.display()));
    FileInbox::new(slashed, FileLimits::default())
        .recover(&linked.state.sessions)
        .await;
    assert_eq!(
        std::fs::read_dir(linked.base.join("elsewhere"))
            .unwrap()
            .count(),
        0
    );
}

#[cfg(unix)]
#[tokio::test]
async fn planted_symlinks_are_not_written_through() {
    use std::os::unix::fs::symlink;
    let world = world().await;
    let outside = world.base.join("outside.txt");
    std::fs::write(&outside, "keep").unwrap();

    // 受け取り中のファイルを差し替える。
    let id = world.start("a", 4).await;
    std::fs::remove_file(world.part(&id)).unwrap();
    symlink(&outside, world.part(&id)).unwrap();
    let (status, _) = world.put(&id, 0, b"evil").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
    // 失敗した受け取りは消える。
    assert_eq!(world.status(&id).await.0, StatusCode::NOT_FOUND);
    assert!(std::fs::symlink_metadata(world.part(&id)).is_err());

    // 出し先のフォルダを先に置く。
    let id = world.start("b", 1).await;
    assert_eq!(world.put(&id, 0, b"x").await.0, StatusCode::OK);
    let target = world.base.join("target");
    std::fs::create_dir(&target).unwrap();
    symlink(&target, world.inbox.join(&id)).unwrap();
    let (status, _) = world.complete(&id).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
    assert!(target.exists());
    assert_eq!(world.status(&id).await.0, StatusCode::NOT_FOUND);
}

/// 掃除で何も残さない上限。
fn no_keeping() -> FileLimits {
    FileLimits {
        retention: Duration::ZERO,
        unlinked: Duration::ZERO,
        ..FileLimits::default()
    }
}

fn persistent() -> bool {
    std::env::var("KOTOYOSE_TEST_DATABASE_URL").is_ok()
}

/// 置き場の中身 (ロックは除く)。フォルダは中身を `None` にする。
fn snapshot(root: &Path) -> std::collections::BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut found = std::collections::BTreeMap::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path == root.join(".lock") {
                continue;
            }
            let content = if path.is_dir() {
                folders.push(path.clone());
                None
            } else {
                Some(std::fs::read(&path).unwrap())
            };
            found.insert(path, content);
        }
    }
    found
}

/// `pool` の Host は `tmp` の置き場を使わず、起動・掃除・受け取りのどれでも何も変えない。
async fn assert_refused(tmp: Tmp, pool: StoragePool, detail: &str) -> Tmp {
    let world = world_on(tmp, no_keeping(), pool);
    let before = snapshot(&world.inbox);
    tokio::time::sleep(Duration::from_millis(20)).await;
    world.state.files.recover(&world.state.sessions).await;
    world.state.files.sweep(&world.state.sessions).await;
    let (status, body) = world.create("a", 1, "work").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(body["detail"].as_str().unwrap().contains(detail), "{body}");
    assert_eq!(snapshot(&world.inbox), before);
    let World { _tmp, .. } = world;
    _tmp
}

fn private_folder(path: &Path) {
    std::fs::create_dir(path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
}

#[tokio::test]
async fn another_inbox_on_the_same_database_leaves_these_files_alone() {
    let world = world().await;
    let ready = world.upload("ready", b"1").await;
    let half = world.start("half", 2).await;
    assert_eq!(world.put(&half, 0, b"a").await.0, StatusCode::OK);
    let other = FileInbox::new(world.base.join("other"), no_keeping());
    tokio::time::sleep(Duration::from_millis(20)).await;
    other.recover(&world.state.sessions).await;
    other.sweep(&world.state.sessions).await;

    assert!(world.inbox.join(&ready).join("ready").exists());
    assert!(world.part(&half).exists());
    assert_eq!(world.status(&ready).await.0, StatusCode::OK);
    assert_eq!(world.put(&half, 1, b"b").await.0, StatusCode::OK);
    assert_eq!(world.complete(&half).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_folder_of_another_ledger_is_not_touched() {
    let world = world().await;
    world.upload("ready", b"1").await;
    let half = world.start("half", 2).await;
    assert_eq!(world.put(&half, 0, b"a").await.0, StatusCode::OK);
    let (tmp, inbox, _) = world.stop();
    let marker = inbox.join(".inbox-id");
    let original = std::fs::read_to_string(&marker).unwrap();
    assert_eq!(original.starts_with("memory:"), !persistent(), "{original}");
    let id = original.trim_end().trim_start_matches("memory:").to_owned();
    let foreign = "belongs to a different Kotoyose database";

    // メモリ版と PG 版の置き場の取り違え。PG 版では、登録済みの id でも断る。
    let swapped = if persistent() {
        format!("memory:{id}\n")
    } else {
        format!("{id}\n")
    };
    std::fs::write(&marker, swapped).unwrap();
    let mut tmp = assert_refused(tmp, pool().await, foreign).await;
    std::fs::write(&marker, &original).unwrap();

    // 別の DB。
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        let name = format!("other_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&admin)
            .await
            .unwrap();
        let options: sqlx::postgres::PgConnectOptions = url.parse().unwrap();
        let other = sqlx::PgPool::connect_with(options.database(&name))
            .await
            .unwrap();
        init_schema(&other).await.unwrap();
        tmp = assert_refused(tmp, StoragePool::from(other), foreign).await;
    }

    // 読めない目印は、持ち主が分からないので使わない。
    std::fs::write(&marker, "not an id").unwrap();
    assert_refused(tmp, pool().await, "cannot be used").await;
}

#[tokio::test]
async fn a_folder_without_a_marker_is_used_only_when_empty() {
    let tmp = Tmp(tempfile::tempdir().unwrap());
    let inbox = tmp.0.path().join("inbox");
    private_folder(&inbox);
    let id = uuid::Uuid::new_v4().to_string();
    std::fs::create_dir(inbox.join(&id)).unwrap();
    std::fs::write(inbox.join(&id).join("mine"), "x").unwrap();
    std::fs::write(inbox.join(format!("{}.part", uuid::Uuid::new_v4())), "y").unwrap();
    assert_refused(tmp, pool().await, "is not empty").await;

    // ロックだけが残った空のフォルダは使える。
    let world = world_with(FileLimits::default(), |base| {
        private_folder(&base.join("inbox"));
        std::fs::write(base.join("inbox/.lock"), "").unwrap();
    })
    .await;
    world.upload("a", b"x").await;
    assert!(world.inbox.join(".inbox-id").is_file());
}

#[tokio::test]
async fn an_unfinished_complete_does_not_skip_the_concurrency_limit() {
    let limits = FileLimits {
        max_uploads: 1,
        idle: Duration::from_millis(200),
        ..FileLimits::default()
    };
    let world = world_with(limits, |_| {}).await;
    let first = world.start("one", 2).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    world.start("two", 2).await;
    assert_eq!(world.complete(&first).await.0, StatusCode::CONFLICT);
    assert_eq!(
        world.put(&first, 0, b"a").await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
}

/// 届かないままの本文。
fn stalled_body() -> Body {
    Body::from_stream(futures_util::stream::pending::<
        Result<Vec<u8>, std::io::Error>,
    >())
}

#[tokio::test]
async fn a_chunk_holds_its_slot_while_the_body_arrives_and_releases_it_when_dropped() {
    let limits = FileLimits {
        max_uploads: 1,
        idle: Duration::ZERO,
        ..FileLimits::default()
    };
    let world = world_with(limits, |_| {}).await;
    let first = world.start("one", 2).await;
    let second = world.start("two", 2).await;
    let uri = format!("/admin/files/{first}/content?offset=0");
    let slow = tokio::spawn(
        world
            .app
            .clone()
            .oneshot(request("PUT", &uri, true, stalled_body())),
    );
    // 先に遅い方を動かして、枠を取らせる。
    tokio::time::sleep(Duration::from_millis(50)).await;
    // offset の違う chunk は何も書かない。枠があれば 409、無ければ 429 になる。
    let probe = async |expected: StatusCode| {
        tokio::time::timeout(Duration::from_secs(5), async {
            while world.put(&second, 1, b"x").await.0 != expected {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("expected {expected}"));
    };
    probe(StatusCode::TOO_MANY_REQUESTS).await;
    assert_eq!(
        world.create("three", 1, "work").await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    // 本文を読んでいる間は、再起動の drain を待たせない。
    assert_eq!(world.state.work.count(), 0);
    slow.abort();
    probe(StatusCode::CONFLICT).await;
}

#[tokio::test]
async fn a_chunk_that_stops_arriving_is_given_up() {
    let limits = FileLimits {
        stall: Duration::from_millis(100),
        ..FileLimits::default()
    };
    let world = world_with(limits, |_| {}).await;
    let id = world.start("a", 1).await;
    let uri = format!("/admin/files/{id}/content?offset=0");
    let (status, body) = tokio::time::timeout(
        Duration::from_secs(5),
        world.send(request("PUT", &uri, true, stalled_body())),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::REQUEST_TIMEOUT, "{body}");
    assert_eq!(world.put(&id, 0, b"x").await.0, StatusCode::OK);
}

#[cfg(unix)]
#[tokio::test]
async fn a_replaced_lock_or_changed_folder_is_noticed() {
    use std::os::unix::fs::PermissionsExt;
    let world = world().await;
    world.upload("ready", b"1").await;
    let mode = |mode| {
        std::fs::set_permissions(&world.inbox, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o755);
    assert_eq!(
        world.create("a", 1, "work").await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    mode(0o700);
    assert_eq!(world.create("a", 0, "work").await.0, StatusCode::OK);

    // 持っているロックのファイルが消され、別の Host が新しいロックを取った。
    std::fs::remove_file(world.inbox.join(".lock")).unwrap();
    let other = FileInbox::new(world.inbox.clone(), FileLimits::default());
    other.recover(&world.state.sessions).await;
    let (status, body) = world.create("b", 1, "work").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(
        body["detail"]
            .as_str()
            .unwrap()
            .starts_with("Another Kotoyose Host"),
        "{body}"
    );
    drop(other);
    assert_eq!(world.create("b", 0, "work").await.0, StatusCode::OK);
}

#[tokio::test]
async fn an_upload_does_not_continue_in_a_folder_that_was_replaced() {
    let world = world().await;
    let id = world.start("a", 2).await;
    let empty = world.start("empty", 0).await;
    std::fs::remove_dir_all(&world.inbox).unwrap();
    assert_eq!(world.put(&id, 0, b"a").await.0, StatusCode::NOT_FOUND);
    assert_eq!(world.complete(&empty).await.0, StatusCode::NOT_FOUND);
    // 前の置き場の行は、この置き場のものではないので残す。
    assert!(world.state.sessions.file_ids().await.unwrap().contains(&id));
}

#[cfg(unix)]
#[tokio::test]
async fn a_busy_folder_is_cleaned_up_when_it_first_opens() {
    let world = world().await;
    let ready = world.upload("ready", b"1").await;
    let half = world.start("half", 2).await;
    assert_eq!(world.put(&half, 0, b"a").await.0, StatusCode::OK);
    let (_tmp, inbox, sessions) = world.stop();
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .open(inbox.join(".lock"))
        .unwrap();
    lock.try_lock().unwrap();

    let next = FileInbox::new(inbox.clone(), FileLimits::default());
    next.recover(&sessions).await;
    assert!(inbox.join(format!("{half}.part")).exists());
    assert!(sessions.get_file("admin", &half).await.unwrap().is_some());
    drop(lock);
    next.sweep(&sessions).await;
    assert!(!inbox.join(format!("{half}.part")).exists());
    assert!(sessions.get_file("admin", &half).await.unwrap().is_none());
    assert!(inbox.join(&ready).join("ready").exists());
}

#[tokio::test]
async fn the_memory_ledger_counts_what_a_previous_run_left() {
    // PG 版は行が残るので、行の大きさで数える。
    if persistent() {
        return;
    }
    let world = world().await;
    world.upload("done", b"123456").await;
    let half = world.start("half", 10).await;
    assert_eq!(world.put(&half, 0, b"1234").await.0, StatusCode::OK);
    let (tmp, _, _) = world.stop();
    let limits = FileLimits {
        max_total_bytes: 20,
        ..FileLimits::default()
    };
    // 起動時に消えるのは受け取り中の行だけで、行の無い実体は保持の期間だけ残る。
    let next = world_on(tmp, limits, pool().await);
    assert_eq!(
        next.create("big", 11, "work").await.0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(next.create("fits", 10, "work").await.0, StatusCode::OK);
}

/// 読み取り専用にする前の版が置いた 0600 / 0700 のファイルも、そのまま消せる。
#[cfg(unix)]
#[tokio::test]
async fn a_file_left_writable_by_an_earlier_build_is_still_removed() {
    use std::os::unix::fs::PermissionsExt;
    let world = world().await;
    let id = world.upload("a.zip", b"payload").await;
    let folder = world.inbox.join(&id);
    for (path, mode) in [(folder.clone(), 0o700), (folder.join("a.zip"), 0o600)] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    assert_eq!(world.delete(&id).await.0, StatusCode::NO_CONTENT);
    assert!(!folder.exists());
}
