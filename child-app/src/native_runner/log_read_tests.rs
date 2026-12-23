use super::*;
use kotoyose_protocol::child_log::{FEATURE, Log};
use serde_json::json;

fn policy(share: Option<bool>) -> Policy {
    Policy {
        share_logs: share,
        ..Policy::default()
    }
}

fn write(home: &Path, name: &str, text: &str) {
    let folder = local_log::folder(home);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(name), text).unwrap();
}

async fn read(home: &Path, policy: &Policy, log: Log, lines: usize) -> Result<ReadResult> {
    let (tx, mut rx) = mpsc::channel(4);
    let payload = serde_json::to_value(ReadRequest { log, lines })?;
    run(&tx, 7, home, policy, payload).await?;
    let Some(Event::Read(Ok(Some(frame)))) = rx.recv().await else {
        panic!("no reply");
    };
    assert_eq!(frame.envelope.kind, READ_RESULT);
    Ok(serde_json::from_value(frame.payload()?)?)
}

#[tokio::test]
async fn logs_are_shared_only_when_the_user_allowed_it() {
    let home = tempfile::tempdir().unwrap();
    write(home.path(), "child.log", "one\n");
    for share in [None, Some(false)] {
        let error = read(home.path(), &policy(share), Log::Child, 10)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("turned off"), "{error}");
    }
    let result = read(home.path(), &policy(Some(true)), Log::Child, 10)
        .await
        .unwrap();
    assert_eq!(result.lines, ["one"]);
}

#[tokio::test]
async fn hello_advertises_log_reading_only_when_allowed_and_the_default_is_not_written() {
    assert!(
        !serde_json::to_string(&policy(None))
            .unwrap()
            .contains("share_logs")
    );
    for (share, advertised) in [(None, false), (Some(false), false), (Some(true), true)] {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("policy.json"),
            serde_json::to_string(&policy(share)).unwrap(),
        )
        .unwrap();
        let frame = crate::link::hello_frame(
            home.path(),
            crate::delegation_relay::Availability::Unavailable,
        )
        .await
        .unwrap();
        let features = frame.payload().unwrap()["features"].clone();
        assert_eq!(
            features.as_array().unwrap().contains(&json!(FEATURE)),
            advertised,
            "{share:?}"
        );
    }
}

#[tokio::test]
async fn the_latest_lines_are_read_across_rotated_files_in_order() {
    let home = tempfile::tempdir().unwrap();
    write(home.path(), "child.log.1", "a\nb\n");
    write(home.path(), "child.log", "c\nd\n");
    write(home.path(), "desktop.log.old", "x\n");
    write(home.path(), "desktop.log", "y\n");
    let allowed = policy(Some(true));
    let result = read(home.path(), &allowed, Log::Child, 3).await.unwrap();
    assert_eq!(
        (result.lines, result.truncated),
        (vec!["b".into(), "c".into(), "d".into()], true)
    );
    let result = read(home.path(), &allowed, Log::Child, 4).await.unwrap();
    assert!(!result.truncated);
    let result = read(home.path(), &allowed, Log::Desktop, 9).await.unwrap();
    assert_eq!(result.lines, ["x", "y"]);
}

#[tokio::test]
async fn a_missing_log_is_empty_and_broken_text_does_not_fail() {
    let home = tempfile::tempdir().unwrap();
    let allowed = policy(Some(true));
    let result = read(home.path(), &allowed, Log::Desktop, 5).await.unwrap();
    assert_eq!((result.lines.len(), result.truncated), (0, false));
    let folder = local_log::folder(home.path());
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("child.log"), b"ok \xff\nnext\n").unwrap();
    let result = read(home.path(), &allowed, Log::Child, 5).await.unwrap();
    assert_eq!(result.lines.len(), 2);
}

#[tokio::test]
async fn an_unknown_log_name_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let (tx, _rx) = mpsc::channel(4);
    let payload = json!({"log": "../policy.json", "lines": 5});
    assert!(
        run(&tx, 7, home.path(), &policy(Some(true)), payload)
            .await
            .is_err()
    );
}

#[test]
fn secrets_are_masked_and_the_size_is_bounded_from_the_newest_line() {
    let token = concat!("sk-ant-", "api03-abcdefghijklmnopqrstuvwxyz");
    let result = prepare(vec![format!("login failed: {token}")], false);
    assert!(!result.lines[0].contains(token), "{:?}", result.lines);

    let long = "z".repeat(MAX_BYTES / 2);
    let result = prepare(vec!["old".into(), long.clone(), long.clone(), long], false);
    assert_eq!(result.lines.len(), 2);
    assert!(result.truncated);
    let result = prepare(vec!["あ".repeat(MAX_BYTES)], false);
    assert_eq!(result.lines.len(), 1);
    assert!(result.lines[0].len() <= MAX_BYTES && result.truncated);
}
