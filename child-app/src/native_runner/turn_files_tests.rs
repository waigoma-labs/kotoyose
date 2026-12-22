//! turn に受け取りファイルを見せる: id の解決、貸し出し、終わり方ごとの返却。
use super::*;
use serde_json::json;

const A: &str = "11111111-1111-4111-8111-111111111111";
const B: &str = "22222222-2222-4222-8222-222222222222";
const C: &str = "33333333-3333-4333-8333-333333333333";

struct Inbox {
    _temp: tempfile::TempDir,
    root: PathBuf,
    store: Arc<FileStore>,
}

/// 受け取ったフォルダは書き込み禁止なので、一時フォルダを消せるように戻す。
impl Drop for Inbox {
    fn drop(&mut self) {
        make_removable(&self.root);
    }
}

fn inbox() -> Inbox {
    let temp = tempfile::tempdir().unwrap();
    // 製品と同じ形にする: Windows では `canonicalize` しない (`\\?\` が付く)。
    let base = if cfg!(unix) {
        temp.path().canonicalize().unwrap()
    } else {
        temp.path().to_owned()
    };
    let root = base.join("kotoyose-files");
    let store = Arc::new(FileStore::new(Some(root.clone()), Limits::default()));
    Inbox {
        _temp: temp,
        root,
        store,
    }
}

/// 1 回で受け取り、応答のパスを返す。
fn receive(store: &FileStore, id: &str) -> PathBuf {
    let digest = ring::digest::digest(&ring::digest::SHA256, b"data");
    let request = PutRequest {
        id: id.into(),
        name: "a.txt".into(),
        size: 4,
        sha256: digest.as_ref().iter().map(|b| format!("{b:02x}")).collect(),
        offset: 0,
        data: STANDARD.encode(b"data"),
        last: true,
    };
    let result = store.put(&request, &Arc::default()).unwrap();
    PathBuf::from(result.path.unwrap())
}

fn turn_files(files: &[&str], earlier: &[&str]) -> TurnFiles {
    TurnFiles {
        files: files.iter().map(|id| (*id).to_owned()).collect(),
        earlier_files: earlier.iter().map(|id| (*id).to_owned()).collect(),
    }
}

#[test]
fn the_folders_come_from_the_ids_and_match_the_path_given_on_receipt() {
    let inbox = inbox();
    let (a, b) = (receive(&inbox.store, A), receive(&inbox.store, B));
    let attached = inbox.store.attach(&turn_files(&[B], &[C, A, B])).unwrap();
    assert_eq!(attached.dirs.root, inbox.root);
    assert_eq!(attached.dirs.dirs, [inbox.root.join(B), inbox.root.join(A)]);
    // 受け取りの応答で返したパス (Host が本文に書く) は、見せるフォルダの中にある。
    assert_eq!(b.parent(), Some(attached.dirs.dirs[0].as_path()));
    assert_eq!(a.parent(), Some(attached.dirs.dirs[1].as_path()));
    // Windows でも `\\?\` の付かない形。
    assert!(!a.to_string_lossy().starts_with(r"\\?\"));

    // 借りている間は、削除も掃除も消さない。
    let later = SystemTime::now() + Duration::from_secs(15 * 86_400);
    for id in [A, B] {
        assert_eq!(
            inbox.store.remove(id).unwrap_err().reason,
            FailureReason::InUse
        );
    }
    inbox.store.sweep(later);
    assert!(a.is_file() && b.is_file());
    drop(attached);
    inbox.store.remove(A).unwrap();
    inbox.store.sweep(later);
    assert!(!a.exists() && !b.exists());
}

#[test]
fn a_missing_file_fails_the_turn_only_when_it_is_required() {
    let inbox = inbox();
    receive(&inbox.store, A);
    let error = inbox.store.attach(&turn_files(&[A, B], &[])).err().unwrap();
    assert!(
        error.message.contains("no longer on this computer"),
        "{}",
        error.message
    );
    // 失敗した turn は、借りた分を残さない。
    assert!(inbox.store.lock().leases.is_empty());
    let attached = inbox.store.attach(&turn_files(&[], &[B, C])).unwrap();
    assert_eq!(attached.dirs, FileDirs::default());
}

#[test]
fn ids_that_are_not_file_ids_and_more_than_the_limit_are_refused() {
    let inbox = inbox();
    receive(&inbox.store, A);
    let path = inbox.root.join(A).to_string_lossy().into_owned();
    for id in [path.as_str(), "../x", ""] {
        for request in [turn_files(&[id], &[]), turn_files(&[A], &[id])] {
            assert_eq!(
                inbox.store.attach(&request).err().unwrap().reason,
                FailureReason::InvalidRequest,
                "{id}"
            );
        }
    }
    let many: Vec<String> = (0..wire::MAX_TURN_FILES)
        .map(|n| format!("44444444-4444-4444-8444-{n:012}"))
        .collect();
    let mut request = TurnFiles {
        files: vec![A.into()],
        earlier_files: many[1..].to_vec(),
    };
    // 同じ id は 1 つと数える。
    request.earlier_files.push(A.into());
    assert_eq!(inbox.store.attach(&request).unwrap().dirs.dirs.len(), 1);
    request.earlier_files.push(many[0].clone());
    let error = inbox.store.attach(&request).err().unwrap();
    assert!(error.message.contains("Too many"), "{}", error.message);
    assert!(inbox.store.lock().leases.is_empty());
}

#[tokio::test]
async fn the_request_decides_what_is_attached_and_its_paths_are_ignored() {
    let inbox = inbox();
    receive(&inbox.store, A);
    let attach = |payload: Value| {
        let store = inbox.store.clone();
        async move { attach_to_turn(store, &payload).await }
    };
    // 古い Host は何も付けない。
    let old = attach_to_turn(inbox.store.clone(), &json!({"route":{"driver":"claude"}}))
        .await
        .unwrap();
    assert_eq!(old.dirs, FileDirs::default());
    // Host が送ったパスは読まない。
    let attached = attach(json!({
        "files":[A],
        "file_dirs":{"root":"/","dirs":["/etc"]},
        "path":"/etc/passwd",
    }))
    .await
    .unwrap();
    assert_eq!(attached.dirs.dirs, [inbox.root.join(A)]);
    assert!(attach(json!({"files":"x"})).await.is_err());
    assert!(attach(json!({"files":[1]})).await.is_err());
    // openai の接続は、ファイルを読めない。
    let openai = json!({"route":{"driver":"openai"},"files":[A]});
    assert!(attach(openai).await.is_err());
    let earlier = json!({"route":{"driver":"openai.chat"},"earlier_files":[A]});
    assert_eq!(attach(earlier).await.unwrap().dirs, FileDirs::default());
    // 貸し出しを待つ間に取り消されても、借りたままにならない。
    drop(attached);
    let (held, ready) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let store = inbox.store.clone();
    let holder = std::thread::spawn(move || {
        let _disk = store.lock_disk();
        held.send(()).unwrap();
        let _ = released.recv_timeout(Duration::from_secs(10));
    });
    ready.recv().unwrap();
    let cancelled = tokio::time::timeout(Duration::from_millis(20), attach(json!({"files":[A]})));
    assert!(cancelled.await.is_err());
    release.send(()).unwrap();
    holder.join().unwrap();
    // 裏の貸し出しが終わると、結果と一緒に返る。
    tokio::time::timeout(Duration::from_secs(10), async {
        while inbox.store.remove(A).is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

/// 隔離実行は、Child の置き場のファイルを読めて書けない (Child の turn は今は隔離を使わない)。
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_isolated_run_can_read_but_not_write_a_received_file() {
    use kotoyose_runtime::isolation;
    if !isolation::bwrap_available() {
        return;
    }
    let inbox = inbox();
    let path = receive(&inbox.store, A);
    let attached = inbox.store.attach(&turn_files(&[A], &[])).unwrap();
    let file = path.display();
    let script = format!(
        "cat '{file}'; chmod u+w '{file}' 2>/dev/null; (echo x > '{file}') 2>/dev/null && echo written; true"
    );
    let output = isolation::isolated_command_in(
        "/bin/sh",
        &["-c".into(), script],
        None,
        None,
        kotoyose_domain::Surface::Write,
        None,
        &[],
        None,
        &attached.dirs,
    )
    .unwrap()
    .output()
    .await
    .unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "data");
    assert_eq!(fs::read(&path).unwrap(), b"data");
}

/// 偽の claude を通して、runner の turn の終わり方ごとに貸し出しが返ることを確かめる。
#[cfg(unix)]
mod turns {
    use super::*;
    use crate::{outbox::Outbox, runner::Event};

    /// 引数を `args` に書き、`mode` のとおりに終わる claude。
    fn fake_claude(home: &Path) {
        let script = home.join("fake-claude");
        let dir = home.display();
        crate::test_script::write_script(
            &script,
            format!(
                r#"#!/bin/sh
printf '%s\n' "$@" > '{dir}/args.tmp'
mv '{dir}/args.tmp' '{dir}/args'
read line
echo '{{"type":"control_response","response":{{"subtype":"success","request_id":"init","response":{{}}}}}}'
read line
case "$(cat '{dir}/mode')" in
  ok) echo '{{"type":"result","subtype":"success","is_error":false,"result":"done","session_id":"s"}}'; exec cat >/dev/null ;;
  fail) exit 1 ;;
  *) exec sleep 30 ;;
esac
"#
            ),
        );
        install(home, &script);
    }

    fn install(home: &Path, script: &Path) {
        fs::write(
            home.join("app.json"),
            json!({"provider_installs": {"claude-cli": {"source":"custom","custom_path":script}}})
                .to_string(),
        )
        .unwrap();
    }

    struct Runner {
        home: tempfile::TempDir,
        pipe: Outbox,
        events: mpsc::Receiver<Event>,
        task: tokio::task::JoinHandle<()>,
    }

    async fn runner(store: Arc<FileStore>) -> Runner {
        let home = tempfile::tempdir().unwrap();
        // 受け取りを切った後でも、持っているファイルは見せる。
        fs::write(
            home.path().join("policy.json"),
            json!({"workspace_roots":[home.path()],"adapters":["claude"],"mcp":{},"receive_files":false})
                .to_string(),
        )
        .unwrap();
        fake_claude(home.path());
        let pipe = Outbox::default();
        let (sender, events) = mpsc::channel(64);
        let task = tokio::task::spawn_local(crate::native_runner::serve(
            home.path().to_owned(),
            pipe.clone(),
            sender,
            "ab".repeat(32),
            None,
            Arc::default(),
            store,
        ));
        let mut runner = Runner {
            home,
            pipe,
            events,
            task,
        };
        assert_eq!(runner.next().await.envelope.kind, "runner_ready");
        runner.pipe.enable_data(true);
        runner
    }

    impl Runner {
        async fn next(&mut self) -> Frame {
            match tokio::time::timeout(Duration::from_secs(10), self.events.recv())
                .await
                .expect("frame timeout")
                .expect("runner closed")
            {
                Event::Read(Ok(Some(frame))) => frame,
                _ => panic!("unexpected runner event"),
            }
        }

        fn start(&self, stream: u32, mode: &str, files: &[&str], earlier: &[&str]) {
            fs::write(self.home.path().join("mode"), mode).unwrap();
            let _ = fs::remove_file(self.home.path().join("args"));
            let mut payload = json!({
                "route":{"driver":"claude","model":"m"},
                "cwd":self.home.path(),
                "prompt":{"text":"hello"},
            });
            turn_files(files, earlier).add_to(payload.as_object_mut().unwrap());
            assert!(self.pipe.push(Frame::new(stream, "turn", payload)));
        }

        /// stream が終わるまで読み、(終わりのフレームの kind, 本文) を返す。
        async fn finish(&mut self) -> (String, String) {
            let mut last = (String::new(), String::new());
            loop {
                let frame = self.next().await;
                if frame.envelope.kind == "runner_stream_done" {
                    return last;
                }
                last = (frame.envelope.kind.clone(), frame.body.to_string());
            }
        }

        /// claude の起動を待ち、`--add-dir` の値を返す。
        async fn added_dirs(&self) -> Vec<PathBuf> {
            let args = self.home.path().join("args");
            until("claude starts", || args.exists()).await;
            let args = fs::read_to_string(args).unwrap();
            let lines: Vec<_> = args.lines().collect();
            lines
                .windows(2)
                .filter(|pair| pair[0] == "--add-dir")
                .map(|pair| PathBuf::from(pair[1]))
                .collect()
        }
    }

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect(what);
    }

    /// Host は終わりを受け取るとすぐにファイルを消すことがあるので、終わりを送り終える前に返す。
    #[tokio::test]
    async fn the_files_are_returned_before_the_end_of_the_turn_is_sent() {
        let inbox = inbox();
        receive(&inbox.store, A);
        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join("policy.json"),
            json!({"workspace_roots":[home.path()],"adapters":["claude"],"mcp":{}}).to_string(),
        )
        .unwrap();
        fake_claude(home.path());
        fs::write(home.path().join("mode"), "ok").unwrap();
        let mut payload = json!({
            "route":{"driver":"claude","model":"m"},
            "cwd":home.path(),
            "prompt":{"text":"hello"},
        });
        turn_files(&[A], &[]).add_to(payload.as_object_mut().unwrap());
        let frame = Frame::new(2, "turn", payload);
        // 受け口を埋めておくと、終わりの送信で止まる。
        let (sender, mut events) = mpsc::channel(1);
        sender.try_send(Event::Read(Ok(None))).unwrap();
        let (_input, inputs) = mpsc::channel(1);
        let auth_failures = Default::default();
        let fingerprint = "ab".repeat(32);
        let work = crate::native_runner::execute(
            home.path(),
            &fingerprint,
            &frame,
            &sender,
            Arc::default(),
            Arc::default(),
            Arc::default(),
            inputs,
            None,
            &auth_failures,
            inbox.store.clone(),
        );
        let args = home.path().join("args");
        let returned = async {
            until("claude starts", || args.exists()).await;
            until("the lease is returned", || {
                inbox.store.lock().leases.is_empty()
            })
            .await;
        };
        tokio::select! {
            result = work => panic!("the end of the turn was sent: {result:?}"),
            () = returned => {}
        }
        events.close();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_turn_sees_its_files_and_returns_them_however_it_ends() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let inbox = inbox();
                receive(&inbox.store, A);
                receive(&inbox.store, B);
                let leased = || inbox.store.lock().leases.len();
                let mut runner = runner(inbox.store.clone()).await;
                let cwd = runner.home.path().to_owned();
                let shown = [cwd.clone(), inbox.root.join(A), inbox.root.join(B)];

                // 取り消し。動いている間は消せない。
                runner.start(2, "hang", &[A], &[B, C]);
                assert_eq!(runner.added_dirs().await, shown);
                assert_eq!(
                    inbox.store.remove(A).unwrap_err().reason,
                    FailureReason::InUse
                );
                assert!(runner.pipe.priority(Frame::new(2, "cancel", json!({}))));
                runner.finish().await;
                assert_eq!(leased(), 0);

                // 正常な完了と、CLI の失敗。終わりのフレームを受けた時点で返っている。
                for (stream, mode, terminal) in [(3, "ok", "result"), (4, "fail", "error")] {
                    runner.start(stream, mode, &[A], &[B]);
                    loop {
                        let frame = runner.next().await;
                        if matches!(frame.envelope.kind.as_str(), "result" | "error") {
                            assert_eq!(frame.envelope.kind, terminal, "{}", frame.body);
                            break;
                        }
                    }
                    assert_eq!(leased(), 0, "{mode}");
                    runner.finish().await;
                }

                // CLI を起動できない。
                install(&cwd, &cwd.join("missing"));
                runner.start(5, "ok", &[A], &[]);
                assert_eq!(runner.finish().await.0, "error");
                assert_eq!(leased(), 0);

                // 要るファイルが無ければ、CLI を起動せずに失敗する。
                fake_claude(&cwd);
                runner.start(6, "ok", &[A, C], &[]);
                let (kind, body) = runner.finish().await;
                assert_eq!(kind, "error");
                assert!(body.contains("no longer on this computer"), "{body}");
                assert!(!cwd.join("args").exists());
                assert_eq!(leased(), 0);

                // 切断と runner の停止は、runner の task ごと捨てる。
                runner.start(7, "hang", &[A], &[]);
                runner.added_dirs().await;
                assert_eq!(leased(), 1);
                runner.task.abort();
                until("the lease is returned", || leased() == 0).await;
                inbox.store.remove(A).unwrap();
            })
            .await;
    }
}
