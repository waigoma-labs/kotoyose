//! バックグラウンドのコマンド (`background_commands`) を、メモリと PostgreSQL で同じ期待値で確かめる。
//! PostgreSQL 側は KOTOYOSE_TEST_DATABASE_URL に明示した使い捨て DB だけで実行し、行は一意な接頭辞で分ける。
use chrono::{Duration, Utc};
use kotoyose_storage::*;

async fn pg_pool(url: &str) -> sqlx::PgPool {
    static SCHEMA: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    let pool = sqlx::PgPool::connect(url).await.unwrap();
    SCHEMA
        .get_or_init(|| async { init_schema(&pool).await.unwrap() })
        .await;
    pool
}

/// `lose_running_commands` は共有 DB の全行に効くので、全部の試験を直列に流す。
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn each_backend(test: impl AsyncFn(SessionRepository, String)) {
    let _serial = SERIAL.lock().await;
    let prefix = format!("cmd_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    test(SessionRepository::new(StoragePool::memory()), prefix).await;
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        let pool = pg_pool(&url).await;
        // 前の試験が残した running の行は他の試験の邪魔になるので、先に片付ける。
        sqlx::query("DELETE FROM kotoyose.background_commands")
            .execute(&pool)
            .await
            .unwrap();
        let prefix = format!("cmd_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        test(SessionRepository::new(pool.clone()), prefix.clone()).await;
        sqlx::query("DELETE FROM kotoyose.background_commands WHERE id LIKE $1")
            .bind(format!("{prefix}%"))
            .execute(&pool)
            .await
            .unwrap();
    }
}

fn row(id: String, key: &str) -> BackgroundCommand {
    BackgroundCommand {
        id,
        owner: "admin".into(),
        conversation_key: key.into(),
        label: Some("build".into()),
        command: "cargo build".into(),
        place: "local".into(),
        cwd: "/work".into(),
        status: "running".into(),
        exit_code: None,
        signal: None,
        started_at: Utc::now(),
        ended_at: None,
        delivered_at: None,
        output_tail: None,
        output_bytes: 0,
        truncated: false,
        pgid: Some(4242),
        proc_token: Some("boot:1234".into()),
        host: Some("host_0000000000000001".into()),
        stopped_by: None,
    }
}

fn ended(
    mut row: BackgroundCommand,
    status: &str,
    code: Option<i32>,
    tail: &str,
) -> BackgroundCommand {
    row.status = status.into();
    row.exit_code = code;
    row.ended_at = Some(Utc::now());
    row.output_tail = Some(tail.into());
    row.output_bytes = tail.len() as i64;
    row
}

#[tokio::test]
async fn a_command_is_stored_read_back_and_scoped_to_its_conversation() {
    each_backend(async |repo, prefix| {
        let id = format!("{prefix}_a");
        let started = row(id.clone(), "conv");
        repo.insert_command(&started).await.unwrap();
        let got = repo
            .get_command("admin", "conv", &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.status, "running");
        assert_eq!(got.pgid, Some(4242));
        assert_eq!(got.command, "cargo build");
        // 持ち主と会話が違えば引けない。
        assert!(
            repo.get_command("other", "conv", &id)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            repo.get_command("admin", "else", &id)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(repo.list_commands("admin", "conv").await.unwrap().len(), 1);
        assert!(
            repo.list_commands("admin", "else")
                .await
                .unwrap()
                .is_empty()
        );
    })
    .await;
}

/// Child の上のコマンドの行は、`place` に Child の名前まで持つ (`child:<名>`)。pgid・印は持たない。
#[tokio::test]
async fn a_child_command_keeps_its_place_through_the_end_and_the_lost_sweep() {
    each_backend(async |repo, prefix| {
        let id = format!("{prefix}_child");
        let mut started = row(id.clone(), "conv");
        started.place = "child:laptop".into();
        started.pgid = None;
        started.proc_token = None;
        repo.insert_command(&started).await.unwrap();
        let got = repo
            .get_command("admin", "conv", &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.place, "child:laptop");
        assert_eq!((got.pgid, got.proc_token), (None, None));
        let lost = repo
            .lose_running_commands(Utc::now(), &["host_0000000000000001".to_owned()])
            .await
            .unwrap();
        let mine = lost.iter().find(|row| row.id == id).expect("lost");
        assert_eq!(mine.place, "child:laptop");
        let got = repo
            .get_command("admin", "conv", &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (got.status.as_str(), got.place.as_str()),
            ("lost", "child:laptop")
        );
    })
    .await;
}

#[tokio::test]
async fn the_end_is_written_once_whichever_write_comes_first() {
    each_backend(async |repo, prefix| {
        // 通常の順: 開始 → 終わり。
        let id = format!("{prefix}_ok");
        let started = row(id.clone(), "conv");
        repo.insert_command(&started).await.unwrap();
        repo.finish_command(&ended(started.clone(), "exited", Some(3), "done\n"))
            .await
            .unwrap();
        let got = repo
            .get_command("admin", "conv", &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((got.status.as_str(), got.exit_code), ("exited", Some(3)));
        assert_eq!(got.output_tail.as_deref(), Some("done\n"));
        assert!(got.ended_at.is_some());
        // 終わりが先に着いても、あとから来た開始の挿入で running に戻らない。
        let id = format!("{prefix}_late");
        let started = row(id.clone(), "conv");
        repo.finish_command(&ended(started.clone(), "timeout", None, "slow"))
            .await
            .unwrap();
        repo.insert_command(&started).await.unwrap();
        let got = repo
            .get_command("admin", "conv", &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.status, "timeout");
        // 終わった行は、後から来た別の終わりで変わらない。
        repo.finish_command(&ended(started, "lost", None, "other"))
            .await
            .unwrap();
        let got = repo
            .get_command("admin", "conv", &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (got.status.as_str(), got.output_tail.as_deref()),
            ("timeout", Some("slow"))
        );
        // 不正な状態は入れない。
        let mut bad = row(format!("{prefix}_bad"), "conv");
        bad.status = "weird".into();
        assert!(repo.insert_command(&bad).await.is_err());
        assert!(
            repo.finish_command(&row(format!("{prefix}_r"), "conv"))
                .await
                .is_err()
        );
    })
    .await;
}

#[tokio::test]
async fn startup_turns_running_rows_into_lost_once() {
    each_backend(async |repo, prefix| {
        let dead = vec!["host_0000000000000001".to_owned()];
        let running = row(format!("{prefix}_run"), "conv");
        repo.insert_command(&running).await.unwrap();
        let done = row(format!("{prefix}_done"), "conv");
        repo.insert_command(&done).await.unwrap();
        repo.finish_command(&ended(done, "exited", Some(0), "ok"))
            .await
            .unwrap();
        let lost = repo.lose_running_commands(Utc::now(), &dead).await.unwrap();
        let mine: Vec<_> = lost.iter().filter(|r| r.id.starts_with(&prefix)).collect();
        assert_eq!(mine.len(), 1);
        // 返す行は、残ったプロセスを止める手掛かり (pgid と印) を持つ。
        assert_eq!(mine[0].id, format!("{prefix}_run"));
        assert_eq!(mine[0].pgid, Some(4242));
        assert_eq!(mine[0].proc_token.as_deref(), Some("boot:1234"));
        let got = repo
            .get_command("admin", "conv", &running.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.status, "lost");
        assert!(got.ended_at.is_some());
        // 2 度目は何も返さない。
        let again = repo.lose_running_commands(Utc::now(), &dead).await.unwrap();
        assert!(again.iter().all(|r| !r.id.starts_with(&prefix)));
    })
    .await;
}

#[tokio::test]
async fn startup_leaves_the_rows_of_a_host_that_is_still_alive() {
    each_backend(async |repo, prefix| {
        let (gone, alive, unknown) = (
            format!("{prefix}_gone"),
            format!("{prefix}_alive"),
            format!("{prefix}_unknown"),
        );
        let mut gone_row = row(gone.clone(), "conv");
        gone_row.host = Some("host_00000000000000aa".into());
        let mut alive_row = row(alive.clone(), "conv");
        alive_row.host = Some("host_00000000000000bb".into());
        let mut unknown_row = row(unknown.clone(), "conv");
        unknown_row.host = None;
        for started in [&gone_row, &alive_row, &unknown_row] {
            repo.insert_command(started).await.unwrap();
        }
        let hosts = repo.running_command_hosts().await.unwrap();
        assert!(hosts.contains(&"host_00000000000000aa".to_owned()));
        assert!(hosts.contains(&"host_00000000000000bb".to_owned()));
        let lost = repo
            .lose_running_commands(Utc::now(), &["host_00000000000000aa".to_owned()])
            .await
            .unwrap();
        let mut ids: Vec<_> = lost
            .iter()
            .map(|r| r.id.clone())
            .filter(|id| id.starts_with(&prefix))
            .collect();
        ids.sort();
        // 生きている Host (bb) の行は残り、いない Host (aa) と、Host の分からない行だけが失われる。
        assert_eq!(ids, vec![gone.clone(), unknown.clone()]);
        let status = async |id: &str| {
            repo.get_command("admin", "conv", id)
                .await
                .unwrap()
                .unwrap()
                .status
        };
        assert_eq!(status(&alive).await, "running");
        assert_eq!(status(&gone).await, "lost");
        assert_eq!(status(&unknown).await, "lost");
    })
    .await;
}

#[tokio::test]
async fn delivery_marks_filter_the_undelivered_list_and_keep_the_first_time() {
    each_backend(async |repo, prefix| {
        let (a, b) = (format!("{prefix}_a"), format!("{prefix}_b"));
        for id in [&a, &b] {
            let started = row(id.clone(), "conv");
            repo.insert_command(&started).await.unwrap();
            repo.finish_command(&ended(started, "exited", Some(0), "x"))
                .await
                .unwrap();
        }
        let since = Utc::now() - Duration::hours(1);
        let pending = |rows: Vec<BackgroundCommand>| -> Vec<String> {
            rows.into_iter()
                .map(|r| r.id)
                .filter(|id| id.starts_with(&prefix))
                .collect()
        };
        assert_eq!(
            pending(repo.undelivered_commands("admin", since).await.unwrap()),
            vec![a.clone(), b.clone()]
        );
        let first = Utc::now();
        repo.mark_commands_delivered(std::slice::from_ref(&a), first)
            .await
            .unwrap();
        repo.mark_commands_delivered(std::slice::from_ref(&a), first + Duration::seconds(60))
            .await
            .unwrap();
        assert_eq!(
            pending(repo.undelivered_commands("admin", since).await.unwrap()),
            vec![b.clone()]
        );
        let got = repo
            .get_command("admin", "conv", &a)
            .await
            .unwrap()
            .unwrap();
        // 最初の時刻を残す (PostgreSQL はマイクロ秒に丸まる)。
        assert!((got.delivered_at.unwrap() - first).num_milliseconds().abs() < 5);
        // 実行中の行は、終わるまで未配送に数えない。
        let running = row(format!("{prefix}_c"), "conv");
        repo.insert_command(&running).await.unwrap();
        assert_eq!(
            pending(repo.undelivered_commands("admin", since).await.unwrap()),
            vec![b]
        );
        // 期間より前に終わった行は出ない。
        assert!(
            pending(
                repo.undelivered_commands("admin", Utc::now() + Duration::hours(1))
                    .await
                    .unwrap()
            )
            .is_empty()
        );
    })
    .await;
}

#[tokio::test]
async fn rows_are_removed_by_id_by_age_and_with_their_conversation() {
    each_backend(async |repo, prefix| {
        let old = row(format!("{prefix}_old"), "conv");
        repo.insert_command(&old).await.unwrap();
        let mut finished = ended(old.clone(), "exited", Some(0), "x");
        finished.ended_at = Some(Utc::now() - Duration::hours(30));
        repo.finish_command(&finished).await.unwrap();
        let fresh = row(format!("{prefix}_fresh"), "conv");
        repo.insert_command(&fresh).await.unwrap();
        repo.finish_command(&ended(fresh.clone(), "exited", Some(0), "x"))
            .await
            .unwrap();
        let running = row(format!("{prefix}_running"), "conv");
        repo.insert_command(&running).await.unwrap();
        // 保持の時間を過ぎた終わりだけ消える。実行中の行は消えない。
        let purged = repo
            .purge_commands_ended_before(Utc::now() - Duration::hours(24))
            .await
            .unwrap();
        assert!(purged >= 1);
        assert!(
            repo.get_command("admin", "conv", &old.id)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            repo.get_command("admin", "conv", &fresh.id)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            repo.get_command("admin", "conv", &running.id)
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            repo.delete_commands(&[fresh.id.clone(), "nothing".into()])
                .await
                .unwrap(),
            1
        );
        assert!(
            repo.get_command("admin", "conv", &fresh.id)
                .await
                .unwrap()
                .is_none()
        );
        // 別の会話の行は残り、会話の削除でその会話の行だけ消える。
        let other = row(format!("{prefix}_other"), "conv2");
        repo.insert_command(&other).await.unwrap();
        repo.delete_session("conv").await.unwrap();
        assert!(
            repo.get_command("admin", "conv", &running.id)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            repo.get_command("admin", "conv2", &other.id)
                .await
                .unwrap()
                .is_some()
        );
    })
    .await;
}

#[tokio::test]
async fn stored_text_is_bounded() {
    each_backend(async |repo, prefix| {
        let id = format!("{prefix}_big");
        let mut big = row(id.clone(), "conv");
        big.command = "あ".repeat(40_000);
        big.label = Some("い".repeat(500));
        repo.insert_command(&big).await.unwrap();
        let got = repo
            .get_command("admin", "conv", &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.command.chars().count(), 32 * 1024);
        assert_eq!(got.label.unwrap().chars().count(), 200);
        let tail = "う".repeat(20_000);
        repo.finish_command(&ended(big, "exited", Some(0), &tail))
            .await
            .unwrap();
        let got = repo
            .get_command("admin", "conv", &id)
            .await
            .unwrap()
            .unwrap();
        let stored = got.output_tail.unwrap();
        assert!(stored.len() <= TAIL_STORED_MAX_BYTES);
        // 末尾が残り、文字の途中では切れていない。
        assert!(stored.chars().all(|c| c == 'う'));
    })
    .await;
}

#[tokio::test]
async fn who_stopped_a_command_is_stored_and_recent_ones_are_counted_without_reading_rows() {
    each_backend(async |repo, prefix| {
        let id = |suffix: &str| format!("{prefix}_{suffix}");
        let now = Utc::now();
        repo.insert_command(&row(id("run"), "conv")).await.unwrap();
        // 2 分前に利用者が止めたもの、1 時間前に終わったもの、ほかの会話の実行中。
        let mut stopped = ended(row(id("stopped"), "conv"), "killed", None, "");
        stopped.ended_at = Some(now - Duration::minutes(2));
        stopped.stopped_by = Some("user".into());
        repo.insert_command(&row(id("stopped"), "conv"))
            .await
            .unwrap();
        repo.finish_command(&stopped).await.unwrap();
        let mut old = ended(row(id("old"), "conv"), "exited", Some(0), "");
        old.ended_at = Some(now - Duration::minutes(60));
        repo.finish_command(&old).await.unwrap();
        repo.insert_command(&row(id("other"), "else"))
            .await
            .unwrap();
        let got = repo
            .get_command("admin", "conv", &id("stopped"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.stopped_by.as_deref(), Some("user"));
        let since = now - Duration::minutes(10);
        let count = |known: Vec<String>| {
            let repo = &repo;
            async move {
                repo.count_recent_commands("admin", "conv", since, &known)
                    .await
                    .unwrap()
            }
        };
        // 実行中 + 10 分以内に終わったもの。1 時間前に終わったものと、別の会話のものは数えない。
        assert_eq!(count(vec![]).await, 2);
        // 呼び出し側がすでに数えたものは、重ねて数えない。
        assert_eq!(count(vec![id("run")]).await, 1);
        assert_eq!(count(vec![id("run"), id("stopped")]).await, 0);
    })
    .await;
}
