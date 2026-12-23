//! 台帳と表・通知の橋渡し (`ledger.rs`): 開始と終わりの書き込み、親への通知、会話の削除、台帳から外れた行の掃除、
//! 再起動の回復と残ったプロセスの扱い。実プロセスを動かす (Linux)。出力の置き場は一時フォルダ。
use super::tests::{KEY, OWNER, small};
use super::*;
use crate::delegation::{Notice, NoticeKind};
use kotoyose_domain::ConfigV2;
use kotoyose_storage::{BackgroundCommand, StoragePool};
use std::time::Instant;

struct World {
    state: Arc<AppState>,
    commands: Arc<Commands>,
    /// コマンドの作業フォルダ。
    dir: tempfile::TempDir,
    _store: tempfile::TempDir,
}

impl Drop for World {
    fn drop(&mut self) {
        self.commands.purge();
    }
}

fn world_with(limits: Limits) -> World {
    let state = AppState::new(
        ConfigV2::from_yaml_str("version: 2\n").unwrap(),
        None,
        StoragePool::memory(),
        crate::AdminAuthConfig::new("admin", None),
        None,
    );
    let store = tempfile::tempdir().unwrap();
    let commands = Arc::new(Commands::with_limits(
        state.work.clone(),
        limits,
        store.path().join("commands"),
    ));
    commands.attach(&state);
    World {
        state,
        commands,
        dir: tempfile::tempdir().unwrap(),
        _store: store,
    }
}

fn world() -> World {
    world_with(small())
}

impl World {
    fn request(&self, key: &str, command: &str) -> StartRequest {
        StartRequest {
            owner: OWNER.into(),
            key: key.into(),
            command: command.into(),
            label: Some("build".into()),
            root: self.dir.path().canonicalize().unwrap(),
            cwd: self.dir.path().canonicalize().unwrap(),
            place: RunPlace::Local,
            timeout: None,
            secrets: vec!["s3cr3t-value".into()],
        }
    }

    fn start(&self, key: &str, command: &str) -> String {
        self.commands.start(self.request(key, command)).unwrap().id
    }

    async fn row(&self, key: &str, id: &str) -> Option<BackgroundCommand> {
        self.state
            .sessions
            .get_command(OWNER, key, id)
            .await
            .unwrap()
    }

    /// 表の行が終わるまで待つ。
    async fn ended(&self, key: &str, id: &str) -> BackgroundCommand {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(row) = self.row(key, id).await
                && !row.is_running()
            {
                return row;
            }
            assert!(Instant::now() < until, "the row never finished");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

fn alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, rest)| !rest.starts_with('Z'))
    })
}

async fn gone(pid: u32) {
    let until = Instant::now() + Duration::from_secs(10);
    while alive(pid) {
        assert!(Instant::now() < until, "process {pid} is still alive");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_started_command_has_a_row_and_a_finished_one_keeps_its_redacted_tail() {
    let w = world();
    let id = w.start(KEY, "echo out; echo s3cr3t-value; sleep 1; exit 4");
    // 開始の行 (起動の直後は running。pgid と印を持つ)。
    let until = Instant::now() + Duration::from_secs(5);
    let started = loop {
        if let Some(row) = w.row(KEY, &id).await {
            break row;
        }
        assert!(Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(started.status, "running");
    assert_eq!(started.owner, OWNER);
    assert_eq!(started.conversation_key, KEY);
    assert!(started.pgid.is_some_and(|pgid| pgid > 1));
    assert!(started.proc_token.is_some());
    // 終わりの行: 状態・終了コード・伏せ済みの末尾。
    let done = w.ended(KEY, &id).await;
    assert_eq!((done.status.as_str(), done.exit_code), ("exited", Some(4)));
    let tail = done.output_tail.unwrap();
    assert!(tail.starts_with("out\n"));
    assert!(!tail.contains("s3cr3t-value"), "{tail}");
    assert!(done.ended_at.is_some());
    assert_eq!(done.label.as_deref(), Some("build"));
}

#[tokio::test]
async fn a_finished_command_notifies_the_parent_conversation_and_only_an_exit_or_timeout_wakes_it()
{
    let w = world();
    // exit: 起こす対象の通知。出力の末尾が入る。
    let id = w.start(KEY, "echo hi");
    w.ended(KEY, &id).await;
    let notices = w.state.delegation.take_notices(OWNER, KEY).commit();
    assert_eq!(notices.len(), 1);
    let notice = &notices[0];
    assert_eq!(notice.task_id, id);
    assert_eq!(notice.label, "build");
    assert!(notice.wake);
    let NoticeKind::Command(command) = &notice.kind else {
        panic!("a command notice");
    };
    assert_eq!(
        (
            command.status.as_str(),
            command.exit_code,
            command.output.as_str()
        ),
        ("exited", Some(0), "hi\n")
    );
    // killed (取消) は起こさない。lost (止めた) も同じ。
    let id = w.start(KEY, "sleep 55");
    let cancelled = w
        .commands
        .cancel(OWNER, KEY, &id, 0, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(cancelled.status, Status::Killed);
    let notices = w.state.delegation.take_notices(OWNER, KEY).commit();
    assert_eq!(notices.len(), 1);
    assert!(
        !notices[0].wake,
        "a cancelled command does not wake the parent"
    );
    let id = w.start(KEY, "sleep 55");
    w.commands.stop_all();
    w.ended(KEY, &id).await;
    let notices = w.state.delegation.take_notices(OWNER, KEY).commit();
    assert!(notices.iter().all(|notice| !notice.wake));
}

#[tokio::test]
async fn a_timed_out_command_wakes_the_parent() {
    let mut limits = small();
    limits.default_timeout = Duration::from_secs(1);
    let w = world_with(limits);
    let id = w.start(KEY, "echo slow; sleep 55");
    let done = w.ended(KEY, &id).await;
    assert_eq!(done.status, "timeout");
    let notices = w.state.delegation.take_notices(OWNER, KEY).commit();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].wake, "a timeout wakes the parent");
    assert_eq!(notices[0].task_id, id);
    let NoticeKind::Command(command) = &notices[0].kind else {
        panic!("a command notice");
    };
    assert_eq!(command.status, "timeout");
    assert_eq!(command.output, "slow\n");
}

#[test]
fn an_unlabeled_command_is_named_by_its_id_in_the_notice() {
    let row = BackgroundCommand {
        id: "cmd_00000000000000d1".into(),
        owner: OWNER.into(),
        conversation_key: KEY.into(),
        label: None,
        command: "sleep 99".into(),
        place: "local".into(),
        cwd: "/".into(),
        status: "timeout".into(),
        exit_code: None,
        signal: None,
        started_at: Utc::now(),
        ended_at: Some(Utc::now()),
        delivered_at: None,
        output_tail: Some("slow\n".into()),
        output_bytes: 5,
        truncated: false,
        pgid: None,
        proc_token: None,
        host: None,
        stopped_by: None,
    };
    assert_eq!(
        ledger::command_notice(&row, true).label,
        "cmd_00000000000000d1"
    );
}

/// 実行中の作業 (`WorkGuard`) がなくなるまで待つ。
async fn work_idle(w: &World) {
    let until = Instant::now() + Duration::from_secs(20);
    while w.state.work.count() > 0 {
        assert!(Instant::now() < until, "the work never ended");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn the_end_is_in_the_table_before_the_work_guard_is_released() {
    let w = world();
    let id = w.start(KEY, "echo hi");
    work_idle(&w).await;
    // 更新が作業の終わりを待っていた場合に備え、ガードを手放した時点で終わりの行が表にある。
    let row = w.row(KEY, &id).await.unwrap();
    assert_eq!((row.status.as_str(), row.exit_code), ("exited", Some(0)));
    assert_eq!(row.output_tail.as_deref(), Some("hi\n"));
}

#[tokio::test]
async fn a_command_removed_while_it_ends_leaves_no_row_behind() {
    let w = world();
    let id = w.start(KEY, "sleep 55");
    // 開始の行が入ってから、会話の削除と行き違う (削除は表の行を消す)。
    let until = Instant::now() + Duration::from_secs(5);
    while w.row(KEY, &id).await.is_none() {
        assert!(Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    w.commands.forget_conversation(KEY);
    w.state
        .sessions
        .delete_commands(std::slice::from_ref(&id))
        .await
        .unwrap();
    work_idle(&w).await;
    assert!(
        w.row(KEY, &id).await.is_none(),
        "the end must not bring the row back"
    );
    assert!(
        w.state
            .delegation
            .take_notices(OWNER, KEY)
            .commit()
            .is_empty()
    );
}

#[tokio::test]
async fn another_owners_commands_do_not_notify_the_admin_conversation() {
    let w = world();
    let mut request = w.request("someone-else", "echo hi");
    request.owner = "client".into();
    let id = w.commands.start(request).unwrap().id;
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let row = w
            .state
            .sessions
            .get_command("client", "someone-else", &id)
            .await
            .unwrap();
        if row.is_some_and(|row| !row.is_running()) {
            break;
        }
        assert!(Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        w.state
            .delegation
            .take_notices("client", "someone-else")
            .commit()
            .is_empty()
    );
}

#[tokio::test]
async fn deleting_a_conversation_stops_its_commands_and_leaves_no_row_notice_or_output() {
    let w = world();
    let marker = format!("cmdmark{}", uuid::Uuid::new_v4().simple());
    let id = w.start(KEY, &format!("echo {marker}; sleep 55"));
    let other = w.start("other", "sleep 55");
    let entry = w.commands.book.lock().unwrap().get(&id).cloned().unwrap();
    let pid = entry.pid.load(Ordering::SeqCst);
    assert!(alive(pid));
    let output = entry._dir.0.clone();
    assert!(output.is_dir());
    drop(entry);
    // 会話の削除: 止めて、台帳から外す。表の行は削除の中 (`delete_session`) で消える。
    w.commands.forget_conversation(KEY);
    w.state.sessions.delete_session(KEY).await.unwrap();
    gone(pid).await;
    assert!(w.commands.status(OWNER, KEY, &id, 0, None).await.is_none());
    let until = Instant::now() + Duration::from_secs(10);
    while output.exists() {
        assert!(Instant::now() < until, "the output folder stays");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // 止めた終わりは、消した行を戻さず、通知も積まない。
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(w.row(KEY, &id).await.is_none());
    assert!(
        w.state
            .delegation
            .take_notices(OWNER, KEY)
            .commit()
            .is_empty()
    );
    // 別の会話には触らない。
    assert_eq!(
        w.commands
            .status(OWNER, "other", &other, 0, None)
            .await
            .unwrap()
            .status,
        Status::Running
    );
    assert!(w.row("other", &other).await.is_some());
}

#[tokio::test]
async fn rows_leave_the_table_when_the_ledger_drops_them() {
    let mut limits = small();
    limits.retention = Duration::from_secs(3600);
    let w = world_with(limits);
    let id = w.start(KEY, "echo hi");
    w.ended(KEY, &id).await;
    // 保持の時間を過ぎた時刻で掃除すると、台帳と表の両方から消える。
    let later = Utc::now() + chrono::Duration::hours(2);
    let ids = w.commands.sweep_ids(later);
    assert_eq!(ids, vec![id.clone()]);
    w.commands.drop_rows(ids);
    let until = Instant::now() + Duration::from_secs(5);
    while w.row(KEY, &id).await.is_some() {
        assert!(Instant::now() < until, "the row stays");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // 台帳に無い古い行 (再起動の前のもの) も、保持の時間で消える。
    let stale = BackgroundCommand {
        id: "cmd_0123456789abcdef".into(),
        owner: OWNER.into(),
        conversation_key: KEY.into(),
        label: None,
        command: "x".into(),
        place: "local".into(),
        cwd: "/".into(),
        status: "exited".into(),
        exit_code: Some(0),
        signal: None,
        started_at: Utc::now() - chrono::Duration::hours(5),
        ended_at: Some(Utc::now() - chrono::Duration::hours(4)),
        delivered_at: None,
        output_tail: None,
        output_bytes: 0,
        truncated: false,
        pgid: None,
        proc_token: None,
        host: None,
        stopped_by: None,
    };
    w.state.sessions.insert_command(&stale).await.unwrap();
    w.commands.purge_expired_rows(Utc::now()).await;
    assert!(w.row(KEY, &stale.id).await.is_none());
}

/// 出力の置き場が無い Host の名前 (掃除されて、もういない)。
const GONE_HOST: &str = "host_00000000000000ee";

/// 別のプロセスグループで動く、ID の印つきの `sleep`。再起動の前に動いていたコマンドの代わり。
struct Leftover {
    child: std::process::Child,
}

impl Leftover {
    fn spawn(id: &str, marked: bool) -> Self {
        use std::os::unix::process::CommandExt;
        let mut command = std::process::Command::new("sleep");
        command.arg("55").process_group(0);
        if marked {
            command.env(kotoyose_runtime::isolation::COMMAND_ID_ENV, id);
        }
        Self {
            child: command.spawn().unwrap(),
        }
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn row(&self, id: &str) -> BackgroundCommand {
        BackgroundCommand {
            id: id.into(),
            owner: OWNER.into(),
            conversation_key: KEY.into(),
            label: Some("old".into()),
            command: "sleep 55".into(),
            place: "local".into(),
            cwd: "/".into(),
            status: "running".into(),
            exit_code: None,
            signal: None,
            started_at: Utc::now(),
            ended_at: None,
            delivered_at: None,
            output_tail: None,
            output_bytes: 0,
            truncated: false,
            pgid: i32::try_from(self.pid()).ok(),
            proc_token: ledger::process_token(self.pid()),
            // 置き場の無い Host (もういない)。
            host: Some(GONE_HOST.into()),
            stopped_by: None,
        }
    }
}

impl Drop for Leftover {
    fn drop(&mut self) {
        // 自分が起動したものだけ止める。
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[tokio::test]
async fn a_leftover_process_is_stopped_only_when_every_check_agrees() {
    // 印で `/proc` を探すので、同時に走るほかの試験と重ならない ID にする。
    let id = &super::store::new_command_id();
    // 印も起動時刻も合う: 止める。
    let mut mine = Leftover::spawn(id, true);
    let row = mine.row(id);
    assert!(ledger::stop_leftover(&row));
    let status = tokio::task::spawn_blocking(move || mine.child.wait().unwrap())
        .await
        .unwrap();
    assert!(!status.success());

    // 起動時刻の印が違う (pid を別のプロセスが使い回した): 止めない。
    let other = Leftover::spawn(id, true);
    let mut stale = other.row(id);
    stale.proc_token = Some("0000:1".into());
    assert!(!ledger::stop_leftover(&stale));
    // boot id が違う (再起動後に同じ pid が使われた)。
    let mut rebooted = other.row(id);
    let token = rebooted.proc_token.clone().unwrap();
    rebooted.proc_token = Some(format!("other-boot:{}", token.rsplit(':').next().unwrap()));
    assert!(!ledger::stop_leftover(&rebooted));
    // 環境の印が別のコマンドのもの: 止めない。
    assert!(!ledger::stop_leftover(
        &other.row(&super::store::new_command_id())
    ));
    // 印も pgid も無い行は何もしない。
    let mut blank = other.row(id);
    blank.proc_token = None;
    assert!(!ledger::stop_leftover(&blank));
    blank = other.row(id);
    blank.pgid = None;
    assert!(!ledger::stop_leftover(&blank));
    assert!(alive(other.pid()), "nothing above stopped the process");
    // init などの pid は、印が合っても止めない。
    for pgid in [0, 1, -1] {
        let mut system = other.row(id);
        system.pgid = Some(pgid);
        assert!(!ledger::stop_leftover(&system));
    }

    // Child の上のコマンドの行は、pgid・起動時刻・環境の印がすべて合っても止めない (Host のプロセスではない)。
    let mut remote = other.row(id);
    remote.place = "child:laptop".into();
    assert!(!ledger::stop_leftover(&remote));
    assert!(alive(other.pid()));

    // 環境の印が無い (Kotoyose が起動したものではない) プロセス: 起動時刻が合っても止めない。
    // 行の ID はこのプロセスだけのものにする (同じ ID の印があるプロセスは、グループの外でも止まる)。
    let unmarked = Leftover::spawn(id, false);
    assert!(!ledger::stop_leftover(
        &unmarked.row(&super::store::new_command_id())
    ));
    assert!(alive(unmarked.pid()));
}

#[tokio::test]
async fn a_leftover_that_left_the_group_is_found_by_its_mark_after_the_leader_is_gone() {
    let id = &super::store::new_command_id();
    // 先頭が終わっていて、印の付いたプロセスが別のグループに残っている。
    let mut leader = Leftover::spawn(id, true);
    let row = leader.row(id);
    let _ = leader.child.kill();
    let _ = leader.child.wait();
    let mut stray = Leftover::spawn(id, true);
    let unrelated = Leftover::spawn(&super::store::new_command_id(), true);

    let mut rebooted = row.clone();
    rebooted.proc_token = Some("other-boot:1".into());
    assert!(!ledger::stop_leftover(&rebooted));
    let mut remote = row.clone();
    remote.place = "child:laptop".into();
    assert!(!ledger::stop_leftover(&remote));
    assert!(alive(stray.pid()));

    assert!(ledger::stop_leftover(&row));
    let status = tokio::task::spawn_blocking(move || stray.child.wait().unwrap())
        .await
        .unwrap();
    assert!(!status.success());
    assert!(alive(unrelated.pid()));
}

#[tokio::test]
async fn startup_recovery_loses_running_rows_stops_leftovers_and_stages_notices_without_waking() {
    let w = world();
    let running_id = &super::store::new_command_id();
    let (done_id, read_id) = ("cmd_00000000000000c2", "cmd_00000000000000c3");
    let leftover = Leftover::spawn(running_id, true);
    let pid = leftover.pid();
    let sessions = &w.state.sessions;
    sessions
        .insert_command(&leftover.row(running_id))
        .await
        .unwrap();
    // 終わっていたが、親へ渡っていない行と、読まれた行。
    for (id, delivered) in [(done_id, false), (read_id, true)] {
        let mut row = leftover.row(id);
        row.status = "exited".into();
        row.exit_code = Some(0);
        row.ended_at = Some(Utc::now());
        row.output_tail = Some("finished\n".into());
        row.pgid = None;
        row.proc_token = None;
        sessions.insert_command(&row).await.unwrap();
        if delivered {
            sessions
                .mark_commands_delivered(&[id.to_owned()], Utc::now())
                .await
                .unwrap();
        }
    }
    ledger::recover_with(&w.state, &w.commands).await;
    // 実行中だった行は lost になり、残ったプロセスは止まっている。
    let lost = w.row(KEY, running_id).await.unwrap();
    assert_eq!(lost.status, "lost");
    assert!(lost.ended_at.is_some());
    let mut leftover = leftover;
    let status = tokio::task::spawn_blocking(move || leftover.child.wait().unwrap())
        .await
        .unwrap();
    assert!(!status.success());
    gone(pid).await;
    // 親へ渡っていないもの (lost と終わった行) だけが、起こさない通知として戻る。
    let notices = w.state.delegation.take_notices(OWNER, KEY).commit();
    let mut ids: Vec<_> = notices
        .iter()
        .map(|notice| notice.task_id.as_str())
        .collect();
    ids.sort_unstable();
    let mut expected = vec![running_id.as_str(), done_id];
    expected.sort_unstable();
    assert_eq!(ids, expected);
    assert!(notices.iter().all(|notice| !notice.wake));
    // lost の通知は 1 件だけ (終わった行は exited のまま)。
    let statuses = |notices: &[Notice]| -> Vec<String> {
        let mut statuses: Vec<_> = notices
            .iter()
            .filter_map(|notice| match &notice.kind {
                NoticeKind::Command(command) => Some(command.status.clone()),
                NoticeKind::Agent | NoticeKind::ApprovalRequest(_) => None,
            })
            .collect();
        statuses.sort();
        statuses
    };
    assert_eq!(statuses(&notices), vec!["exited", "lost"]);
    // 再起動のあとでも、終わった行は表から引ける。
    let restored = super::tool::restored(&w.state, OWNER, KEY, done_id, 8192)
        .await
        .unwrap()
        .json();
    assert_eq!(restored["status"], "exited");
    assert_eq!(restored["output_tail"], "finished\n");
    // 2 度目の回復は、すでに lost の行を二重に通知しない (配送の印はまだ無いので、通知は戻るが 1 件ずつ)。
    ledger::recover_with(&w.state, &w.commands).await;
    let again = w.state.delegation.take_notices(OWNER, KEY).commit();
    assert_eq!(statuses(&again), vec!["exited", "lost"]);
}

#[tokio::test]
async fn recovery_loses_a_child_commands_row_without_touching_any_process() {
    let w = world();
    let id = "cmd_00000000000000d9";
    // 最悪の場合: pgid・起動時刻・環境の印がすべて合うプロセスが Host の上にある。Child の行なので止めない。
    let leftover = Leftover::spawn(id, true);
    let mut row = leftover.row(id);
    row.place = "child:laptop".into();
    w.state.sessions.insert_command(&row).await.unwrap();
    // 本物の Child のコマンドの行は pgid も印も持たない。
    let own = "cmd_00000000000000da";
    let mut plain = leftover.row(own);
    plain.place = "child:laptop".into();
    plain.pgid = None;
    plain.proc_token = None;
    w.state.sessions.insert_command(&plain).await.unwrap();

    ledger::recover_with(&w.state, &w.commands).await;

    for id in [id, own] {
        let lost = w.row(KEY, id).await.unwrap();
        assert_eq!(lost.status, "lost", "{id}");
        assert_eq!(lost.place, "child:laptop");
    }
    assert!(
        alive(leftover.pid()),
        "recovery stopped a process of the Host"
    );
    // 通知は、起こさない形で戻る。
    let notices = w.state.delegation.take_notices(OWNER, KEY).commit();
    assert_eq!(notices.len(), 2);
    assert!(notices.iter().all(|notice| !notice.wake));
    // 表から引いた状態の `place` は Child の名前まで残る。
    let restored = super::tool::restored(&w.state, OWNER, KEY, own, 0)
        .await
        .unwrap()
        .json();
    assert_eq!(restored["place"], "child:laptop");
}

#[tokio::test]
async fn recovery_leaves_the_rows_of_a_host_that_is_still_alive() {
    let w = world();
    let base = w.commands.store_root().parent().unwrap().to_owned();
    // もう 1 つの Host (同じ親で動き、`.lock` を持っている)。
    let other = store::Store::open(&base).unwrap();
    let other_host = other
        .root()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let (alive_id, gone_id) = ("cmd_00000000000000a1", "cmd_00000000000000a2");
    let alive_leftover = Leftover::spawn(alive_id, true);
    let gone_leftover = Leftover::spawn(gone_id, true);
    let mut alive_row = alive_leftover.row(alive_id);
    alive_row.host = Some(other_host);
    let gone_row = gone_leftover.row(gone_id);
    for row in [&alive_row, &gone_row] {
        w.state.sessions.insert_command(row).await.unwrap();
    }
    ledger::recover_with(&w.state, &w.commands).await;
    // 生きている Host の行は触らない (running のまま、プロセスも生きて、通知も戻らない)。
    assert_eq!(w.row(KEY, alive_id).await.unwrap().status, "running");
    assert!(alive(alive_leftover.pid()));
    // いない Host の行は lost になり、プロセスが止まる。
    assert_eq!(w.row(KEY, gone_id).await.unwrap().status, "lost");
    gone(gone_leftover.pid()).await;
    let notices = w.state.delegation.take_notices(OWNER, KEY).commit();
    let ids: Vec<_> = notices.iter().map(|n| n.task_id.as_str()).collect();
    assert_eq!(ids, vec![gone_id]);
    // その Host が落ちて置き場が消えれば、次の回復で失われた扱いになる。
    drop(other);
    ledger::recover_with(&w.state, &w.commands).await;
    assert_eq!(w.row(KEY, alive_id).await.unwrap().status, "lost");
    gone(alive_leftover.pid()).await;
}

#[tokio::test]
async fn a_host_folder_is_gone_only_when_it_is_missing_or_its_lock_can_be_taken() {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let w = world();
    let root = w.commands.store_root();
    let base = root.parent().unwrap().to_owned();
    let store = w.commands.store().unwrap();
    let make = |name: &str, lock: bool| {
        let dir = base.join(name);
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        if lock {
            std::fs::write(dir.join(".lock"), b"").unwrap();
            std::fs::set_permissions(dir.join(".lock"), std::fs::Permissions::from_mode(0o600))
                .unwrap();
        }
    };
    let mine = root.file_name().unwrap().to_string_lossy().into_owned();
    // 自分の置き場、決まった名前でないもの: 触らない。
    assert!(!store.host_is_gone(&mine));
    assert!(!store.host_is_gone("not_a_host"));
    assert!(!store.host_is_gone("host_../../etc"));
    // 置き場が無い: いない。
    assert!(store.host_is_gone("host_00000000000000f0"));
    // ロックファイルが無い (作りかけかもしれない): 触らない。
    make("host_00000000000000f1", false);
    assert!(!store.host_is_gone("host_00000000000000f1"));
    // ロックファイルがあり、誰も持っていない: いない。
    make("host_00000000000000f2", true);
    assert!(store.host_is_gone("host_00000000000000f2"));
    // ロックを持っている間は、生きている。
    let held = std::fs::File::open(base.join("host_00000000000000f2/.lock")).unwrap();
    held.lock().unwrap();
    assert!(!store.host_is_gone("host_00000000000000f2"));
    drop(held);
    // フォルダでなく symlink のもの: 触らない。
    std::os::unix::fs::symlink(&base, base.join("host_00000000000000f3")).unwrap();
    assert!(!store.host_is_gone("host_00000000000000f3"));
}

#[test]
fn a_notice_carries_only_the_last_2000_characters_of_the_stored_tail() {
    let mut row = BackgroundCommand {
        id: "cmd_00000000000000e1".into(),
        owner: OWNER.into(),
        conversation_key: KEY.into(),
        label: Some("big".into()),
        command: "x".into(),
        place: "local".into(),
        cwd: "/".into(),
        status: "exited".into(),
        exit_code: Some(1),
        signal: None,
        started_at: Utc::now(),
        ended_at: Some(Utc::now()),
        delivered_at: None,
        output_tail: Some(format!("{}END", "あ".repeat(5000))),
        output_bytes: 0,
        truncated: false,
        pgid: None,
        proc_token: None,
        host: None,
        stopped_by: None,
    };
    let NoticeKind::Command(command) = ledger::command_notice(&row, false).kind else {
        panic!("a command notice");
    };
    assert_eq!(command.output.chars().count(), 2000);
    assert!(command.output.ends_with("END") && command.truncated);
    row.output_tail = Some("short".into());
    let NoticeKind::Command(command) = ledger::command_notice(&row, false).kind else {
        panic!("a command notice");
    };
    assert_eq!(
        (command.output.as_str(), command.truncated),
        ("short", false)
    );
}
