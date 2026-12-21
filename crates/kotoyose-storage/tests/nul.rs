//! NUL (U+0000) を含む入力が、メモリと PostgreSQL の両方で、保存でき、U+2400 に置き換わって読み戻せること。
//! PostgreSQL 側は KOTOYOSE_TEST_DATABASE_URL に明示した使い捨て DB だけで実行し、行は一意な接頭辞で分ける。
//! NUL は必ずエスケープ (`\0` / `\u{0}`) で書く。
use chrono::Utc;
use kotoyose_storage::*;
use serde_json::{Value, json};

const SYMBOL: &str = "\u{2400}";

async fn each_backend(test: impl AsyncFn(SessionRepository, String)) {
    let prefix = format!("nul_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    test(SessionRepository::new(StoragePool::memory()), prefix).await;
    if let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        init_schema(&pool).await.unwrap();
        let prefix = format!("nul_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        test(SessionRepository::new(pool), prefix).await;
    }
}

fn no_nul(value: &Value) -> bool {
    !serde_json::to_string(value).unwrap().contains("\\u0000")
}

#[tokio::test]
async fn a_turn_with_nul_in_every_tool_field_is_stored_and_read_back_scrubbed() {
    each_backend(async |repo, prefix| {
        let key = format!("{prefix}-turn");
        let id = repo
            .record_received(InteractionRecord {
                conversation_key: Some(key.clone()),
                prompt: "read \0 this".into(),
                model: "model".into(),
                metadata: json!({"k\0ey": ["v\0", {"n\0": "x\0"}]}),
                ..Default::default()
            })
            .await
            .unwrap();
        repo.record_route_with_target(id, "codex", "model", Some(&json!({"cwd": "/a\0b"})))
            .await
            .unwrap();
        let mut events = vec![
            InteractionEventRow {
                id: 0,
                interaction_id: id,
                seq: 1,
                ts: Utc::now(),
                kind: "tool_result".into(),
                tool_name: Some("ba\0sh".into()),
                summary: Some("tail \0\0 out".into()),
                payload: Some(json!({"output": "bin\0ary", "ke\0y": {"deep": ["\0"]}})),
            },
            InteractionEventRow {
                id: 0,
                interaction_id: id,
                seq: 2,
                ts: Utc::now(),
                kind: "text".into(),
                tool_name: None,
                summary: None,
                payload: None,
            },
        ];
        repo.append_events(id, &mut events).await.unwrap();
        repo.append_event(InteractionEventRow {
            id: 0,
            interaction_id: id,
            seq: 3,
            ts: Utc::now(),
            kind: "tool_result".into(),
            tool_name: None,
            summary: Some("single \0".into()),
            payload: Some(json!({"\0": "\0"})),
        })
        .await
        .unwrap();
        repo.record_live_completion(id, "answer \0 end", Some(1), Some(2), Some("rt\0id"))
            .await
            .unwrap();

        let detail = repo
            .get_session_detail(&key, None, None, None)
            .await
            .unwrap()
            .unwrap();
        let row = &detail.interactions[0];
        assert_eq!(row.prompt, format!("read {SYMBOL} this"));
        assert_eq!(row.prompt_chars, "read \0 this".chars().count() as i32);
        assert_eq!(
            row.response.as_deref(),
            Some(&*format!("answer {SYMBOL} end"))
        );
        assert_eq!(
            row.response_chars,
            Some("answer \0 end".chars().count() as i32)
        );
        assert_eq!(
            row.runtime_session_id.as_deref(),
            Some(&*format!("rt{SYMBOL}id"))
        );
        assert_eq!(
            row.metadata["k\u{2400}ey"],
            json!(["v\u{2400}", {"n\u{2400}": "x\u{2400}"}])
        );
        assert_eq!(row.metadata["rewind_target"]["cwd"], "/a\u{2400}b");
        let stored = repo.list_events(id).await.unwrap();
        assert_eq!(stored.len(), 3);
        assert_eq!(stored[0].tool_name.as_deref(), Some("ba\u{2400}sh"));
        assert_eq!(
            stored[0].summary.as_deref(),
            Some("tail \u{2400}\u{2400} out")
        );
        assert_eq!(
            stored[0].payload,
            Some(json!({"output": "bin\u{2400}ary", "ke\u{2400}y": {"deep": ["\u{2400}"]}}))
        );
        assert_eq!(stored[2].payload, Some(json!({"\u{2400}": "\u{2400}"})));
        assert!(stored.iter().all(|e| e.payload.as_ref().is_none_or(no_nul)));

        let failed = repo
            .record_received(InteractionRecord {
                conversation_key: Some(format!("{prefix}-failed")),
                model: "model".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        repo.record_failed(failed, "boom \0").await.unwrap();
        let detail = repo
            .get_session_detail(&format!("{prefix}-failed"), None, None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            detail.interactions[0].error_message.as_deref(),
            Some(&*format!("boom {SYMBOL}"))
        );
    })
    .await;
}

#[tokio::test]
async fn titles_sessions_settings_and_metadata_patches_accept_nul() {
    each_backend(async |repo, prefix| {
        let key = format!("{prefix}-meta");
        let id = repo
            .record_received(InteractionRecord {
                conversation_key: Some(key.clone()),
                model: "model".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(
            repo.set_session_title(&key, Some("ti\0tle")).await.unwrap(),
            Some("ti\u{2400}tle".to_owned())
        );
        assert_eq!(
            repo.get_session_title(&key).await.unwrap().as_deref(),
            Some("ti\u{2400}tle")
        );
        repo.merge_interaction_metadata(id, &json!({"delegation_partial_text": "p\0", "k\0": 1}))
            .await
            .unwrap();
        let row = repo.find_by_id(id).await.unwrap().unwrap();
        assert_eq!(row.metadata["delegation_partial_text"], "p\u{2400}");
        assert_eq!(row.metadata["k\u{2400}"], 1);

        assert!(
            repo.insert_auto_title_done(&key, "auto \0 title", Some("conn\0"), Some("m\0"))
                .await
                .unwrap()
        );
        let auto = repo.get_auto_title(&key).await.unwrap().unwrap();
        assert_eq!(auto.title.as_deref(), Some("auto \u{2400} title"));
        assert_eq!(auto.connection.as_deref(), Some("conn\u{2400}"));

        let session_key = format!("{prefix}-session");
        repo.upsert_session(SessionRecord {
            conversation_key: session_key.clone(),
            claude_session_id: "cid\0".into(),
            runtime_session_id: Some("rid\0".into()),
            provider: "codex".into(),
            model: "m\0".into(),
            metadata: json!({"session_identity": "i\0", "x\0": ["\0"]}),
        })
        .await
        .unwrap();
        assert_eq!(
            repo.lookup_session(&session_key, Some("codex"), None, None)
                .await
                .unwrap()
                .as_deref(),
            Some("rid\u{2400}")
        );

        let settings = repo
            .patch_session_settings(
                &key,
                &serde_json::from_value(json!({"cwd": "/w\u{0}d", "alias": "a\u{0}"})).unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(settings.cwd.as_deref(), Some("/w\u{2400}d"));
        assert_eq!(
            repo.get_session_settings(&key)
                .await
                .unwrap()
                .alias
                .as_deref(),
            Some("a\u{2400}")
        );
        // 承認グラントの class は識別子なので、置き換えずに拒否する。
        assert!(matches!(
            repo.add_approval_grant(&key, "cls\0").await,
            Err(StorageError::Invalid(_))
        ));
    })
    .await;
}

#[tokio::test]
async fn queued_messages_and_background_commands_accept_nul() {
    each_backend(async |repo, prefix| {
        let key = format!("{prefix}-queue");
        repo.record_received(InteractionRecord {
            conversation_key: Some(key.clone()),
            model: "model".into(),
            ..Default::default()
        })
        .await
        .unwrap();
        let limits = QueueLimits {
            max_items: 10,
            max_bytes: 1 << 20,
            max_images: 4,
        };
        let EnqueueOutcome::Added(item) = repo
            .enqueue_message(
                &key,
                &json!([{"type": "text", "text": "q\0ueued"}]),
                &json!({"mo\0del": "m\0"}),
                limits,
            )
            .await
            .unwrap()
        else {
            panic!("the message should be queued");
        };
        assert_eq!(
            item.content,
            json!([{"type": "text", "text": "q\u{2400}ueued"}])
        );
        assert_eq!(item.settings, json!({"mo\u{2400}del": "m\u{2400}"}));
        let updated = repo
            .update_queued_message(&key, item.id, &json!("edit\0ed"), None, 1 << 20)
            .await
            .unwrap();
        let UpdateOutcome::Updated(updated) = updated else {
            panic!("the message should be updated");
        };
        assert_eq!(updated.content, json!("edit\u{2400}ed"));
        let snapshot = repo.queue_snapshot(&key).await.unwrap();
        assert_eq!(snapshot.items.len(), 1);
        assert_eq!(snapshot.items[0].content, json!("edit\u{2400}ed"));

        let command = BackgroundCommand {
            id: format!("{prefix}-cmd"),
            owner: "admin".into(),
            conversation_key: key.clone(),
            label: Some("la\0bel".into()),
            command: "tail \0 file".into(),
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
            pgid: None,
            proc_token: None,
            host: None,
            stopped_by: None,
        };
        repo.insert_command(&command).await.unwrap();
        let mut done = command.clone();
        done.status = "exited".into();
        done.exit_code = Some(0);
        done.ended_at = Some(Utc::now());
        done.output_tail = Some("raw \0\0 bytes".into());
        repo.finish_command(&done).await.unwrap();
        let stored = repo
            .get_command("admin", &key, &command.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.label.as_deref(), Some("la\u{2400}bel"));
        assert_eq!(stored.command, "tail \u{2400} file");
        assert_eq!(
            stored.output_tail.as_deref(),
            Some("raw \u{2400}\u{2400} bytes")
        );
    })
    .await;
}

#[tokio::test]
async fn imports_with_nul_are_stored_once_and_found_again() {
    each_backend(async |repo, prefix| {
        let key = format!("{prefix}-import");
        let received_at = Utc::now();
        let import = || SessionImport {
            key: key.clone(),
            legacy: false,
            turn: ImportedTurn {
                source_kind: "codex".into(),
                session_id: "sid".into(),
                turn_index: 0,
                prompt: "p\0rompt".into(),
                response: "r\0esponse".into(),
                model: "m".into(),
                session_title: Some("t\0".into()),
                received_at,
                completed_at: received_at,
                tokens_in: None,
                tokens_out: None,
                is_subagent: false,
                launcher: None,
            },
        };
        assert_eq!(repo.import_matches(&[import()]).await.unwrap(), vec![None]);
        repo.record_imports("import", vec![import()]).await.unwrap();
        assert_eq!(
            repo.import_matches(&[import()]).await.unwrap(),
            vec![Some(key.clone())]
        );
        assert!(
            repo.exists_duplicate(&key, received_at, "p\0rompt")
                .await
                .unwrap()
        );
        let detail = repo
            .get_session_detail(&key, None, None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(detail.interactions[0].prompt, "p\u{2400}rompt");
        assert_eq!(
            detail.interactions[0].metadata["session_title"],
            "t\u{2400}"
        );
    })
    .await;
}

/// PostgreSQL が NUL を拒むことと、そのときのエラーに SQLSTATE が付くこと (本文は付かない)。
#[tokio::test]
async fn a_rejected_write_reports_the_sqlstate_without_the_value() {
    let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") else {
        return;
    };
    let pool = sqlx::PgPool::connect(&url).await.unwrap();
    init_schema(&pool).await.unwrap();
    let secret = "secret-body";
    let raw =
        sqlx::query("INSERT INTO kotoyose.session_titles(conversation_key,title) VALUES($1,$2)")
            .bind(format!("nul_raw_{}", uuid::Uuid::new_v4()))
            .bind(format!("{secret}\0"))
            .execute(&pool)
            .await
            .unwrap_err();
    let message = StorageError::from(raw).to_string();
    assert!(
        message.starts_with("database operation failed ["),
        "{message}"
    );
    assert!(message.contains("sqlstate="), "{message}");
    assert!(!message.contains(secret), "{message}");
    let json = sqlx::query("SELECT $1::jsonb")
        .bind(json!({"k": "\u{0}"}))
        .fetch_one(&pool)
        .await;
    assert!(json.is_err(), "jsonb must keep rejecting NUL escapes");
}

fn handoff_record() -> HandoffRecord {
    HandoffRecord {
        kept: None,
        kept_truncated: false,
        fork_from: None,
        fork_driver: None,
        kind: Default::default(),
        mode: Default::default(),
        cut_before: None,
        cut_preview: Some("pre\0view".into()),
        source_session: "origin".into(),
        source_owner: None,
        source_provider: None,
        source_runtime_session_id: None,
        from: "A".into(),
        to: "B".into(),
        turns_total: 1,
        turns_included: 1,
        tail: "ta\0il".into(),
        tail_bytes: 5,
        origins: Default::default(),
        source_runs: Default::default(),
        training_consent: Vec::new(),
        file: None,
        file_reason: None,
        cwd: Some("/w\0d".into()),
        place: "local".into(),
        created_at: Utc::now(),
    }
}

#[tokio::test]
async fn handoffs_projects_and_sources_accept_nul_in_their_contents() {
    each_backend(async |repo, prefix| {
        let key = format!("{prefix}-handoff");
        assert!(
            repo.insert_handoff(&key, "admin", handoff_record())
                .await
                .unwrap()
        );
        let stored = repo.handoff(&key, "admin").await.unwrap().unwrap();
        // メモリは型のまま持つので、PostgreSQL と同じく置き換わった値が返ること。
        assert_eq!(stored.tail, "ta\u{2400}il");
        assert_eq!(stored.cut_preview.as_deref(), Some("pre\u{2400}view"));
        assert_eq!(stored.cwd.as_deref(), Some("/w\u{2400}d"));
        let mut next = handoff_record();
        next.tail = "next\0".into();
        assert!(
            repo.update_handoff(&key, "admin", stored.created_at, next)
                .await
                .unwrap()
        );
        assert_eq!(
            repo.handoff(&key, "admin").await.unwrap().unwrap().tail,
            "next\u{2400}"
        );

        let projects = ProjectStore::new(repo.clone());
        let project = Project {
            name: format!("{prefix}-project"),
            label: "la\0bel".into(),
            place: "local".into(),
            folder: "/f\0".into(),
            model: Some("m\0".into()),
            ..Default::default()
        };
        projects.upsert(&project).await.unwrap();
        let listed = projects
            .list()
            .await
            .unwrap()
            .into_iter()
            .find(|p| p.name == project.name)
            .unwrap();
        assert_eq!(listed.label, "la\u{2400}bel");
        assert_eq!(listed.folder, "/f\u{2400}");
        assert_eq!(listed.model.as_deref(), Some("m\u{2400}"));

        let sources = SourceStore::new(StoragePool::memory());
        let id = format!("{prefix}-source");
        sources.put(&id, &json!({"n\0": ["v\0"]})).await.unwrap();
        assert_eq!(
            sources.get(&id).await.unwrap().unwrap().record,
            json!({"n\u{2400}": ["v\u{2400}"]})
        );
    })
    .await;
}

#[tokio::test]
async fn sources_on_postgres_accept_nul() {
    let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") else {
        return;
    };
    let pool = sqlx::PgPool::connect(&url).await.unwrap();
    init_schema(&pool).await.unwrap();
    let sources = SourceStore::new(pool);
    let id = format!("nul_{}-source", uuid::Uuid::new_v4().simple());
    sources.put(&id, &json!({"n\0": ["v\0"]})).await.unwrap();
    assert_eq!(
        sources.get(&id).await.unwrap().unwrap().record,
        json!({"n\u{2400}": ["v\u{2400}"]})
    );
    sources.delete(&id).await.unwrap();
}

#[tokio::test]
async fn identifiers_with_nul_are_rejected_instead_of_replaced() {
    each_backend(async |repo, prefix| {
        fn is_invalid<T: std::fmt::Debug>(result: Result<T, StorageError>) -> bool {
            matches!(result, Err(StorageError::Invalid(_)))
        }
        let clean = format!("{prefix}-ident");
        let record = |key: Option<&str>, api: Option<&str>| InteractionRecord {
            conversation_key: key.map(str::to_owned),
            api_key_name: api.map(str::to_owned),
            model: "model".into(),
            ..Default::default()
        };
        assert!(is_invalid(
            repo.record_received(record(Some("k\0"), None)).await
        ));
        assert!(is_invalid(
            repo.record_received(record(Some(&clean), Some("a\0")))
                .await
        ));
        assert!(is_invalid(
            repo.record_received(InteractionRecord {
                request_id: "r\0".into(),
                ..record(Some(&clean), None)
            })
            .await
        ));
        // 何も書かれていない。
        assert!(
            repo.get_session_detail(&clean, None, None, None)
                .await
                .unwrap()
                .is_none()
        );
        repo.record_received(record(Some(&clean), None))
            .await
            .unwrap();

        assert!(is_invalid(repo.set_session_title("k\0", Some("t")).await));
        assert!(is_invalid(
            repo.upsert_session(SessionRecord {
                conversation_key: "k\0".into(),
                claude_session_id: "c".into(),
                runtime_session_id: None,
                provider: "codex".into(),
                model: "m".into(),
                metadata: json!({}),
            })
            .await
        ));
        assert!(is_invalid(
            repo.patch_session_settings("k\0", &Default::default())
                .await
        ));
        let project_patch: SessionSettingsPatch =
            serde_json::from_value(json!({"project": "p\u{0}"})).unwrap();
        assert!(is_invalid(
            repo.patch_session_settings(&clean, &project_patch).await
        ));
        assert!(is_invalid(repo.add_approval_grant("k\0", "c").await));
        assert!(is_invalid(
            repo.insert_auto_title_done("k\0", "t", None, None).await
        ));
        let limits = QueueLimits {
            max_items: 10,
            max_bytes: 1 << 20,
            max_images: 4,
        };
        assert!(is_invalid(
            repo.enqueue_message("k\0", &json!("x"), &json!({}), limits)
                .await
        ));
        assert!(is_invalid(
            repo.update_queued_message("k\0", 1, &json!("x"), None, 1 << 20)
                .await
        ));
        assert!(is_invalid(
            repo.restore_queued_messages("k\0", &[], None).await
        ));
        assert!(is_invalid(repo.hold_queue("k\0", "reason").await));
        assert!(is_invalid(
            repo.insert_handoff("k\0", "admin", handoff_record()).await
        ));
        assert!(is_invalid(
            repo.insert_handoff(&clean, "o\0", handoff_record()).await
        ));
        assert!(is_invalid(
            repo.exists_duplicate("k\0", Utc::now(), "p").await
        ));
        assert!(is_invalid(
            repo.backfill_import_origin("k\0", "import", &json!({}))
                .await
        ));
        assert!(is_invalid(
            repo.delete_epoch_import_rows(&clean, "s\0").await
        ));

        let import = SessionImport {
            key: "k\0".into(),
            legacy: false,
            turn: ImportedTurn {
                source_kind: "codex".into(),
                session_id: "sid".into(),
                turn_index: 0,
                prompt: "p".into(),
                response: "r".into(),
                model: "m".into(),
                session_title: None,
                received_at: Utc::now(),
                completed_at: Utc::now(),
                tokens_in: None,
                tokens_out: None,
                is_subagent: false,
                launcher: None,
            },
        };
        assert!(is_invalid(repo.import_matches(&[import]).await));

        let command = |id: &str, owner: &str, key: &str| BackgroundCommand {
            id: id.into(),
            owner: owner.into(),
            conversation_key: key.into(),
            label: None,
            command: "c".into(),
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
            pgid: None,
            proc_token: None,
            host: None,
            stopped_by: None,
        };
        assert!(is_invalid(
            repo.insert_command(&command("i\0", "o", &clean)).await
        ));
        assert!(is_invalid(
            repo.insert_command(&command("i", "o\0", &clean)).await
        ));
        assert!(is_invalid(
            repo.finish_command(&command("i", "o", "k\0")).await
        ));

        let projects = ProjectStore::new(repo.clone());
        assert!(is_invalid(
            projects
                .upsert(&Project {
                    name: "p\0".into(),
                    place: "local".into(),
                    ..Default::default()
                })
                .await
        ));
        let tags = TagStore::new(StoragePool::memory());
        assert!(is_invalid(
            tags.replace(kotoyose_domain::TagKind::Skill, "n\0", &["t".to_owned()])
                .await
        ));
        assert!(is_invalid(
            tags.replace(kotoyose_domain::TagKind::Skill, "n", &["t\0".to_owned()])
                .await
        ));
        assert!(is_invalid(
            tags.add(kotoyose_domain::TagKind::Skill, "n\0", "t").await
        ));
        assert!(is_invalid(
            tags.rename_entity(kotoyose_domain::TagKind::Skill, "a", "b\0")
                .await
        ));

        let keys = ApiKeyStore::new(StoragePool::memory());
        assert!(is_invalid(keys.create("k\0", None).await));
        assert!(is_invalid(keys.create("k", Some("c\0")).await));
    })
    .await;
}

#[test]
fn secrets_reject_nul_in_the_name_and_purpose() {
    let dir = std::env::temp_dir().join(format!("kotoyose-nul-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = SecretStore::from_encoded_key(dir.join("secrets.json"), &"07".repeat(32)).unwrap();
    assert!(matches!(
        store.set("n\0", "v", None),
        Err(StorageError::Invalid(_))
    ));
    assert!(matches!(
        store.set("n", "v", Some("p\0")),
        Err(StorageError::Invalid(_))
    ));
    std::fs::remove_dir_all(dir).unwrap();
}

/// 値を含みうる DB エラー (SQLSTATE 22 系) で、書こうとした本文がエラー表示に出ないこと。
#[tokio::test]
async fn data_exception_errors_do_not_echo_the_value() {
    let Ok(url) = std::env::var("KOTOYOSE_TEST_DATABASE_URL") else {
        return;
    };
    let pool = sqlx::PgPool::connect(&url).await.unwrap();
    let secret = "secret-body";
    let error = sqlx::query("SELECT $1::text::int")
        .bind(secret)
        .execute(&pool)
        .await
        .unwrap_err();
    // 前提: PostgreSQL の主メッセージには入力値が入る。
    assert!(error.to_string().contains(secret), "{error}");
    let shown = StorageError::from(error).to_string();
    assert!(shown.contains("sqlstate=22P02"), "{shown}");
    assert!(!shown.contains(secret), "{shown}");
    // 22 系以外は、メッセージも出る。
    let error = sqlx::query("SELECT 1/0").execute(&pool).await.unwrap_err();
    assert!(
        StorageError::from(error)
            .to_string()
            .contains("sqlstate=22012")
    );
    let error = sqlx::query("SELECT * FROM kotoyose.no_such_table")
        .execute(&pool)
        .await
        .unwrap_err();
    let shown = StorageError::from(error).to_string();
    assert!(
        shown.contains("sqlstate=42P01") && shown.contains("no_such_table"),
        "{shown}"
    );
}
