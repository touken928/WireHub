use super::*;

#[tokio::test]
async fn forward_load_errors_fail_closed_and_are_acknowledged() {
    fn broken_store(path: &std::path::Path) -> Arc<Store> {
        let store = open_test_store(path.to_str().unwrap(), "10.77.0.0/24");
        store.add_group(&model_group("g", &[])).unwrap();
        add_peer_secret(
            &store,
            "p",
            "10.77.0.2",
            "g",
            &StaticSecret::from([41u8; 32]),
        );
        create_forward_for_test(&store, model_forward("f", "udp", "p", 53, 53, &["g"]));
        store
    }

    let dir = tempfile::tempdir().unwrap();
    let startup_path = dir.path().join("startup.sqlite");
    let startup_store = broken_store(&startup_path);
    rusqlite::Connection::open(&startup_path)
        .unwrap()
        .execute("UPDATE forwards SET allowed='not-json'", [])
        .unwrap();
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let result = initialize_store_runtime(socket, startup_store, [42; 32]).await;
    assert!(result.is_err(), "invalid startup snapshot is rejected");

    let reload_path = dir.path().join("reload.sqlite");
    let reload_store = broken_store(&reload_path);
    let (_, _, handle, task) = spawn_store_runtime(reload_store, [43; 32]).await;
    assert!(handle.is_ready());
    rusqlite::Connection::open(&reload_path)
        .unwrap()
        .execute("UPDATE forwards SET allowed='not-json'", [])
        .unwrap();
    assert_eq!(
        handle.reload().await,
        Err(ReloadError::Rejected),
        "reload reports invalid persisted forward state"
    );
    assert!(!handle.is_ready(), "failed reload marks runtime degraded");
    assert!(
        handle.stats().await.is_empty(),
        "failed reload clears runtime peer stats"
    );
    time::sleep(Duration::from_millis(1200)).await;
    assert!(!handle.is_ready(), "failed retry remains fail-closed");
    rusqlite::Connection::open(&reload_path)
        .unwrap()
        .execute("UPDATE forwards SET allowed='[\"g\"]'", [])
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    while !handle.is_ready() && Instant::now() < deadline {
        time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        handle.is_ready(),
        "timer recovers after a complete valid snapshot is restored"
    );
    assert!(
        handle.stats().await.contains_key("p"),
        "recovery installs the latest persisted peer snapshot"
    );
    task.abort();
}

#[tokio::test]
async fn malformed_snapshot_recovery_installs_only_latest_policy_and_peers() {
    timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("latest-policy.sqlite");
        let store = open_test_store(db.to_str().unwrap(), "10.88.0.0/24");
        add_groups_with_acls(&store, &[("a", &["b"]), ("c", &["b"]), ("b", &[])]);
        let secrets = [
            StaticSecret::from([81u8; 32]),
            StaticSecret::from([82u8; 32]),
            StaticSecret::from([83u8; 32]),
        ];
        for ((id, ip, group), secret) in [
            ("a", "10.88.0.2", "a"),
            ("b", "10.88.0.3", "b"),
            ("c", "10.88.0.4", "c"),
        ]
        .into_iter()
        .zip(secrets.iter())
        {
            add_peer_secret(&store, id, ip, group, secret);
        }

        let (address, hub_public, handle, task) =
            spawn_store_runtime(store.clone(), [84u8; 32]).await;
        assert!(handle.is_ready());
        let mut clients = Vec::with_capacity(3);
        for (i, secret) in secrets.into_iter().enumerate() {
            let mut client = TestClient::new(secret, hub_public, 90 + i as u32).await;
            client.establish(address).await;
            clients.push(client);
        }

        let packet = |src, dst, payload| service_packet(17, src, dst, 12000, 9000, 0, payload);
        for (index, source, dest, payload) in [
            (0, [10, 88, 0, 2], [10, 88, 0, 3], b"initial-a".as_slice()),
            (2, [10, 88, 0, 4], [10, 88, 0, 3], b"initial-c".as_slice()),
        ] {
            clients[index]
                .send_inner(address, &packet(source, dest, payload))
                .await;
            assert_eq!(
                &timeout(Duration::from_secs(2), clients[1].recv_inner())
                    .await
                    .unwrap()[28..],
                payload
            );
        }

        rusqlite::Connection::open(&db)
            .unwrap()
            .execute("UPDATE groups SET allowed='broken-json' WHERE id='c'", [])
            .unwrap();
        assert_eq!(handle.reload().await, Err(ReloadError::Rejected));
        assert!(!handle.is_ready());
        assert!(
            handle.stats().await.is_empty(),
            "failed snapshot publishes no partial peer statistics"
        );

        // Mutate the still-malformed database while fail-closed: revoke A,
        // and add a new group/peer. Timer retries must not expose a partial install.
        let revision = store.revision().unwrap();
        assert!(store.set_acl("a", &[]).is_err());
        assert_eq!(store.revision().unwrap(), revision);
        // Production policy writes roll back on corrupt group data. Simulate an
        // external edit while the snapshot is still unreadable.
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute("UPDATE groups SET allowed='[]' WHERE id='a'", [])
            .unwrap();
        store.add_group(&model_group("new", &[])).unwrap();
        add_peer_secret(
            &store,
            "d",
            "10.88.0.5",
            "new",
            &StaticSecret::from([85u8; 32]),
        );
        time::sleep(Duration::from_millis(2200)).await;
        assert!(!handle.is_ready());
        assert!(
            handle.stats().await.is_empty(),
            "retry failure remains empty and fail-closed"
        );

        rusqlite::Connection::open(&db)
            .unwrap()
            .execute("UPDATE groups SET allowed='[\"b\"]' WHERE id='c'", [])
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        while !handle.is_ready() && Instant::now() < deadline {
            time::sleep(Duration::from_millis(40)).await;
        }
        assert!(
            handle.is_ready(),
            "timer retries the repaired latest snapshot without another reload"
        );
        assert!(
            handle.stats().await.contains_key("d"),
            "latest complete snapshot includes the added peer"
        );

        for client in &mut clients {
            client.reset_and_establish(address).await;
        }
        clients[0]
            .send_inner(
                address,
                &packet([10, 88, 0, 2], [10, 88, 0, 3], b"revoked-a"),
            )
            .await;
        clients[1].assert_no_inner(address).await;
        clients[2]
            .send_inner(
                address,
                &packet([10, 88, 0, 4], [10, 88, 0, 3], b"allowed-c"),
            )
            .await;
        assert_eq!(
            &timeout(Duration::from_secs(2), clients[1].recv_inner())
                .await
                .unwrap()[28..],
            b"allowed-c"
        );
        task.abort();
    })
    .await
    .expect("bounded malformed snapshot recovery test");
}
