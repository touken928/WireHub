use super::*;

#[test]
fn persisted_peer_address_validation_accepts_last_peer_ip_and_rejects_reserved_addresses() {
    for (ip, expected) in [
        ("10.77.0.254", true),
        ("10.77.0.1", false),
        ("10.77.0.255", false),
    ] {
        let store = Store::open(":memory:").unwrap();
        store.bind_test_identity();
        store
            .setup("10.77.0.0/24", "hub.example:51820", 25)
            .unwrap();
        store
            .add_group(&Group {
                id: "g".into(),
                name: "g".into(),
                allowed_groups: vec![],
            })
            .unwrap();
        let secret = StaticSecret::from([211u8; 32]);
        store
            .add_peer(&Peer {
                id: "p".into(),
                name: "p".into(),
                public_key: base64::engine::general_purpose::STANDARD
                    .encode(PublicKey::from(&secret).as_bytes()),
                ipv4: ip.into(),
                group_id: "g".into(),
                enabled: true,
                received_bytes: 0,
                sent_bytes: 0,
                last_handshake_unix: None,
            })
            .unwrap();
        let snapshot = store.runtime_snapshot().unwrap();
        assert_eq!(
            crate::kernel::CompiledSnapshot::try_from(snapshot).is_ok(),
            expected,
            "{ip}"
        );
    }
}

#[tokio::test]
async fn forward_load_errors_fail_closed_and_are_acknowledged() {
    async fn broken_store(path: &std::path::Path) -> Arc<Store> {
        let store = Arc::new(Store::open(path.to_str().unwrap()).unwrap());
        store.bind_test_identity();
        store
            .setup("10.77.0.0/24", "hub.example:51820", 25)
            .unwrap();
        store
            .add_group(&Group {
                id: "g".into(),
                name: "g".into(),
                allowed_groups: vec![],
            })
            .unwrap();
        let secret = StaticSecret::from([41u8; 32]);
        store
            .add_peer(&Peer {
                id: "p".into(),
                name: "p".into(),
                public_key: base64::engine::general_purpose::STANDARD
                    .encode(PublicKey::from(&secret).as_bytes()),
                ipv4: "10.77.0.2".into(),
                group_id: "g".into(),
                enabled: true,
                received_bytes: 0,
                sent_bytes: 0,
                last_handshake_unix: None,
            })
            .unwrap();
        create_forward_for_test(
            &store,
            Forward {
                id: "f".into(),
                name: "f".into(),
                protocol: "udp".into(),
                target_peer_id: "p".into(),
                listen_port: 53,
                target_port: 53,
                allowed_group_ids: vec!["g".into()].into(),
            },
        );
        store
    }
    let dir = tempfile::tempdir().unwrap();
    let startup_store = broken_store(&dir.path().join("startup.sqlite")).await;
    rusqlite::Connection::open(dir.path().join("startup.sqlite"))
        .unwrap()
        .execute("UPDATE forwards SET allowed='not-json'", [])
        .unwrap();
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let result = initialize_store_runtime(socket, startup_store, [42; 32]).await;
    assert!(result.is_err(), "invalid startup snapshot is rejected");

    let reload_store = broken_store(&dir.path().join("reload.sqlite")).await;
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (kernel, handle) = initialize_store_runtime(socket, reload_store.clone(), [43; 32])
        .await
        .unwrap();
    let task = tokio::spawn(kernel.run());
    assert!(handle.is_ready());
    rusqlite::Connection::open(dir.path().join("reload.sqlite"))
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
    rusqlite::Connection::open(dir.path().join("reload.sqlite"))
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
        let store = Arc::new(Store::open(db.to_str().unwrap()).unwrap());
        store.bind_test_identity();
        store
            .setup("10.88.0.0/24", "hub.example:51820", 25)
            .unwrap();
        for group in [
            Group {
                id: "a".into(),
                name: "A".into(),
                allowed_groups: vec!["b".into()],
            },
            Group {
                id: "c".into(),
                name: "C".into(),
                allowed_groups: vec!["b".into()],
            },
            Group {
                id: "b".into(),
                name: "B".into(),
                allowed_groups: vec![],
            },
        ] {
            store.add_group(&group).unwrap();
        }
        store.set_acl("a", &["b".into()]).unwrap();
        store.set_acl("c", &["b".into()]).unwrap();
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
            store
                .add_peer(&Peer {
                    id: id.into(),
                    name: id.into(),
                    public_key: base64::engine::general_purpose::STANDARD
                        .encode(PublicKey::from(secret).as_bytes()),
                    ipv4: ip.into(),
                    group_id: group.into(),
                    enabled: true,
                    received_bytes: 0,
                    sent_bytes: 0,
                    last_handshake_unix: None,
                })
                .unwrap();
        }
        let hub_private = [84u8; 32];
        let hub_public = PublicKey::from(&StaticSecret::from(hub_private));
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = server.local_addr().unwrap();
        let (kernel, handle) = initialize_store_runtime(server, store.clone(), hub_private)
            .await
            .unwrap();
        let task = tokio::spawn(kernel.run());
        assert!(handle.is_ready());
        let sockets = [
            UdpSocket::bind("127.0.0.1:0").await.unwrap(),
            UdpSocket::bind("127.0.0.1:0").await.unwrap(),
            UdpSocket::bind("127.0.0.1:0").await.unwrap(),
        ];
        let mut clients: Vec<Tunn> = secrets
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, s)| Tunn::new(s, hub_public, None, None, 90 + i as u32, None))
            .collect();
        let mut tx = vec![0; 65535];
        let mut rx = vec![0; 65535];
        for i in 0..3 {
            establish_client(&sockets[i], address, &mut clients[i], &mut tx, &mut rx).await;
        }
        let packet = |src, dst, payload| service_packet(17, src, dst, 12000, 9000, 0, payload);
        for (index, source, dest, payload) in [
            (0, [10, 88, 0, 2], [10, 88, 0, 3], b"initial-a".as_slice()),
            (2, [10, 88, 0, 4], [10, 88, 0, 3], b"initial-c".as_slice()),
        ] {
            send_inner(
                &sockets[index],
                address,
                &mut clients[index],
                &packet(source, dest, payload),
                &mut tx,
            )
            .await;
            assert_eq!(
                &timeout(
                    Duration::from_secs(2),
                    recv_inner(&sockets[1], &mut clients[1], &mut rx, &mut tx)
                )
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
        store.set_acl("a", &[]).unwrap();
        store
            .add_group(&Group {
                id: "new".into(),
                name: "New".into(),
                allowed_groups: vec![],
            })
            .unwrap();
        let d_secret = StaticSecret::from([85u8; 32]);
        store
            .add_peer(&Peer {
                id: "d".into(),
                name: "D".into(),
                public_key: base64::engine::general_purpose::STANDARD
                    .encode(PublicKey::from(&d_secret).as_bytes()),
                ipv4: "10.88.0.5".into(),
                group_id: "new".into(),
                enabled: true,
                received_bytes: 0,
                sent_bytes: 0,
                last_handshake_unix: None,
            })
            .unwrap();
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
        clients[0] = Tunn::new(secrets[0].clone(), hub_public, None, None, 90, None);
        clients[1] = Tunn::new(secrets[1].clone(), hub_public, None, None, 91, None);
        clients[2] = Tunn::new(secrets[2].clone(), hub_public, None, None, 92, None);
        for i in [0, 1, 2] {
            establish_client(&sockets[i], address, &mut clients[i], &mut tx, &mut rx).await;
        }
        send_inner(
            &sockets[0],
            address,
            &mut clients[0],
            &packet([10, 88, 0, 2], [10, 88, 0, 3], b"revoked-a"),
            &mut tx,
        )
        .await;
        assert_no_inner(&sockets[1], address, &mut clients[1], &mut rx, &mut tx).await;
        send_inner(
            &sockets[2],
            address,
            &mut clients[2],
            &packet([10, 88, 0, 4], [10, 88, 0, 3], b"allowed-c"),
            &mut tx,
        )
        .await;
        assert_eq!(
            &timeout(
                Duration::from_secs(2),
                recv_inner(&sockets[1], &mut clients[1], &mut rx, &mut tx)
            )
            .await
            .unwrap()[28..],
            b"allowed-c"
        );
        task.abort();
    })
    .await
    .expect("bounded malformed snapshot recovery test");
}
