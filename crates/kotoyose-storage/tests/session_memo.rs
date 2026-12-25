//! 会話ごとのやることメモ (`session_memo_items`) を、メモリと PostgreSQL で同じ期待値で確かめる。
//! PostgreSQL 側は KOTOYOSE_TEST_DATABASE_URL に明示した使い捨て DB だけで実行する。
use kotoyose_storage::*;

async fn pg_pool(url: &str) -> sqlx::PgPool {
    static SCHEMA: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    let pool = sqlx::PgPool::connect(url).await.unwrap();
    SCHEMA
        .get_or_init(|| async { init_schema(&pool).await.unwrap() })
        .await;
    pool
}

/// 会話の行を 1 つ持つ会話キーで試す。
async fn each_backend(test: impl AsyncFn(SessionRepository, String, Option<sqlx::PgPool>)) {
    let key = || format!("memo-{}", uuid::Uuid::new_v4().simple());
    let memory = SessionRepository::new(StoragePool::memory());
    let first = key();
    seed(&memory, &first).await;
    test(memory, first, None).await;
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        let pool = pg_pool(&url).await;
        let sessions = SessionRepository::new(pool.clone());
        let second = key();
        seed(&sessions, &second).await;
        test(sessions.clone(), second.clone(), Some(pool.clone())).await;
        sessions.delete_session(&second).await.unwrap();
    }
}

async fn seed(sessions: &SessionRepository, key: &str) {
    sessions
        .record_received(InteractionRecord {
            conversation_key: Some(key.into()),
            model: "m".into(),
            api_key_name: Some("admin".into()),
            prompt: "hello".into(),
            ..Default::default()
        })
        .await
        .unwrap();
}

const AGENT: MemoWriter<'static> = MemoWriter::Agent {
    turn_id: Some("turn-1"),
};

fn add(kind: MemoKind, text: &str) -> MemoAdd {
    MemoAdd {
        kind,
        text: text.into(),
    }
}

fn adds(texts: &[&str]) -> MemoChange {
    MemoChange {
        add: texts.iter().map(|text| add(MemoKind::Todo, text)).collect(),
        ..Default::default()
    }
}

fn status(id: &str, status: MemoStatus) -> MemoChange {
    MemoChange {
        update: vec![MemoUpdate {
            id: id.into(),
            status: Some(status),
            ..Default::default()
        }],
        ..Default::default()
    }
}

async fn saved(
    sessions: &SessionRepository,
    key: &str,
    writer: MemoWriter<'_>,
    change: MemoChange,
) -> Vec<MemoItem> {
    sessions
        .change_memo(key, writer, change)
        .await
        .unwrap()
        .unwrap()
}

async fn refused(
    sessions: &SessionRepository,
    key: &str,
    writer: MemoWriter<'_>,
    change: MemoChange,
) -> MemoRejection {
    sessions
        .change_memo(key, writer, change)
        .await
        .unwrap()
        .unwrap_err()
}

async fn items(sessions: &SessionRepository, key: &str) -> Vec<MemoItem> {
    sessions.memo_items(key).await.unwrap().unwrap()
}

fn texts(items: &[MemoItem]) -> Vec<&str> {
    items.iter().map(|item| item.text.as_str()).collect()
}

#[tokio::test]
async fn items_keep_their_creation_order_and_fields() {
    each_backend(async |sessions, key, _| {
        assert!(items(&sessions, &key).await.is_empty());
        let first = saved(
            &sessions,
            &key,
            AGENT,
            MemoChange {
                add: vec![
                    add(MemoKind::Decision, "  which\n\tbranch \0 ?  "),
                    add(MemoKind::Todo, "second"),
                ],
                ..Default::default()
            },
        )
        .await;
        let all = saved(
            &sessions,
            &key,
            MemoWriter::User,
            MemoChange {
                add: vec![add(MemoKind::Note, "third")],
                ..Default::default()
            },
        )
        .await;
        assert_eq!(texts(&all), ["which branch ?", "second", "third"]);
        assert_eq!(all[..2], first[..]);
        assert_eq!(items(&sessions, &key).await, all);
        let [agent, _, user] = &all[..] else { panic!() };
        assert_eq!(agent.kind, MemoKind::Decision);
        assert_eq!(agent.status, MemoStatus::Open);
        assert_eq!(agent.author, MemoAuthor::Agent);
        assert_eq!(agent.turn_id.as_deref(), Some("turn-1"));
        assert_eq!(agent.conversation_key, key);
        assert_eq!(agent.done_at, None);
        assert_eq!(agent.created_at, agent.updated_at);
        assert_eq!(user.author, MemoAuthor::User);
        assert_eq!(user.turn_id, None);
        for item in &all {
            let random = item.id.strip_prefix("memo_").unwrap();
            assert_eq!(random.len(), 32, "{}", item.id);
        }
        assert_ne!(all[0].id, all[1].id);

        // 変更しても並びは変わらない。done_at は done の間だけある。
        let done = saved(&sessions, &key, AGENT, status(&agent.id, MemoStatus::Done)).await;
        assert_eq!(texts(&done), texts(&all));
        assert_eq!(done[0].status, MemoStatus::Done);
        assert!(done[0].done_at.is_some());
        assert!(done[0].updated_at >= done[0].created_at);
        assert_eq!(items(&sessions, &key).await, done);
        let reopened = saved(
            &sessions,
            &key,
            MemoWriter::User,
            MemoChange {
                update: vec![MemoUpdate {
                    id: agent.id.clone(),
                    kind: Some(MemoKind::Note),
                    text: Some(" changed ".into()),
                    status: Some(MemoStatus::Open),
                }],
                remove: vec![all[1].id.clone()],
                ..Default::default()
            },
        )
        .await;
        assert_eq!(texts(&reopened), ["changed", "third"]);
        assert_eq!(reopened[0].kind, MemoKind::Note);
        assert_eq!(reopened[0].done_at, None);
        assert_eq!(reopened[0].author, MemoAuthor::Agent);
        assert_eq!(items(&sessions, &key).await, reopened);
    })
    .await;
}

#[tokio::test]
async fn text_must_be_one_to_five_hundred_characters() {
    each_backend(async |sessions, key, _| {
        let longest = "あ".repeat(500);
        saved(&sessions, &key, AGENT, adds(&[&longest])).await;
        for bad in ["", " \n\t ", "\0", &"あ".repeat(501)] {
            assert_eq!(
                refused(&sessions, &key, AGENT, adds(&["ok", bad])).await,
                MemoRejection::InvalidText,
                "{bad:?}"
            );
        }
        assert_eq!(texts(&items(&sessions, &key).await), [longest.as_str()]);
    })
    .await;
}

#[tokio::test]
async fn open_items_are_limited_and_a_refused_change_writes_nothing() {
    each_backend(async |sessions, key, _| {
        let texts: Vec<String> = (0..50).map(|n| format!("t{n}")).collect();
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        saved(&sessions, &key, AGENT, adds(&texts)).await;
        let full = saved(&sessions, &key, AGENT, adds(&texts)).await;
        assert_eq!(full.len(), MEMO_OPEN_MAX);
        let over = MemoChange {
            add: vec![add(MemoKind::Todo, "one too many")],
            update: vec![MemoUpdate {
                id: full[0].id.clone(),
                text: Some("changed".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(
            refused(&sessions, &key, MemoWriter::User, over).await,
            MemoRejection::TooManyOpen
        );
        assert_eq!(items(&sessions, &key).await, full);
        // 同じ変更で 1 件を完了にすれば足せる。完了は上限に数えない。
        let mut swap = status(&full[0].id, MemoStatus::Done);
        swap.add = vec![add(MemoKind::Todo, "new")];
        let swapped = saved(&sessions, &key, AGENT, swap).await;
        assert_eq!(swapped.len(), MEMO_OPEN_MAX + 1);
        // 完了を未完了に戻すのも、上限を超えるなら断る。
        assert_eq!(
            refused(
                &sessions,
                &key,
                AGENT,
                status(&full[0].id, MemoStatus::Open)
            )
            .await,
            MemoRejection::TooManyOpen
        );
        assert_eq!(items(&sessions, &key).await, swapped);
    })
    .await;
}

#[tokio::test]
async fn only_the_newest_fifty_done_items_are_kept() {
    each_backend(async |sessions, key, _| {
        let names: Vec<String> = (0..52).map(|n| format!("t{n}")).collect();
        for chunk in names.chunks(26) {
            let chunk: Vec<&str> = chunk.iter().map(String::as_str).collect();
            saved(&sessions, &key, AGENT, adds(&chunk)).await;
        }
        let all = items(&sessions, &key).await;
        // 作成順ではなく、完了した順に残す。
        for item in all.iter().rev() {
            saved(&sessions, &key, AGENT, status(&item.id, MemoStatus::Done)).await;
        }
        let kept = items(&sessions, &key).await;
        assert_eq!(kept.len(), MEMO_DONE_MAX);
        assert_eq!(texts(&kept), texts(&all[..50]));

        let open = saved(&sessions, &key, AGENT, adds(&["open"])).await;
        assert_eq!(open.len(), MEMO_DONE_MAX + 1);
        let cleared = saved(
            &sessions,
            &key,
            MemoWriter::User,
            MemoChange {
                clear_done: true,
                ..Default::default()
            },
        )
        .await;
        assert_eq!(texts(&cleared), ["open"]);
        assert_eq!(items(&sessions, &key).await, cleared);
    })
    .await;
}

#[tokio::test]
async fn one_change_carries_at_most_fifty_operations() {
    each_backend(async |sessions, key, _| {
        let existing = saved(&sessions, &key, AGENT, adds(&["a"])).await;
        let mut change = adds(&["x"; 49]);
        change.update = status(&existing[0].id, MemoStatus::Done).update;
        change.remove = vec![existing[0].id.clone()];
        assert_eq!(
            refused(&sessions, &key, AGENT, change).await,
            MemoRejection::TooManyChanges
        );
        assert_eq!(items(&sessions, &key).await, existing);
        assert_eq!(
            saved(&sessions, &key, AGENT, adds(&["x"; 50])).await.len(),
            51
        );
    })
    .await;
}

#[tokio::test]
async fn the_agent_cannot_rewrite_or_remove_what_the_user_wrote() {
    each_backend(async |sessions, key, _| {
        let mine = saved(&sessions, &key, MemoWriter::User, adds(&["mine"])).await;
        let id = mine[0].id.clone();
        let edit = |kind, text: Option<&str>| MemoChange {
            add: vec![add(MemoKind::Todo, "sneaked in")],
            update: vec![MemoUpdate {
                id: id.clone(),
                kind,
                text: text.map(str::to_owned),
                status: Some(MemoStatus::Done),
            }],
            ..Default::default()
        };
        let remove = MemoChange {
            add: vec![add(MemoKind::Todo, "sneaked in")],
            remove: vec![id.clone()],
            ..Default::default()
        };
        for change in [
            edit(None, Some("theirs")),
            edit(Some(MemoKind::Note), None),
            remove,
        ] {
            assert_eq!(
                refused(&sessions, &key, AGENT, change).await,
                MemoRejection::Protected(id.clone())
            );
            assert_eq!(items(&sessions, &key).await, mine);
        }
        // 値が同じなら書き換えではないので、状態の変更は通る。
        let done = saved(
            &sessions,
            &key,
            AGENT,
            MemoChange {
                update: vec![MemoUpdate {
                    id: id.clone(),
                    kind: Some(MemoKind::Todo),
                    text: Some("mine".into()),
                    status: Some(MemoStatus::Done),
                }],
                ..Default::default()
            },
        )
        .await;
        assert_eq!(done[0].status, MemoStatus::Done);
        assert_eq!(done[0].author, MemoAuthor::User);
        assert_eq!(done[0].turn_id, None);
    })
    .await;
}

#[tokio::test]
async fn an_unknown_item_refuses_the_whole_change() {
    each_backend(async |sessions, key, _| {
        for change in [
            status("memo_missing", MemoStatus::Done),
            MemoChange {
                remove: vec!["memo_missing".into()],
                ..Default::default()
            },
        ] {
            let mut change = change;
            change.add = vec![add(MemoKind::Todo, "x")];
            assert_eq!(
                refused(&sessions, &key, MemoWriter::User, change).await,
                MemoRejection::NotFound("memo_missing".into())
            );
        }
        assert!(items(&sessions, &key).await.is_empty());
    })
    .await;
}

async fn rows(pool: Option<&sqlx::PgPool>, key: &str) -> i64 {
    match pool {
        Some(pool) => sqlx::query_scalar(
            "SELECT COUNT(*) FROM kotoyose.session_memo_items WHERE conversation_key=$1",
        )
        .bind(key)
        .fetch_one(pool)
        .await
        .unwrap(),
        None => 0,
    }
}

#[tokio::test]
async fn a_missing_or_deleted_conversation_has_no_memo() {
    each_backend(async |sessions, key, pool| {
        let never = format!("{key}-never");
        assert_eq!(sessions.memo_items(&never).await.unwrap(), None);
        assert_eq!(
            refused(&sessions, &never, AGENT, adds(&["x"])).await,
            MemoRejection::ConversationGone
        );
        assert_eq!(rows(pool.as_ref(), &never).await, 0);

        saved(&sessions, &key, AGENT, adds(&["one"])).await;
        sessions.delete_session(&key).await.unwrap();
        assert_eq!(rows(pool.as_ref(), &key).await, 0);
        assert_eq!(sessions.memo_items(&key).await.unwrap(), None);
        assert_eq!(
            refused(&sessions, &key, AGENT, adds(&["late"])).await,
            MemoRejection::ConversationGone
        );
        // 同じキーで会話が作り直されても、前のメモは戻らない。
        seed(&sessions, &key).await;
        assert!(items(&sessions, &key).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn deleting_every_interaction_by_selection_also_removes_the_memo() {
    each_backend(async |sessions, key, pool| {
        saved(&sessions, &key, AGENT, adds(&["one"])).await;
        let everything = SessionSelection {
            runtime: None,
            provider: None,
            scope: SessionScope::All,
            subagents: SessionSubagents::Include,
        };
        sessions
            .delete_session_selection_with_handoffs(&key, everything)
            .await
            .unwrap();
        assert_eq!(rows(pool.as_ref(), &key).await, 0);
        assert_eq!(sessions.memo_items(&key).await.unwrap(), None);
        seed(&sessions, &key).await;
        assert!(items(&sessions, &key).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn racing_adds_never_exceed_the_open_limit() {
    each_backend(async |sessions, key, _| {
        saved(&sessions, &key, AGENT, adds(&["x"; 50])).await;
        saved(&sessions, &key, AGENT, adds(&["x"; 45])).await;
        let racers: Vec<_> = (0..10)
            .map(|n| {
                let (sessions, key) = (sessions.clone(), key.clone());
                tokio::spawn(async move {
                    sessions
                        .change_memo(&key, AGENT, adds(&[&format!("r{n}")]))
                        .await
                        .unwrap()
                        .is_ok()
                })
            })
            .collect();
        let mut added = 0;
        for racer in racers {
            added += usize::from(racer.await.unwrap());
        }
        assert_eq!(added, 5);
        assert_eq!(items(&sessions, &key).await.len(), MEMO_OPEN_MAX);
    })
    .await;
}
