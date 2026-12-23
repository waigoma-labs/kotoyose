//! download とテキスト表示は、Place の roots の内側でも Kotoyose の状態と資格情報の場所を渡さない。
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use kotoyose_domain::{ConfigV2, Isolation, Machine, Place};
use kotoyose_server::{AdminAuthConfig, AppState, build_router};
use kotoyose_storage::StoragePool;
use tower::ServiceExt;

const USER: &str = "kotoyose-service";
const PASS: &str = "test-token";

#[cfg(unix)]
#[tokio::test]
async fn state_and_credential_places_inside_the_root_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    // この統合テストはこの 1 件だけなので、HOME の差し替えは他のテストと競合しない。
    unsafe { std::env::set_var("HOME", &home) };
    let refused = [
        ".local/share/kotoyose/master.key",
        ".local/share/kotoyose/inbox/1/a.zip",
        // 同じ機械の Child の鍵と受け取り場。
        ".local/share/kotoyose-child/key.pem",
        ".local/share/kotoyose-files/1/a.zip",
        "AppData/Local/kotoyose-child/key.pem",
        "AppData/Local/kotoyose-files/1/a.zip",
        ".ssh/id_ed25519",
        ".claude/.credentials.json",
        ".claude/history.jsonl",
        ".codex/auth.json",
        ".netrc",
    ];
    let allowed = ["work/out.zip", ".claude/skills/demo/SKILL.md"];
    for path in refused.iter().chain(&allowed) {
        let path = home.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "x").unwrap();
    }
    // 無害な名前の symlink でも、実体が保護された場所なら断る。
    std::os::unix::fs::symlink(home.join(".netrc"), home.join("work/notes.txt")).unwrap();

    let mut config = ConfigV2::default();
    config.places.insert(
        "home".into(),
        Place {
            on: Machine::Host,
            isolation: Isolation::default(),
            cwd: None,
            roots: vec![home.display().to_string()],
            description: None,
        },
    );
    let app = build_router(AppState::new(
        config,
        None,
        StoragePool::memory(),
        AdminAuthConfig::new(USER, Some(PASS.into())),
        None,
    ));

    let cases = refused
        .iter()
        .map(|path| (*path, StatusCode::FORBIDDEN))
        .chain([("work/notes.txt", StatusCode::FORBIDDEN)])
        .chain(allowed.iter().map(|path| (*path, StatusCode::OK)));
    // テキスト表示も download と同じ場所を断り、ほかは今までどおり読める。
    let cases =
        cases.flat_map(|(path, status)| [("file", path, status), ("file/download", path, status)]);
    // 画像の表示も同じ場所を断る (許した場所の中身は画像ではないので 415)。
    let cases = cases.flat_map(|(endpoint, path, status)| {
        let image = match status {
            StatusCode::OK => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            status => status,
        };
        [
            Some((endpoint, path, status)),
            (endpoint == "file").then_some(("file/image", path, image)),
        ]
        .into_iter()
        .flatten()
    });
    for (endpoint, path, status) in cases {
        let request = Request::builder()
            .uri(format!(
                "http://localhost/admin/places/home/{endpoint}?path={}",
                home.join(path).display()
            ))
            .header(
                "authorization",
                format!("Basic {}", STANDARD.encode(format!("{USER}:{PASS}"))),
            )
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), status, "{endpoint} {path}");
    }
}
