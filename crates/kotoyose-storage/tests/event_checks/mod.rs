use kotoyose_storage::{InteractionEventRow, SessionRepository};

pub async fn assert_event_writes(repo: &SessionRepository, event: InteractionEventRow) {
    assert!(
        repo.visible_events_after(event.interaction_id, -1)
            .await
            .unwrap()
            .unwrap()
            .is_empty()
    );
    assert!(
        repo.visible_events_after(i64::MIN, -1)
            .await
            .unwrap()
            .is_none()
    );
    repo.append_event(event.clone()).await.unwrap();
    let turn = event.interaction_id;
    let make = |seq| InteractionEventRow {
        seq,
        ..event.clone()
    };
    assert!(repo.append_event(event.clone()).await.is_err());
    for mut invalid in [vec![make(2), make(1)], vec![make(3), make(3)]] {
        assert!(repo.append_events(turn, &mut invalid).await.is_err());
        assert_eq!(invalid.len(), 2);
    }
    assert_eq!(repo.list_events(turn).await.unwrap().len(), 1);
    let mut batch = vec![make(3), make(2)];
    repo.append_events(turn, &mut batch).await.unwrap();
    assert!(batch.is_empty());
    repo.append_events(turn, &mut batch).await.unwrap();
    let saved = repo.list_events(turn).await.unwrap();
    assert_eq!(
        saved.iter().map(|row| row.seq).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert_eq!(saved[2].payload, event.payload);
    for (after, expected) in [
        (i64::MIN, vec![1, 2, 3]),
        (1, vec![2, 3]),
        (3, vec![]),
        (i64::MAX, vec![]),
    ] {
        let rows = repo
            .visible_events_after(turn, after)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rows.iter().map(|row| row.seq).collect::<Vec<_>>(), expected);
    }
}
