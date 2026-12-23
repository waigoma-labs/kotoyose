//! 実プロセスを起動する試験 (Linux: `/proc` と bwrap を使う)。どの試験も `Fixture` が終わりに `purge` で後始末し、
//! 動かす `sleep` は短い上限で終わるので、失敗しても長く残らない。
use super::*;
use std::time::Instant;

pub(super) const OWNER: &str = "admin";
pub(super) const KEY: &str = "conversation";

struct Fixture {
    commands: Commands,
    work: Arc<WorkGauge>,
    /// コマンドの作業フォルダ。
    dir: tempfile::TempDir,
    /// 出力の置き場の親 (状態フォルダの代わり)。
    state: tempfile::TempDir,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.commands.purge();
    }
}

fn fixture(limits: Limits) -> Fixture {
    let work = Arc::<WorkGauge>::default();
    let state = tempfile::tempdir().unwrap();
    Fixture {
        commands: Commands::with_limits(work.clone(), limits, state.path().join("commands")),
        work,
        dir: tempfile::tempdir().unwrap(),
        state,
    }
}

/// 小さい上限 (試験を速く終わらせる)。
pub(super) fn small() -> Limits {
    Limits {
        output_bytes: 64 * 1024,
        default_timeout: Duration::from_secs(30),
        max_timeout: Duration::from_secs(60),
        per_conversation: 4,
        per_owner: 8,
        per_host: 16,
        retention: Duration::from_secs(3600),
        retained_per_conversation_bytes: 64 * 1024 * 1024,
        retained_host_bytes: 256 * 1024 * 1024,
    }
}

impl Fixture {
    fn request(&self, key: &str, command: &str) -> StartRequest {
        StartRequest {
            owner: OWNER.into(),
            key: key.into(),
            command: command.into(),
            label: None,
            root: self.dir.path().canonicalize().unwrap(),
            cwd: self.dir.path().canonicalize().unwrap(),
            place: RunPlace::Local,
            timeout: None,
            secrets: Vec::new(),
        }
    }

    fn start(&self, command: &str) -> String {
        self.commands.start(self.request(KEY, command)).unwrap().id
    }

    /// 終わるまで待って、最後の状態を返す。
    async fn finished(&self, id: &str) -> Snapshot {
        let snapshot = self
            .commands
            .status(OWNER, KEY, id, TAIL_MAX, Some(Duration::from_secs(20)))
            .await
            .expect("known command");
        assert_ne!(snapshot.status, Status::Running, "{}", snapshot.command);
        snapshot
    }
}

fn alive(pid: u32) -> bool {
    // ゾンビは生きていないものとして数える (親が回収するまでの間)。
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, rest)| !rest.starts_with('Z'))
    })
}

/// ファイルに書かれた pid が現れるまで待つ。
async fn pid_in(path: &Path) -> u32 {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse()
        {
            return pid;
        }
        assert!(Instant::now() < until, "the pid file never appeared");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn gone(pid: u32) {
    let until = Instant::now() + Duration::from_secs(10);
    while alive(pid) {
        assert!(Instant::now() < until, "process {pid} is still alive");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn runs_in_the_cwd_with_merged_output_and_an_exit_code() {
    let f = fixture(small());
    let id = f.start("pwd; echo out; echo err >&2; exit 3");
    let done = f.finished(&id).await;
    assert_eq!(done.status, Status::Exited);
    let value = done.json();
    assert_eq!(value["exit_code"], 3);
    let tail = value["output_tail"].as_str().unwrap();
    let cwd = f.dir.path().canonicalize().unwrap();
    assert_eq!(tail, format!("{}\nout\nerr\n", cwd.display()));
    assert_eq!(value["output_bytes"], tail.len());
    assert_eq!(value["truncated"], false);
    assert!(value["ended_at"].is_string());
    assert_eq!(value["place"], "local");
}

#[tokio::test]
async fn stdin_is_closed_and_the_environment_is_minimal() {
    let f = fixture(small());
    // stdin は /dev/null。cat は待たずに終わる。cargo が試験へ渡す CARGO_* は引き継がない。
    let id = f.start("cat; echo done; env | grep -c '^CARGO_' || true; echo path=${PATH:+set}");
    let done = f.finished(&id).await;
    let tail = done.json()["output_tail"].as_str().unwrap().to_owned();
    assert_eq!(tail, "done\n0\npath=set\n");
}

#[tokio::test]
async fn output_past_the_cap_drops_the_head_and_marks_truncated() {
    let f = fixture(small());
    // 200 KiB を出して最後に目印。保存の上限は 64 KiB。
    let id = f.start("head -c 204800 /dev/zero | tr '\\0' 'a'; echo; echo THE-END");
    let done = f.finished(&id).await;
    let value = done.json();
    assert_eq!(value["status"], "exited");
    assert_eq!(value["truncated"], true);
    assert_eq!(value["output_bytes"], 204800 + 1 + "THE-END\n".len());
    let tail = value["output_tail"].as_str().unwrap();
    assert!(tail.ends_with("aaaa\nTHE-END\n"));
    assert!(tail.len() <= TAIL_MAX);
    let entry = f.commands.find(OWNER, KEY, &id).unwrap();
    assert!(entry.output.stored() <= small().output_bytes);
}

#[tokio::test]
async fn the_tail_is_capped_and_cut_at_a_character_boundary() {
    let f = fixture(small());
    let id = f.start("i=0; while [ $i -lt 5000 ]; do printf 'あいう'; i=$((i+1)); done");
    f.finished(&id).await;
    let snapshot = f
        .commands
        .status(OWNER, KEY, &id, 1000, None)
        .await
        .unwrap();
    let tail = snapshot.tail.unwrap();
    assert!(tail.len() <= 1000 && tail.len() >= 997);
    assert!(!tail.contains('\u{FFFD}'), "no broken characters");
    let none = f.commands.status(OWNER, KEY, &id, 0, None).await.unwrap();
    assert_eq!(none.tail.unwrap(), "");
}

#[tokio::test]
async fn secrets_are_redacted_from_the_tail_and_the_command() {
    let f = fixture(small());
    let secret = concat!("sk-", "secret-value-1234567890");
    let mut request = f.request(KEY, &format!("echo {secret}"));
    request.secrets = vec![secret.into()];
    request.label = Some(format!("label {secret}"));
    let id = f.commands.start(request).unwrap().id;
    let value = f.finished(&id).await.json();
    let text = value.to_string();
    assert!(!text.contains(secret), "{text}");
    assert_eq!(value["output_tail"], "[REDACTED]\n");
    assert_eq!(value["command"], "echo [REDACTED]");
    assert_eq!(value["label"], "label [REDACTED]");
}

#[tokio::test]
async fn the_run_limit_stops_the_command_and_its_background_processes() {
    let f = fixture(small());
    let pid_file = f.dir.path().join("pid");
    let mut request = f.request(KEY, "sleep 55 & echo $! > pid; wait");
    request.timeout = Some(Duration::from_secs(2));
    let id = f.commands.start(request).unwrap().id;
    let background = pid_in(&pid_file).await;
    assert!(alive(background));
    let began = Instant::now();
    let done = f.finished(&id).await;
    assert_eq!(done.status, Status::Timeout);
    assert!(
        began.elapsed() >= Duration::from_secs(1),
        "the limit is what stopped it"
    );
    assert!(began.elapsed() < Duration::from_secs(15));
    gone(background).await;
}

#[tokio::test]
async fn cancel_stops_the_whole_process_group_and_is_idempotent() {
    let f = fixture(small());
    let pid_file = f.dir.path().join("pid");
    let id = f.start("sleep 55 & echo $! > pid; sleep 55; echo not-reached");
    let background = pid_in(&pid_file).await;
    let cancelled = f
        .commands
        .cancel(OWNER, KEY, &id, TAIL_DEFAULT, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(cancelled.status, Status::Killed);
    assert_eq!(cancelled.json()["exit_code"], Value::Null);
    gone(background).await;
    // 終わったあとの取消は状態をそのまま返す。
    let again = f
        .commands
        .cancel(OWNER, KEY, &id, TAIL_DEFAULT, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(again.status, Status::Killed);
    assert!(
        !again.json()["output_tail"]
            .as_str()
            .unwrap()
            .contains("not-reached")
    );
}

#[tokio::test]
async fn a_command_that_ends_does_not_leave_background_processes() {
    let f = fixture(small());
    let pid_file = f.dir.path().join("pid");
    let id = f.start("sleep 55 & echo $! > pid; echo parent-done");
    let background = pid_in(&pid_file).await;
    let done = f.finished(&id).await;
    assert_eq!(done.status, Status::Exited);
    assert!(
        done.json()["output_tail"]
            .as_str()
            .unwrap()
            .contains("parent-done")
    );
    gone(background).await;
}

#[tokio::test]
async fn draining_stops_running_commands_as_lost_and_refuses_new_ones() {
    let f = fixture(small());
    let pid_file = f.dir.path().join("pid");
    let id = f.start("sleep 55 & echo $! > pid; wait");
    let background = pid_in(&pid_file).await;
    f.work.drain(true);
    assert_eq!(
        f.commands.start(f.request(KEY, "echo no")).unwrap_err(),
        StartError::Draining
    );
    let done = f.finished(&id).await;
    assert_eq!(done.status, Status::Lost);
    gone(background).await;
    assert_eq!(f.commands.running(), 0);
}

#[tokio::test]
async fn stop_all_stops_everything_on_shutdown() {
    let f = fixture(small());
    let pid_file = f.dir.path().join("pid");
    let id = f.start("sleep 55 & echo $! > pid; wait");
    let background = pid_in(&pid_file).await;
    f.commands.stop_all();
    assert_eq!(f.finished(&id).await.status, Status::Lost);
    gone(background).await;
}

/// 見張りの task が動き出す前に止めても (pid は起動の時点で記録している)、プロセスが残らない。
#[tokio::test]
async fn stop_all_right_after_start_stops_the_process_before_the_watcher_ever_ran() {
    let f = fixture(small());
    let marker = marker();
    f.start(&format!(": {marker}; sleep 55"));
    // ここまで一度も await していない (current_thread では見張りはまだ動いていない)。
    f.commands.stop_all();
    no_process_with(&marker).await;
}

#[tokio::test]
async fn concurrency_limits_count_running_commands_per_conversation_and_host() {
    let limits = Limits {
        per_conversation: 2,
        per_host: 3,
        ..small()
    };
    let f = fixture(limits);
    let first = f.start("sleep 55");
    let _second = f.start("sleep 55");
    assert_eq!(
        f.commands.start(f.request(KEY, "echo")).unwrap_err(),
        StartError::ConversationLimit(2)
    );
    // 別の会話は数えない。ただし Host 全体の上限には届く。
    f.commands.start(f.request("other", "sleep 55")).unwrap();
    assert_eq!(
        f.commands.start(f.request("other", "echo")).unwrap_err(),
        StartError::HostLimit(3)
    );
    // 終わったものは数えない。
    f.commands
        .cancel(OWNER, KEY, &first, 0, Duration::from_secs(10))
        .await
        .unwrap();
    let id = f.start("echo again");
    assert_eq!(f.finished(&id).await.status, Status::Exited);
}

#[tokio::test]
async fn the_owner_limit_spans_conversations() {
    let f = fixture(Limits {
        per_owner: 2,
        ..small()
    });
    f.commands.start(f.request("a", "sleep 55")).unwrap();
    f.commands.start(f.request("b", "sleep 55")).unwrap();
    assert_eq!(
        f.commands.start(f.request("c", "echo")).unwrap_err(),
        StartError::OwnerLimit(2)
    );
    // 別の持ち主は数えない。
    let mut other = f.request("c", "echo");
    other.owner = "someone-else".into();
    f.commands.start(other).unwrap();
    assert_eq!(Limits::default().per_owner, 8);
}

#[tokio::test]
async fn the_run_limit_is_validated_and_defaults_apply() {
    let f = fixture(small());
    let mut request = f.request(KEY, "echo");
    request.timeout = Some(Duration::from_secs(61));
    assert_eq!(
        f.commands.start(request).unwrap_err(),
        StartError::TimeoutRange(Duration::from_secs(60))
    );
    let mut request = f.request(KEY, "echo");
    request.timeout = Some(Duration::ZERO);
    assert!(matches!(
        f.commands.start(request),
        Err(StartError::TimeoutRange(_))
    ));
    // 既定の上限は計画どおり。
    let defaults = Limits::default();
    assert_eq!(defaults.output_bytes, 8 * 1024 * 1024);
    assert_eq!(defaults.default_timeout, Duration::from_secs(3600));
    assert_eq!(defaults.max_timeout, Duration::from_secs(86400));
    assert_eq!((defaults.per_conversation, defaults.per_host), (4, 16));
    assert_eq!(defaults.retained_per_conversation_bytes, 64 * 1024 * 1024);
    assert_eq!(defaults.retained_host_bytes, 256 * 1024 * 1024);
    assert_eq!(defaults.retention, Duration::from_secs(86400));
}

#[tokio::test]
async fn bad_commands_are_refused_before_anything_starts() {
    let f = fixture(small());
    assert_eq!(
        f.commands.start(f.request(KEY, "  \n ")).unwrap_err(),
        StartError::EmptyCommand
    );
    let long = "x".repeat(COMMAND_MAX_BYTES + 1);
    assert_eq!(
        f.commands.start(f.request(KEY, &long)).unwrap_err(),
        StartError::CommandTooLong
    );
    assert_eq!(f.commands.running(), 0);
    assert!(f.commands.list(OWNER, KEY).is_empty());
}

#[tokio::test]
async fn commands_belong_to_their_conversation() {
    let f = fixture(small());
    let id = f.start("echo mine");
    f.finished(&id).await;
    assert!(
        f.commands
            .status(OWNER, "other", &id, 0, None)
            .await
            .is_none()
    );
    assert!(
        f.commands
            .status("someone", KEY, &id, 0, None)
            .await
            .is_none()
    );
    assert!(
        f.commands
            .cancel(OWNER, "other", &id, 0, Duration::ZERO)
            .await
            .is_none()
    );
    assert!(f.commands.list(OWNER, "other").is_empty());
    assert_eq!(f.commands.list(OWNER, KEY).len(), 1);
    assert!(f.commands.list(OWNER, KEY)[0].tail.is_none());
}

#[tokio::test]
async fn status_waits_for_the_end_up_to_the_given_time() {
    let f = fixture(small());
    let id = f.start("sleep 55");
    let began = Instant::now();
    let waiting = f
        .commands
        .status(OWNER, KEY, &id, 0, Some(Duration::from_millis(300)))
        .await
        .unwrap();
    assert_eq!(waiting.status, Status::Running);
    assert!(began.elapsed() >= Duration::from_millis(250));
    let quick = f.start("echo quick");
    let began = Instant::now();
    let done = f
        .commands
        .status(OWNER, KEY, &quick, 0, Some(Duration::from_secs(20)))
        .await
        .unwrap();
    assert_eq!(done.status, Status::Exited);
    assert!(began.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn finished_commands_are_dropped_after_the_retention_and_their_output_with_them() {
    let f = fixture(small());
    let id = f.start("echo kept");
    f.finished(&id).await;
    let running = f.start("sleep 55");
    let entry = f.commands.find(OWNER, KEY, &id).unwrap();
    let output_dir = entry._dir.0.clone();
    drop(entry);
    assert!(output_dir.exists());
    // 時刻を渡して判定する (実時間を待たない)。保持の時間の手前では残る。
    let retention = chrono::Duration::from_std(small().retention).unwrap();
    assert_eq!(
        f.commands
            .sweep(Utc::now() + retention - chrono::Duration::seconds(60)),
        0
    );
    assert!(f.commands.status(OWNER, KEY, &id, 0, None).await.is_some());
    assert_eq!(
        f.commands
            .sweep(Utc::now() + retention + chrono::Duration::seconds(60)),
        1
    );
    assert!(f.commands.status(OWNER, KEY, &id, 0, None).await.is_none());
    assert!(
        !output_dir.exists(),
        "the output folder goes with the entry"
    );
    // 実行中は保持の対象外。
    assert!(
        f.commands
            .status(OWNER, KEY, &running, 0, None)
            .await
            .is_some()
    );
}

#[tokio::test]
async fn retained_output_is_bounded_per_conversation_and_per_host_oldest_first() {
    // 1 本の出力は約 3000 バイト。会話ごとは 2 本ぶん、Host 全体は 3 本ぶんまで。
    let f = fixture(Limits {
        retained_per_conversation_bytes: 7_000,
        retained_host_bytes: 10_000,
        ..small()
    });
    let big = "head -c 3000 /dev/zero | tr '\\0' 'x'";
    let mut mine = Vec::new();
    for _ in 0..3 {
        let id = f.start(big);
        f.finished(&id).await;
        mine.push(id);
        // 終了時刻の順を確実にする。
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut theirs = Vec::new();
    for _ in 0..2 {
        let id = f.commands.start(f.request("other", big)).unwrap().id;
        loop {
            let snapshot = f
                .commands
                .status(OWNER, "other", &id, 0, Some(Duration::from_secs(20)))
                .await
                .unwrap();
            if snapshot.status != Status::Running {
                break;
            }
        }
        theirs.push(id);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    f.commands.sweep(Utc::now());
    let has = |key: &str, id: &String| f.commands.find(OWNER, key, id).is_some();
    // 会話ごと: 3 本のうち一番古い 1 本が消える (9000 > 7000 → 6000)。
    assert!(!has(KEY, &mine[0]));
    // Host 全体: 残りは 4 本で 12000 > 10000。全体で一番古い (mine[1]) がさらに消える。
    assert!(!has(KEY, &mine[1]));
    assert!(has(KEY, &mine[2]) && has("other", &theirs[0]) && has("other", &theirs[1]));
    // 実行中のものは消さない。
    let running = f.start("sleep 55");
    f.commands.sweep(Utc::now());
    assert!(has(KEY, &running));
}

#[tokio::test]
async fn output_lives_in_a_private_folder_under_the_state_dir() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture(small());
    let id = f.start("echo hi");
    f.finished(&id).await;
    let base = f.state.path().join("commands");
    let root = f.commands.store_root();
    assert_eq!(root.parent().unwrap(), base);
    let own = root.join(&id);
    for dir in [&base, &root, &own] {
        assert_eq!(
            std::fs::metadata(dir).unwrap().permissions().mode() & 0o777,
            0o700,
            "{}",
            dir.display()
        );
    }
    let log = std::fs::read_dir(&own).unwrap().next().unwrap().unwrap();
    assert_eq!(std::fs::read_to_string(log.path()).unwrap(), "hi\n");
}

/// 持ち主のいない Host の置き場 (ロックファイルだけがあり、flock は持たれていない) を、出力つきで作る。
fn dead_host_with(base: &Path, hex: &str, command_id: &str) -> PathBuf {
    let root = base.join(format!("host_{hex}"));
    std::fs::create_dir_all(root.join(command_id)).unwrap();
    std::fs::write(root.join(".lock"), "").unwrap();
    std::fs::write(root.join(command_id).join("output-0.log"), "old").unwrap();
    root
}

#[tokio::test]
async fn startup_sweep_removes_only_what_a_dead_host_left_and_never_other_data() {
    let f = fixture(small());
    let id = f.start("echo hi");
    f.finished(&id).await;
    let base = f.state.path().join("commands");
    let own = f.commands.store_root().join(&id);
    // 置き場の親にある、ほかのデータ (誤った `KOTOYOSE_COMMANDS_DIR` を想定): 消えない。
    std::fs::write(base.join("stray-file"), "x").unwrap();
    std::fs::create_dir_all(base.join("cmd_stale")).unwrap();
    std::fs::create_dir_all(base.join("cmd_0123456789abcdef")).unwrap();
    std::fs::create_dir_all(base.join("photos")).unwrap();
    // 前の実行 (Host がいない): `cmd_<hex>` だけ消え、置き場も空になって消える。
    let dead = dead_host_with(&base, "0123456789abcdef", "cmd_fedcba9876543210");
    // 別の Host が生きている (同じ HOME): 出力を消さない。
    let other = Commands::with_limits(f.work.clone(), small(), base.clone());
    let mut request = f.request("other", "echo theirs");
    request.owner = "someone".into();
    let theirs = other.start(request).unwrap().id;
    assert_eq!(
        other.sweep_leftovers(),
        1,
        "the dead host is swept by whoever starts first"
    );
    assert!(!dead.exists());
    // 生きている相手の置き場には触らない (どちらの側からも)。いまの実行の分も消さない。
    assert_eq!(f.commands.sweep_leftovers(), 0);
    assert_eq!(other.sweep_leftovers(), 0);
    assert!(own.is_dir(), "the live entry keeps its output");
    assert!(other.store_root().join(&theirs).is_dir());
    for kept in ["stray-file", "cmd_stale", "cmd_0123456789abcdef", "photos"] {
        assert!(base.join(kept).exists(), "{kept}");
    }
    other.purge();
}

#[tokio::test]
async fn a_sweep_never_touches_the_hosts_own_folder_while_commands_start() {
    let f = fixture(small());
    let commands = Arc::new(Commands::with_limits(
        f.work.clone(),
        small(),
        f.state.path().join("commands"),
    ));
    let sweeping = commands.clone();
    let sweeper =
        std::thread::spawn(move || (0..300).map(|_| sweeping.sweep_leftovers()).sum::<usize>());
    for _ in 0..6 {
        let id = commands.start(f.request(KEY, "echo hi")).unwrap().id;
        let done = commands
            .status(OWNER, KEY, &id, TAIL_MAX, Some(Duration::from_secs(20)))
            .await
            .unwrap();
        assert_eq!(done.status, Status::Exited);
        assert_eq!(done.json()["output_tail"], "hi\n");
    }
    assert_eq!(sweeper.join().unwrap(), 0);
    commands.purge();
}

#[cfg(unix)]
#[tokio::test]
async fn an_unusable_output_folder_refuses_commands_with_a_clear_message() {
    use std::os::unix::fs::{DirBuilderExt, symlink};
    let temp = tempfile::tempdir().unwrap();
    let real = temp.path().join("real");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&real)
        .unwrap();
    let loose = temp.path().join("loose");
    std::fs::DirBuilder::new()
        .mode(0o755)
        .create(&loose)
        .unwrap();
    std::fs::set_permissions(&loose, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    symlink(&real, temp.path().join("link")).unwrap();
    for (name, reason) in [("link", "symbolic link"), ("loose", "0755")] {
        let f = fixture(small());
        let commands = Commands::with_limits(f.work.clone(), small(), temp.path().join(name));
        let error = commands.start(f.request(KEY, "echo hi")).unwrap_err();
        let message = error.to_string();
        assert!(matches!(error, StartError::Storage(_)), "{name}");
        assert!(message.contains(reason), "{message}");
        assert!(message.contains("KOTOYOSE_COMMANDS_DIR"), "{message}");
        // 断ったら、何も動かさず、数にも残さず、掃除も何もしない。
        assert_eq!(commands.running(), 0);
        assert_eq!(f.work.count(), 0);
        assert_eq!(commands.sweep_leftovers(), 0);
    }
    assert_eq!(std::fs::read_dir(&real).unwrap().count(), 0);
}

#[tokio::test]
async fn a_new_command_is_refused_while_a_normal_update_waits_for_work() {
    let f = fixture(small());
    f.work.set_update_waiting(true);
    let error = f.commands.start(f.request(KEY, "echo hi")).unwrap_err();
    assert_eq!(error, StartError::UpdateWaiting);
    assert!(error.to_string().contains("waiting to apply a Host update"));
    // 数にも置き場にも残らない。待ちが終われば (取り消されれば) 始められる。
    assert_eq!(f.work.count(), 0);
    assert!(f.commands.list(OWNER, KEY).is_empty());
    f.work.set_update_waiting(false);
    let id = f.start("echo hi");
    assert_eq!(f.finished(&id).await.status, Status::Exited);
}

#[tokio::test]
async fn a_running_command_holds_the_work_gauge_so_a_normal_update_waits() {
    let f = fixture(small());
    assert_eq!(f.work.count(), 0);
    let id = f.start("sleep 55");
    assert_eq!(f.work.count(), 1);
    // 通常の更新 (`drain_if_idle`) は、実行中のコマンドがあるうちは始まらない。
    assert!(!f.work.drain_if_idle(|| true));
    assert!(!f.work.is_draining());
    assert_eq!(
        f.commands
            .status(OWNER, KEY, &id, 0, None)
            .await
            .unwrap()
            .status,
        Status::Running
    );
    f.commands
        .cancel(OWNER, KEY, &id, 0, Duration::from_secs(10))
        .await
        .unwrap();
    // 終わったあとは数に残らず、更新が進める。
    let until = Instant::now() + Duration::from_secs(5);
    while f.work.count() != 0 {
        assert!(Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(f.work.drain_if_idle(|| true));
}

#[tokio::test]
async fn a_drain_that_is_taken_back_before_it_is_seen_does_not_kill() {
    let f = fixture(small());
    let id = f.start("sleep 55");
    // 見張りが動く前に取りやめれば (install の失敗で戻す場合)、止めない。
    f.work.drain(true);
    f.work.drain(false);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        f.commands
            .status(OWNER, KEY, &id, 0, None)
            .await
            .unwrap()
            .status,
        Status::Running
    );
}

#[tokio::test]
async fn a_failed_start_leaves_nothing_behind() {
    let f = fixture(small());
    let mut request = f.request(KEY, "echo");
    request.cwd = f.dir.path().join("missing");
    assert!(matches!(
        f.commands.start(request),
        Err(StartError::Spawn(_))
    ));
    assert_eq!(f.commands.running(), 0);
    assert!(f.commands.list(OWNER, KEY).is_empty());
}

#[test]
fn cwd_is_resolved_inside_the_root_only() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("sub/deeper")).unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("escape")).unwrap();
    let canonical = root.path().canonicalize().unwrap();
    assert_eq!(resolve_cwd(root.path(), None), Some(canonical.clone()));
    assert_eq!(
        resolve_cwd(root.path(), Some("  ")),
        Some(canonical.clone())
    );
    assert_eq!(
        resolve_cwd(root.path(), Some("sub")),
        Some(canonical.join("sub"))
    );
    assert_eq!(
        resolve_cwd(root.path(), Some("sub/./deeper")),
        Some(canonical.join("sub/deeper"))
    );
    let absolute = canonical.join("sub");
    assert_eq!(
        resolve_cwd(root.path(), Some(absolute.to_str().unwrap())),
        Some(absolute)
    );
    // 外へ出るものは断る: ..、絶対パス、外を指す symlink、兄弟の名前の取り違え、存在しないもの、ファイル。
    std::fs::write(root.path().join("file"), "x").unwrap();
    let sibling = format!("{}-sibling", canonical.display());
    std::fs::create_dir_all(&sibling).unwrap();
    for bad in [
        "..",
        "sub/../..",
        "/",
        "/etc",
        outside.path().to_str().unwrap(),
        "escape",
        "escape/..",
        sibling.as_str(),
        "missing",
        "file",
    ] {
        assert_eq!(resolve_cwd(root.path(), Some(bad)), None, "{bad}");
    }
    std::fs::remove_dir_all(sibling).unwrap();
}

/// 試験ごとに一意な目印 (スクリプトに入れ、`/proc` で探す)。
fn marker() -> String {
    format!("kotoyose-test-{}", uuid::Uuid::new_v4().simple())
}

/// 目印を含むコマンドラインのプロセスの数 (自分自身は数えない)。
fn processes_with(marker: &str) -> usize {
    let me = std::process::id().to_string();
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy() != me)
        .filter_map(|entry| std::fs::read(entry.path().join("cmdline")).ok())
        .filter(|cmdline| String::from_utf8_lossy(cmdline).contains(marker))
        .count()
}

async fn no_process_with(marker: &str) {
    let until = Instant::now() + Duration::from_secs(10);
    while processes_with(marker) > 0 {
        assert!(
            Instant::now() < until,
            "processes with {marker} are still alive"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// bwrap が無い環境では何もしない。ある環境では、隔離が起動できなければ失敗にする。
fn sandbox() -> bool {
    let available = kotoyose_runtime::isolation::bwrap_available();
    if !available {
        eprintln!("bwrap is not available; skipping");
    }
    available
}

#[tokio::test]
async fn an_isolated_command_runs_in_the_sandbox_and_is_stopped_with_it() {
    if !sandbox() {
        return;
    }
    let f = fixture(small());
    let cwd = f.dir.path().canonicalize().unwrap();
    let mut request = f.request(
        KEY,
        "echo sandboxed; pwd; ls -d \"$HOME\"/.ssh \"$HOME\"/.claude 2>/dev/null | wc -l; echo hi > made",
    );
    request.place = RunPlace::Isolated(Surface::Write);
    let id = f.commands.start(request).unwrap().id;
    let value = f.finished(&id).await.json();
    assert_eq!(value["exit_code"], 0, "{value}");
    // 作業フォルダが見え、ホームの資格情報 (~/.ssh など) は見えない。作業フォルダは書き込める。
    assert_eq!(
        value["output_tail"],
        format!("sandboxed\n{}\n0\n", cwd.display())
    );
    assert_eq!(value["place"], "isolated");
    assert!(cwd.join("made").exists());
    // 取消で、目印のあるプロセス (bwrap・sh・sleep) が Host から消える。
    let marker = marker();
    let mut request = f.request(KEY, &format!(": {marker}; sleep 55 & wait"));
    request.place = RunPlace::Isolated(Surface::Write);
    let id = f.commands.start(request).unwrap().id;
    let until = Instant::now() + Duration::from_secs(10);
    while processes_with(&marker) == 0 {
        assert!(Instant::now() < until, "the sandbox never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let cancelled = f
        .commands
        .cancel(OWNER, KEY, &id, 0, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(cancelled.status, Status::Killed);
    no_process_with(&marker).await;
}

#[tokio::test]
async fn an_isolated_command_is_stopped_by_the_run_limit_and_by_drain() {
    if !sandbox() {
        return;
    }
    let f = fixture(small());
    let timed = marker();
    let mut request = f.request(KEY, &format!(": {timed}; sleep 55"));
    request.place = RunPlace::Isolated(Surface::Write);
    request.timeout = Some(Duration::from_secs(2));
    let id = f.commands.start(request).unwrap().id;
    assert_eq!(f.finished(&id).await.status, Status::Timeout);
    no_process_with(&timed).await;
    let drained = marker();
    let mut request = f.request(KEY, &format!(": {drained}; sleep 55"));
    request.place = RunPlace::Isolated(Surface::Write);
    let id = f.commands.start(request).unwrap().id;
    let until = Instant::now() + Duration::from_secs(10);
    while processes_with(&drained) == 0 {
        assert!(Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    f.work.drain(true);
    assert_eq!(f.finished(&id).await.status, Status::Lost);
    no_process_with(&drained).await;
}

#[tokio::test]
async fn a_read_surface_sandbox_cannot_write_the_working_folder() {
    if !sandbox() {
        return;
    }
    let f = fixture(small());
    let mut request = f.request(KEY, "echo x > made 2>&1; echo status=$?");
    request.place = RunPlace::Isolated(Surface::Read);
    let id = f.commands.start(request).unwrap().id;
    let value = f.finished(&id).await.json();
    assert!(
        value["output_tail"]
            .as_str()
            .unwrap()
            .contains("Read-only file system"),
        "{value}"
    );
    assert!(!f.dir.path().join("made").exists());
}

/// 検査のあとに、選んだサブフォルダを symlink に差し替えられても、sandbox は作業フォルダ (root) だけを bind
/// するので、外へは出られない (以前は検査済みのサブフォルダを bind の元にしていて、差し替えで外が見えた)。
#[tokio::test]
async fn swapping_the_checked_subfolder_for_a_symlink_cannot_escape_the_sandbox() {
    if !sandbox() {
        return;
    }
    let f = fixture(small());
    let root = f.dir.path().canonicalize().unwrap();
    let sub = root.join("sub");
    std::fs::create_dir(&sub).unwrap();
    let cwd = resolve_cwd(&root, Some("sub")).expect("checked while it was a folder");
    assert_eq!(cwd, sub);
    // 検査のあと、起動の前に差し替える。
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret"), "outside").unwrap();
    std::fs::remove_dir(&sub).unwrap();
    std::os::unix::fs::symlink(outside.path(), &sub).unwrap();
    let mut request = f.request(KEY, "pwd; cat secret; touch escaped");
    request.root = root.clone();
    request.cwd = cwd;
    request.place = RunPlace::Isolated(Surface::Write);
    let id = f.commands.start(request).unwrap().id;
    let value = f.finished(&id).await.json();
    // 外のフォルダは sandbox に無いので、chdir が解決できず、コマンドは動かない。
    assert_ne!(value["exit_code"], 0, "{value}");
    assert!(
        !value["output_tail"].as_str().unwrap().contains("outside"),
        "{value}"
    );
    assert!(!outside.path().join("escaped").exists());
}

#[tokio::test]
async fn a_sandbox_subfolder_is_entered_inside_the_bound_root() {
    if !sandbox() {
        return;
    }
    let f = fixture(small());
    let root = f.dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("a/b")).unwrap();
    let mut request = f.request(KEY, "pwd; touch here");
    request.root = root.clone();
    request.cwd = resolve_cwd(&root, Some("a/b")).unwrap();
    request.place = RunPlace::Isolated(Surface::Write);
    let id = f.commands.start(request).unwrap().id;
    let value = f.finished(&id).await.json();
    assert_eq!(value["exit_code"], 0, "{value}");
    assert_eq!(
        value["output_tail"],
        format!("{}\n", root.join("a/b").display())
    );
    assert!(root.join("a/b/here").exists());
}

/// 環境にこの ID の印があるプロセスだけを片付ける (試験が失敗しても残さない)。
struct Strays {
    id: String,
    pids: Vec<u32>,
}

impl Drop for Strays {
    fn drop(&mut self) {
        let expected = format!(
            "{}={}",
            kotoyose_runtime::isolation::COMMAND_ID_ENV,
            self.id
        );
        for &pid in &self.pids {
            let marked = std::fs::read(format!("/proc/{pid}/environ"))
                .is_ok_and(|env| env.split(|b| *b == 0).any(|v| v == expected.as_bytes()));
            if marked && let Ok(pid) = i32::try_from(pid) {
                // SAFETY: 印が完全に一致した、この試験が起動したプロセスだけに送る。
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
    }
}

/// 元のプロセスグループから出るプロセスを 2 つ残す (`timeout` の別 group と `setsid`)。
const ESCAPE: &str = "timeout 25 sh -c 'echo $$ > by-timeout; exec sleep 24' >/dev/null 2>&1 & \
    setsid sh -c 'echo $$ > by-setsid; exec sleep 24' >/dev/null 2>&1 & \
    while [ ! -s by-timeout ] || [ ! -s by-setsid ]; do sleep 0.02; done";

async fn escaped(dir: &Path) -> [u32; 2] {
    [
        pid_in(&dir.join("by-timeout")).await,
        pid_in(&dir.join("by-setsid")).await,
    ]
}

/// 印が別の ID のプロセスと、印の無いプロセス。自分の子なので `Child` で片付ける。
struct Bystanders([std::process::Child; 2]);

impl Bystanders {
    fn spawn() -> Self {
        let mut other = std::process::Command::new("sleep");
        other.arg("24").env(
            kotoyose_runtime::isolation::COMMAND_ID_ENV,
            store::new_command_id(),
        );
        let mut unmarked = std::process::Command::new("sleep");
        unmarked
            .arg("24")
            .env_remove(kotoyose_runtime::isolation::COMMAND_ID_ENV);
        Self([other.spawn().unwrap(), unmarked.spawn().unwrap()])
    }

    fn assert_alive(&self) {
        for child in &self.0 {
            assert!(alive(child.id()), "an unrelated process was stopped");
        }
    }
}

impl Drop for Bystanders {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[tokio::test]
async fn processes_that_left_the_group_are_stopped_when_the_command_exits() {
    let f = fixture(small());
    let others = Bystanders::spawn();
    let id = f.start(ESCAPE);
    let mut strays = Strays {
        id: id.clone(),
        pids: Vec::new(),
    };
    strays.pids = escaped(f.dir.path()).await.to_vec();
    assert_eq!(f.finished(&id).await.status, Status::Exited);
    for &pid in &strays.pids {
        gone(pid).await;
    }
    others.assert_alive();
}

#[tokio::test]
async fn processes_that_left_the_group_are_stopped_by_cancel() {
    let f = fixture(small());
    let others = Bystanders::spawn();
    let id = f.start(&format!("{ESCAPE}; sleep 24"));
    let mut strays = Strays {
        id: id.clone(),
        pids: Vec::new(),
    };
    strays.pids = escaped(f.dir.path()).await.to_vec();
    assert!(strays.pids.iter().all(|&pid| alive(pid)));
    let cancelled = f
        .commands
        .cancel(OWNER, KEY, &id, 0, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(cancelled.status, Status::Killed);
    for &pid in &strays.pids {
        gone(pid).await;
    }
    others.assert_alive();
}

#[tokio::test]
async fn dropping_an_unwatched_command_stops_processes_that_left_the_group() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let id = store::new_command_id();
    let mut strays = Strays {
        id: id.clone(),
        pids: Vec::new(),
    };
    let command = format!("{ESCAPE}; sleep 24");
    let spawned = run::spawn(&id, &command, &root, &root, RunPlace::Local).unwrap();
    strays.pids = escaped(&root).await.to_vec();
    drop(spawned);
    for &pid in &strays.pids {
        gone(pid).await;
    }
}
