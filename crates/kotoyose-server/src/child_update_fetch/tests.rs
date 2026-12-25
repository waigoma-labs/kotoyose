use super::*;
use axum::{
    Router,
    body::Body,
    extract::State,
    http::{Request, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use sha2::{Digest, Sha256};
use tower::ServiceExt;
use url::Url;

const VERSION: &str = "2.5.2";
const REPO: &str = "waigoma-labs/kotoyose";
const COMMIT: &str = "c0ffee0123456789c0ffee0123456789c0ffee01";

enum Reply {
    Bytes(Vec<u8>),
    Redirect(String),
}

#[derive(Default)]
struct Shared {
    files: Mutex<HashMap<String, Vec<u8>>>,
    hits: Mutex<Vec<String>>,
    /// 先頭から n 回の Release 取得を 500 で失敗させる。
    release_failures: Mutex<usize>,
    gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
}

struct Stub {
    shared: Arc<Shared>,
    origin: Url,
    names: Mutex<Vec<(String, u64)>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Stub {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve(State(shared): State<Arc<Shared>>, uri: Uri) -> Response {
    let path = uri.path().to_owned();
    shared.hits.lock().unwrap().push(path.clone());
    if path.contains("/releases/tags/") {
        let (fail, gate) = {
            let mut failures = shared.release_failures.lock().unwrap();
            let fail = *failures > 0;
            *failures = failures.saturating_sub(1);
            (fail, shared.gate.lock().unwrap().clone())
        };
        if fail {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        if let Some(gate) = gate {
            gate.notified().await;
        }
    }
    // 配布 URL は CDN へリダイレクトし、リダイレクト追従も通す。
    let reply = if let Some(name) = path
        .rsplit_once("/releases/download/")
        .map(|(_, tail)| tail)
    {
        let name = name.rsplit('/').next().unwrap();
        if name == "foreign.bin" {
            Reply::Redirect("http://evil.example/x".into())
        } else {
            Reply::Redirect(format!("/cdn/{name}"))
        }
    } else {
        match shared.files.lock().unwrap().get(&path) {
            Some(bytes) => Reply::Bytes(bytes.clone()),
            None => return StatusCode::NOT_FOUND.into_response(),
        }
    };
    match reply {
        Reply::Bytes(bytes) => bytes.into_response(),
        Reply::Redirect(to) => (StatusCode::FOUND, [(header::LOCATION, to)]).into_response(),
    }
}

impl Stub {
    async fn start() -> Self {
        let shared = Arc::new(Shared::default());
        let app = Router::new().fallback(serve).with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let stub = Self {
            shared,
            origin,
            names: Mutex::default(),
            task,
        };
        stub.commit(COMMIT);
        stub.rebuild();
        stub
    }

    fn commit(&self, sha: &str) {
        self.shared.files.lock().unwrap().insert(
            format!("/api/repos/{REPO}/commits/refs/tags/v{VERSION}"),
            format!("{sha}\n").into_bytes(),
        );
    }

    /// Release のアセット一覧を登録済みの名前から作り直す。
    fn rebuild(&self) {
        let base = self.origin.as_str().trim_end_matches('/').to_owned();
        let assets: Vec<Value> = self
            .names
            .lock()
            .unwrap()
            .iter()
            .map(|(name, size)| {
                json!({"name": name, "size": size,
                    "browser_download_url": format!("{base}/{REPO}/releases/download/v{VERSION}/{name}")})
            })
            .collect();
        self.shared.files.lock().unwrap().insert(
            format!("/api/repos/{REPO}/releases/tags/v{VERSION}"),
            json!({"tag_name": format!("v{VERSION}"), "assets": assets})
                .to_string()
                .into_bytes(),
        );
    }

    fn asset(&self, name: &str, bytes: &[u8], declared_size: u64) {
        self.shared
            .files
            .lock()
            .unwrap()
            .insert(format!("/cdn/{name}"), bytes.to_vec());
        self.names
            .lock()
            .unwrap()
            .push((name.into(), declared_size));
        self.rebuild();
    }

    /// パッケージ、チェックサム、必要なら offer を Release に載せる。
    fn package(&self, platform: &str, body: &[u8], with_offer: bool) -> Offer {
        let name = package_name(platform, VERSION);
        let sha = hex::encode(Sha256::digest(body));
        let offer = Offer {
            version: VERSION.into(),
            build_id: "b".repeat(40),
            sha256: sha.clone(),
            size: body.len() as u64,
        };
        self.asset(&name, body, body.len() as u64);
        self.asset(
            &format!("{name}.sha256"),
            format!("{sha}  {name}\n").as_bytes(),
            0,
        );
        if with_offer {
            self.asset(
                &format!("{name}.json"),
                &serde_json::to_vec(&offer).unwrap(),
                0,
            );
        }
        offer
    }

    fn replace(&self, name: &str, bytes: &[u8]) {
        self.shared
            .files
            .lock()
            .unwrap()
            .insert(format!("/cdn/{name}"), bytes.to_vec());
    }

    fn hits(&self) -> Vec<String> {
        self.shared.hits.lock().unwrap().clone()
    }
}

fn service(stub: &Stub, auto: bool) -> ChildUpdateFetch {
    let mut fetch = ChildUpdateFetch::new(
        Source::loopback(&stub.origin),
        REPO.into(),
        semver::Version::parse(VERSION).unwrap(),
        auto,
    );
    fetch.retry = vec![Duration::from_millis(20)];
    fetch
}

/// 手動公開と同じレイアウトを置く。
#[cfg(unix)]
fn write_publication(root: &Path, platform: &str, version: &str, snapshot: &str) {
    let base = root.join(platform);
    let dir = base.join(snapshot);
    std::fs::create_dir_all(&dir).unwrap();
    let body = format!("old-{version}");
    let offer = Offer {
        version: version.into(),
        build_id: "a".repeat(40),
        sha256: hex::encode(Sha256::digest(body.as_bytes())),
        size: body.len() as u64,
    };
    std::fs::write(dir.join(package_name(platform, version)), body).unwrap();
    std::fs::write(dir.join("offer.json"), serde_json::to_vec(&offer).unwrap()).unwrap();
    let _ = std::fs::remove_file(base.join("current"));
    std::os::unix::fs::symlink(snapshot, base.join("current")).unwrap();
}

fn snapshots(root: &Path, platform: &str) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(root.join(platform))
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| n.starts_with(".release-"))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

async fn platform_view(fetch: &ChildUpdateFetch, root: &Path, platform: &str) -> Value {
    fetch.view(root).await["platforms"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["platform"] == platform)
        .unwrap()
        .clone()
}

#[cfg(unix)]
#[tokio::test]
async fn happy_path_with_offer_asset_publishes_a_loadable_layout() {
    let stub = Stub::start().await;
    let offer = stub.package("linux-x64", b"linux package", true);
    let root = tempfile::tempdir().unwrap();
    let fetch = service(&stub, true);
    assert_eq!(fetch.run(root.path()).await, Pass::Waiting);

    let publication = Publication::current(root.path(), "linux-x64")
        .await
        .unwrap();
    assert_eq!(publication.offer, offer);
    let base = root.path().join("linux-x64");
    assert!(base.join("current").is_symlink());
    let target = std::fs::read_link(base.join("current")).unwrap();
    assert!(target.to_str().unwrap().starts_with(".release-"));
    assert_eq!(
        std::fs::read(
            base.join("current")
                .join(package_name("linux-x64", VERSION))
        )
        .unwrap(),
        b"linux package"
    );
    // 既存のローダーがそのまま配信できる。
    let mut transfer = publication.stream();
    assert_eq!(
        transfer.next().await.unwrap().unwrap().kind,
        "app_update_chunk"
    );
    assert_eq!(
        transfer.next().await.unwrap().unwrap().kind,
        "app_update_end"
    );

    // 資産が無いプラットフォームは飛ばし、理由を固定文で示す。
    for platform in ["windows-x64", "linux-arm64"] {
        let view = platform_view(&fetch, root.path(), platform).await;
        assert_eq!(view["status"], "missing");
        assert_eq!(view["last_error"], "Not in the release yet.", "{platform}");
    }
    let view = platform_view(&fetch, root.path(), "linux-x64").await;
    assert_eq!(view["status"], "current");
    assert_eq!(view["published_version"], VERSION);
    assert!(view["last_attempt_at"].is_string());
    // 公開情報の取得は匿名で、コミット API は使わない。
    assert!(stub.hits().iter().all(|h| !h.contains("/commits/")));
}

#[cfg(unix)]
#[tokio::test]
async fn all_platforms_publish_with_their_expected_names() {
    let stub = Stub::start().await;
    for platform in PLATFORMS {
        stub.package(platform, platform.as_bytes(), true);
    }
    let root = tempfile::tempdir().unwrap();
    assert_eq!(service(&stub, true).run(root.path()).await, Pass::Done);
    for platform in PLATFORMS {
        let publication = Publication::current(root.path(), platform).await.unwrap();
        assert_eq!(publication.offer.version, VERSION);
    }
    assert!(
        root.path()
            .join("windows-x64/current/KotoyoseChild-Setup-2.5.2.exe")
            .is_file()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn without_offer_asset_build_id_comes_from_the_commit_once() {
    let stub = Stub::start().await;
    stub.package("linux-x64", b"x64", false);
    stub.package("linux-arm64", b"arm", false);
    let root = tempfile::tempdir().unwrap();
    assert_eq!(service(&stub, true).run(root.path()).await, Pass::Waiting);
    for platform in ["linux-x64", "linux-arm64"] {
        let publication = Publication::current(root.path(), platform).await.unwrap();
        assert_eq!(publication.offer.build_id, COMMIT);
        assert_eq!(publication.offer.version, VERSION);
    }
    let commits = stub
        .hits()
        .iter()
        .filter(|h| h.contains("/commits/"))
        .count();
    assert_eq!(commits, 1);
}

#[cfg(unix)]
#[tokio::test]
async fn invalid_commit_sha_refuses_the_fallback_offer() {
    let stub = Stub::start().await;
    stub.commit("not-a-sha");
    stub.package("linux-x64", b"x64", false);
    let root = tempfile::tempdir().unwrap();
    let fetch = service(&stub, true);
    assert_eq!(fetch.run(root.path()).await, Pass::Failed);
    assert!(
        Publication::current(root.path(), "linux-x64")
            .await
            .is_none()
    );
    assert!(snapshots(root.path(), "linux-x64").is_empty());
    assert!(platform_view(&fetch, root.path(), "linux-x64").await["last_error"].is_string());
}

#[cfg(unix)]
#[tokio::test]
async fn digest_mismatch_does_not_publish_or_leave_files() {
    let stub = Stub::start().await;
    stub.package("linux-x64", b"expected", true);
    // 配信される中身だけ差し替える。
    stub.replace(&package_name("linux-x64", VERSION), b"tampered");
    let root = tempfile::tempdir().unwrap();
    write_publication(root.path(), "linux-x64", "2.5.1", ".release-old");
    let fetch = service(&stub, true);
    assert_eq!(fetch.run(root.path()).await, Pass::Failed);
    let publication = Publication::current(root.path(), "linux-x64")
        .await
        .unwrap();
    assert_eq!(publication.offer.version, "2.5.1");
    assert_eq!(snapshots(root.path(), "linux-x64"), [".release-old"]);
    let view = platform_view(&fetch, root.path(), "linux-x64").await;
    assert_eq!(view["status"], "older");
    assert!(view["last_error"].as_str().unwrap().contains("checksum"));
    assert!(!view["last_error"].as_str().unwrap().contains("http"));
}

#[cfg(unix)]
#[tokio::test]
async fn oversized_package_is_refused_by_declared_and_actual_size() {
    for lie in [false, true] {
        let stub = Stub::start().await;
        stub.package("linux-x64", &[7u8; 64], true);
        if lie {
            // API は小さく申告するが、実体は上限を超える。
            let name = package_name("linux-x64", VERSION);
            stub.names.lock().unwrap().iter_mut().for_each(|(n, size)| {
                if *n == name {
                    *size = 0;
                }
            });
            stub.rebuild();
        }
        let root = tempfile::tempdir().unwrap();
        let mut fetch = service(&stub, true);
        fetch.max_size = 16;
        assert_eq!(fetch.run(root.path()).await, Pass::Failed, "lie={lie}");
        assert!(
            Publication::current(root.path(), "linux-x64")
                .await
                .is_none()
        );
        assert!(snapshots(root.path(), "linux-x64").is_empty(), "lie={lie}");
        let view = platform_view(&fetch, root.path(), "linux-x64").await;
        assert!(view["last_error"].as_str().unwrap().contains("larger"));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn offer_asset_for_another_version_is_refused() {
    let stub = Stub::start().await;
    let mut offer = stub.package("linux-x64", b"x64", true);
    offer.version = "2.5.1".into();
    stub.replace(
        &format!("{}.json", package_name("linux-x64", VERSION)),
        &serde_json::to_vec(&offer).unwrap(),
    );
    let root = tempfile::tempdir().unwrap();
    let fetch = service(&stub, true);
    assert_eq!(fetch.run(root.path()).await, Pass::Failed);
    assert!(
        Publication::current(root.path(), "linux-x64")
            .await
            .is_none()
    );
    assert!(snapshots(root.path(), "linux-x64").is_empty());
    let view = platform_view(&fetch, root.path(), "linux-x64").await;
    assert!(
        view["last_error"]
            .as_str()
            .unwrap()
            .contains("different version")
    );
    // ダウンロードまで進まない。
    assert!(
        stub.hits()
            .iter()
            .all(|h| !h.contains("/releases/download/")
                || h.ends_with(".json")
                || h.ends_with(".sha256"))
    );
}

#[cfg(unix)]
#[tokio::test]
async fn offer_asset_with_wrong_digest_or_size_is_refused() {
    let stub = Stub::start().await;
    let mut offer = stub.package("linux-x64", b"x64", true);
    offer.size += 1;
    stub.replace(
        &format!("{}.json", package_name("linux-x64", VERSION)),
        &serde_json::to_vec(&offer).unwrap(),
    );
    let root = tempfile::tempdir().unwrap();
    assert_eq!(service(&stub, true).run(root.path()).await, Pass::Failed);
    assert!(
        Publication::current(root.path(), "linux-x64")
            .await
            .is_none()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn current_publication_at_the_host_version_makes_no_request() {
    let stub = Stub::start().await;
    stub.package("linux-x64", b"x64", true);
    let root = tempfile::tempdir().unwrap();
    for platform in PLATFORMS {
        write_publication(root.path(), platform, VERSION, ".release-now");
    }
    let fetch = service(&stub, true);
    assert_eq!(fetch.run(root.path()).await, Pass::Done);
    assert!(stub.hits().is_empty());
    // 起動時の自動取り込みも同様。
    Arc::new(fetch)
        .spawn_auto(root.path().into())
        .unwrap()
        .await
        .unwrap();
    assert!(stub.hits().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn a_newer_publication_is_never_downgraded() {
    let stub = Stub::start().await;
    for platform in PLATFORMS {
        stub.package(platform, platform.as_bytes(), true);
    }
    let root = tempfile::tempdir().unwrap();
    write_publication(root.path(), "linux-x64", "2.6.0", ".release-newer");
    let fetch = service(&stub, true);
    assert_eq!(fetch.run(root.path()).await, Pass::Done);
    let kept = Publication::current(root.path(), "linux-x64")
        .await
        .unwrap();
    assert_eq!(kept.offer.version, "2.6.0");
    assert_eq!(snapshots(root.path(), "linux-x64"), [".release-newer"]);
    assert_eq!(
        platform_view(&fetch, root.path(), "linux-x64").await["status"],
        "newer"
    );
    // 他のプラットフォームは取り込まれる。
    assert_eq!(
        Publication::current(root.path(), "linux-arm64")
            .await
            .unwrap()
            .offer
            .version,
        VERSION
    );
    assert!(stub.hits().iter().all(|h| !h.contains("linux-x64")));
}

#[test]
fn opt_out_and_repository_settings() {
    assert_eq!(settings(None, None), (true, DEFAULT_REPO.to_owned()));
    assert!(!settings(Some("off"), None).0);
    assert_eq!(
        settings(Some(" OFF "), Some("me/fork")),
        (false, "me/fork".into())
    );
    assert_eq!(
        settings(Some("on"), Some("../x")),
        (true, DEFAULT_REPO.to_owned())
    );
    assert_eq!(settings(None, Some("a/b/c")).1, DEFAULT_REPO);
    assert_eq!(settings(None, Some("")).1, DEFAULT_REPO);
}

#[tokio::test]
async fn off_never_runs_automatically() {
    let stub = Stub::start().await;
    stub.package("linux-x64", b"x64", true);
    let root = tempfile::tempdir().unwrap();
    let fetch = Arc::new(service(&stub, settings(Some("off"), None).0));
    assert!(fetch.spawn_auto(root.path().into()).is_none());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(stub.hits().is_empty());
    assert_eq!(fetch.view(root.path()).await["auto_fetch"], false);
}

#[cfg(unix)]
#[tokio::test]
async fn auto_retries_after_a_failure_until_done() {
    let stub = Stub::start().await;
    for platform in PLATFORMS {
        stub.package(platform, platform.as_bytes(), true);
    }
    *stub.shared.release_failures.lock().unwrap() = 2;
    let root = tempfile::tempdir().unwrap();
    let fetch = Arc::new(service(&stub, true));
    let handle = fetch.spawn_auto(root.path().into()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .unwrap()
        .unwrap();
    let releases = stub
        .hits()
        .iter()
        .filter(|h| h.contains("/releases/tags/"))
        .count();
    assert_eq!(releases, 3);
    assert!(
        Publication::current(root.path(), "linux-x64")
            .await
            .is_some()
    );
    assert!(platform_view(&fetch, root.path(), "linux-x64").await["last_error"].is_null());
}

#[cfg(unix)]
#[tokio::test]
async fn failed_attempt_is_reported_without_a_url() {
    let stub = Stub::start().await;
    *stub.shared.release_failures.lock().unwrap() = 1;
    let root = tempfile::tempdir().unwrap();
    let fetch = service(&stub, true);
    assert_eq!(fetch.run(root.path()).await, Pass::Failed);
    let view = platform_view(&fetch, root.path(), "linux-x64").await;
    let error = view["last_error"].as_str().unwrap();
    assert!(error.contains("status 500"));
    assert!(!error.contains("127.0.0.1"));
}

#[cfg(unix)]
#[tokio::test]
async fn pruning_keeps_the_current_and_previous_snapshots_only() {
    let stub = Stub::start().await;
    stub.package("linux-x64", b"x64", true);
    let root = tempfile::tempdir().unwrap();
    write_publication(root.path(), "linux-x64", "2.5.1", ".release-previous");
    let base = root.path().join("linux-x64");
    let older = base.join(".release-ancient");
    std::fs::create_dir_all(&older).unwrap();
    std::fs::write(root.path().join("instance.lock"), b"lock").unwrap();
    std::fs::write(base.join("instance.lock"), b"lock").unwrap();
    let past = std::time::SystemTime::now() - Duration::from_secs(3600);
    std::fs::File::open(&older)
        .unwrap()
        .set_modified(past)
        .unwrap();
    // 直前より新しいものは (別の処理が作業中かもしれないので) 触らない。
    let busy = base.join(".release-busy");
    std::fs::create_dir_all(&busy).unwrap();
    let future = std::time::SystemTime::now() + Duration::from_secs(3600);
    std::fs::File::open(&busy)
        .unwrap()
        .set_modified(future)
        .unwrap();

    assert_eq!(service(&stub, true).run(root.path()).await, Pass::Waiting);
    let names = snapshots(root.path(), "linux-x64");
    assert!(!names.contains(&".release-ancient".to_owned()), "{names:?}");
    assert!(names.contains(&".release-previous".to_owned()));
    assert!(names.contains(&".release-busy".to_owned()));
    assert_eq!(names.len(), 3);
    assert!(root.path().join("instance.lock").is_file());
    assert!(base.join("instance.lock").is_file());
    assert_eq!(
        Publication::current(root.path(), "linux-x64")
            .await
            .unwrap()
            .offer
            .version,
        VERSION
    );
}

#[cfg(unix)]
#[tokio::test]
async fn auto_publishes_an_asset_that_appears_after_the_first_run() {
    let stub = Arc::new(Stub::start().await);
    for platform in ["windows-x64", "linux-arm64"] {
        stub.package(platform, platform.as_bytes(), true);
    }
    let root = tempfile::tempdir().unwrap();
    let fetch = Arc::new(service(&stub, true));
    let handle = fetch.spawn_auto(root.path().into()).unwrap();
    // 最初の実行では linux-x64 が無いので、理由を出して待つ。
    let mut waiting = false;
    for _ in 0..200 {
        let view = platform_view(&fetch, root.path(), "linux-x64").await;
        if view["last_error"] == "Not in the release yet." {
            waiting = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(waiting);
    assert!(
        Publication::current(root.path(), "linux-x64")
            .await
            .is_none()
    );
    stub.package("linux-x64", b"late", true);
    tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        Publication::current(root.path(), "linux-x64")
            .await
            .unwrap()
            .offer
            .version,
        VERSION
    );
    assert!(platform_view(&fetch, root.path(), "linux-x64").await["last_error"].is_null());
}

#[cfg(unix)]
#[tokio::test]
async fn waiting_for_an_asset_is_bounded() {
    let stub = Stub::start().await;
    for platform in ["windows-x64", "linux-arm64"] {
        stub.package(platform, platform.as_bytes(), true);
    }
    let root = tempfile::tempdir().unwrap();
    let fetch = Arc::new(service(&stub, true));
    let handle = fetch.spawn_auto(root.path().into()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .unwrap()
        .unwrap();
    // 最初の 1 回と、1 分・5 分・30 分の再確認 3 回で止まる。
    let releases = stub
        .hits()
        .iter()
        .filter(|h| h.contains("/releases/tags/"))
        .count();
    assert_eq!(releases, 1 + WAITING_RECHECKS);
    // 手動の取り込みは、止まったあとでも再び確認する。
    assert_eq!(fetch.run(root.path()).await, Pass::Waiting);
}

#[cfg(unix)]
#[tokio::test]
async fn auto_waits_for_a_running_fetch_without_giving_up() {
    let stub = Stub::start().await;
    for platform in PLATFORMS {
        stub.package(platform, platform.as_bytes(), true);
    }
    let root = tempfile::tempdir().unwrap();
    let fetch = Arc::new(service(&stub, true));
    let guard = fetch.acquire().unwrap();
    let handle = fetch.spawn_auto(root.path().into()).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(stub.hits().is_empty());
    assert!(!handle.is_finished());
    drop(guard);
    tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .unwrap()
        .unwrap();
    assert!(
        Publication::current(root.path(), "windows-x64")
            .await
            .is_some()
    );
}

#[tokio::test]
async fn redirect_to_a_foreign_host_is_refused() {
    let stub = Stub::start().await;
    let source = Source::loopback(&stub.origin);
    let root = tempfile::tempdir().unwrap();
    let destination = root.path().join("out");
    let url = stub
        .origin
        .join(&format!("{REPO}/releases/download/v{VERSION}/foreign.bin"))
        .unwrap();
    let result = source.download(url, &destination, 1024).await;
    assert!(matches!(result, Err(FetchError::Network)));
    assert!(!destination.exists());
}

#[tokio::test]
async fn view_reports_auto_fetch_only_when_it_would_run() {
    let stub = Stub::start().await;
    let root = tempfile::tempdir().unwrap();
    let on = service(&stub, true);
    assert_eq!(on.view(root.path()).await["auto_fetch"], cfg!(unix));
    assert_eq!(on.auto_enabled(), cfg!(unix));
    assert_eq!(
        service(&stub, false).view(root.path()).await["auto_fetch"],
        false
    );
}

// --- 管理 API ---

fn admin(
    state: &Arc<crate::AppState>,
    method: &str,
    path: &str,
    csrf: bool,
    auth: bool,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("origin", "http://localhost");
    if auth {
        builder = builder.header(
            "authorization",
            format!("Basic {}", STANDARD.encode("admin:test-token")),
        );
    }
    if csrf {
        builder = builder.header("x-kotoyose-admin", "1");
    }
    let _ = state;
    builder.body(Body::empty()).unwrap()
}

async fn json_body(response: Response) -> Value {
    serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

fn app_state(stub: &Stub, root: &Path) -> Arc<crate::AppState> {
    let mut state = crate::AppState::new(
        Default::default(),
        None,
        kotoyose_storage::StoragePool::memory(),
        crate::AdminAuthConfig::new("admin", Some("test-token".into())),
        None,
    );
    let inner = Arc::get_mut(&mut state).unwrap();
    inner.update_dir = root.to_path_buf();
    inner.child_update_fetch = Arc::new(service(stub, false));
    state
}

#[tokio::test]
async fn admin_endpoints_require_admin_and_csrf() {
    let stub = Stub::start().await;
    let root = tempfile::tempdir().unwrap();
    let state = app_state(&stub, root.path());
    let app = crate::build_router(state.clone());
    let status = |request: Request<Body>| {
        let app = app.clone();
        async move { app.oneshot(request).await.unwrap().status() }
    };
    for (method, path) in [
        ("GET", "/admin/child-updates"),
        ("POST", "/admin/child-updates/fetch"),
    ] {
        assert_eq!(
            status(admin(&state, method, path, true, false)).await,
            StatusCode::UNAUTHORIZED,
            "{path}"
        );
    }
    assert_eq!(
        status(admin(
            &state,
            "POST",
            "/admin/child-updates/fetch",
            false,
            true
        ))
        .await,
        StatusCode::FORBIDDEN
    );
    assert!(stub.hits().is_empty());
}

#[tokio::test]
async fn admin_view_has_the_documented_shape() {
    let stub = Stub::start().await;
    let root = tempfile::tempdir().unwrap();
    let state = app_state(&stub, root.path());
    let response = crate::build_router(state.clone())
        .oneshot(admin(&state, "GET", "/admin/child-updates", false, true))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    assert_eq!(body["host_version"], VERSION);
    assert_eq!(body["auto_fetch"], false);
    assert_eq!(body["running"], false);
    let platforms = body["platforms"].as_array().unwrap();
    let names: Vec<_> = platforms
        .iter()
        .map(|p| p["platform"].as_str().unwrap())
        .collect();
    assert_eq!(names, PLATFORMS);
    for platform in platforms {
        assert_eq!(platform["status"], "missing");
        for key in ["published_version", "last_attempt_at", "last_error"] {
            assert!(platform[key].is_null(), "{key}");
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn admin_fetch_runs_in_the_background_and_rejects_a_second_run() {
    let stub = Stub::start().await;
    stub.package("linux-x64", b"x64", true);
    let gate = Arc::new(tokio::sync::Notify::new());
    *stub.shared.gate.lock().unwrap() = Some(gate.clone());
    let root = tempfile::tempdir().unwrap();
    let state = app_state(&stub, root.path());
    let app = crate::build_router(state.clone());

    let started = tokio::time::timeout(
        Duration::from_secs(5),
        app.clone().oneshot(admin(
            &state,
            "POST",
            "/admin/child-updates/fetch",
            true,
            true,
        )),
    )
    .await
    .expect("the request must not wait for the fetch")
    .unwrap();
    assert_eq!(started.status(), StatusCode::ACCEPTED);
    assert_eq!(json_body(started).await, json!({"started": true}));

    let second = app
        .clone()
        .oneshot(admin(
            &state,
            "POST",
            "/admin/child-updates/fetch",
            true,
            true,
        ))
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::CONFLICT);
    let view = json_body(
        app.clone()
            .oneshot(admin(&state, "GET", "/admin/child-updates", false, true))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(view["running"], true);

    gate.notify_one();
    for _ in 0..200 {
        let view = json_body(
            app.clone()
                .oneshot(admin(&state, "GET", "/admin/child-updates", false, true))
                .await
                .unwrap(),
        )
        .await;
        if view["running"] == false {
            let linux = view["platforms"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["platform"] == "linux-x64")
                .unwrap();
            assert_eq!(linux["status"], "current");
            assert_eq!(linux["published_version"], VERSION);
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the fetch did not finish");
}
