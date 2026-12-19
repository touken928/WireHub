use super::*;

#[tokio::test]
async fn apply_snapshot_seeds_persisted_stats_and_retained_reload_keeps_runtime_stats() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("persisted-stats.sqlite");
    let store = Arc::new(Store::open(db.to_str().unwrap()).unwrap());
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
    let secret = StaticSecret::from([214u8; 32]);
    store
        .add_peer(&Peer {
            id: "p".into(),
            name: "p".into(),
            public_key: base64::engine::general_purpose::STANDARD
                .encode(PublicKey::from(&secret).as_bytes()),
            ipv4: "10.77.0.2".into(),
            group_id: "g".into(),
            enabled: true,
            received_bytes: 111,
            sent_bytes: 222,
            last_handshake_unix: Some(333),
        })
        .unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE peers SET rx=111,tx=222,last_handshake=333 WHERE id='p'",
            [],
        )
        .unwrap();
    let load =
        || crate::kernel::CompiledSnapshot::try_from(store.runtime_snapshot().unwrap()).unwrap();
    let mut state = RuntimeState {
        wireguard: wireguard::WireGuard::new([215; 32]),
        dataplane: crate::kernel::dataplane::DataPlane::default(),
        stats: HashMap::new(),
    };
    install_snapshot(load(), &mut state).unwrap();
    assert_eq!(
        state.stats["p"],
        PeerRuntimeStats {
            rx_bytes: 111,
            tx_bytes: 222,
            last_handshake_unix: Some(333),
            last_data_unix: None
        }
    );
    state.stats.get_mut("p").unwrap().rx_bytes = 444;
    state.stats.get_mut("p").unwrap().tx_bytes = 555;
    state.stats.get_mut("p").unwrap().last_handshake_unix = Some(666);
    state.stats.get_mut("p").unwrap().last_data_unix = Some(777);
    install_snapshot(load(), &mut state).unwrap();
    assert_eq!(
        state.stats["p"],
        PeerRuntimeStats {
            rx_bytes: 444,
            tx_bytes: 555,
            last_handshake_unix: Some(666),
            last_data_unix: Some(777)
        }
    );
    store.update_peer("p", None, Some(false)).unwrap();
    install_snapshot(load(), &mut state).unwrap();
    assert!(state.dataplane.authenticated_peer("p").is_none());
    assert!(!state.dataplane.has_route("10.77.0.2".parse().unwrap()));
    assert_eq!(state.stats["p"].rx_bytes, 444);
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut out = vec![0; 65535];
    assert!(matches!(
        state.wireguard.deliver(&socket, "p", &[], &mut out).await,
        crate::kernel::EgressOutcome::Failed
    ));
    store.update_peer("p", None, Some(true)).unwrap();
    install_snapshot(load(), &mut state).unwrap();
    assert!(state.dataplane.authenticated_peer("p").is_some());
    assert_eq!(state.stats["p"].rx_bytes, 444);
    assert_eq!(state.stats["p"].tx_bytes, 555);
}

#[tokio::test]
async fn router_does_not_publish_stats_per_packet_and_ignores_unauthenticated_updates() {
    let dir = tempfile::tempdir().unwrap();
    let store =
        Arc::new(Store::open(dir.path().join("endpoint.sqlite").to_str().unwrap()).unwrap());
    store.bind_test_identity();
    store.setup("10.1.0.0/24", "hub.example:51820", 25).unwrap();
    store
        .add_group(&Group {
            id: "a".into(),
            name: "A".into(),
            allowed_groups: vec![],
        })
        .unwrap();
    let a_secret = StaticSecret::from([17u8; 32]);
    store
        .add_peer(&Peer {
            id: "a".into(),
            name: "a".into(),
            public_key: base64::engine::general_purpose::STANDARD
                .encode(PublicKey::from(&a_secret).as_bytes()),
            ipv4: "10.1.0.2".into(),
            group_id: "a".into(),
            enabled: true,
            received_bytes: 0,
            sent_bytes: 0,
            last_handshake_unix: None,
        })
        .unwrap();
    let hub_private = [19u8; 32];
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    let (publish_tx, mut publish_rx) = mpsc::unbounded_channel();
    let (packet_tx, mut packet_rx) = mpsc::unbounded_channel();
    let (kernel, handle) = initialize_store_runtime(server, store, hub_private)
        .await
        .unwrap();
    let runtime = kernel.run();
    tokio::spawn(
        STATS_PUBLISH_COUNT.scope(
            std::cell::Cell::new(0),
            DISABLE_TIMERS_FOR_TEST.scope(
                true,
                PACKET_RESULT_OBSERVER
                    .scope(packet_tx, STATS_PUBLISH_OBSERVER.scope(publish_tx, runtime)),
            ),
        ),
    );
    // Initial statistics are published by initialize, before runtime task-local observers exist.
    let hub_public = PublicKey::from(&StaticSecret::from(hub_private));
    let original = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let migrated = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let attacker = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut a = Tunn::new(a_secret, hub_public, None, None, 51, None);
    let mut tx = vec![0u8; 65535];
    let mut rx = vec![0u8; 65535];

    // One installed peer receives index 0x200 (allocate_index starts at 2). This is a
    // syntactically valid Data packet whose receiver index hits, but has no session yet.
    let mut no_session = vec![0u8; 32];
    no_session[..4].copy_from_slice(&4u32.to_le_bytes());
    no_session[4..8].copy_from_slice(&0x200u32.to_le_bytes());
    attacker.send_to(&no_session, address).await.unwrap();
    assert!(
        !timeout(Duration::from_secs(1), packet_rx.recv())
            .await
            .unwrap()
            .unwrap(),
        "index-hit NoCurrentSession Data must be rejected"
    );
    assert!(
        publish_rx.try_recv().is_err(),
        "NoCurrentSession Data must not publish stats"
    );

    establish_client(&original, address, &mut a, &mut tx, &mut rx).await;
    assert!(
        timeout(Duration::from_secs(1), packet_rx.recv())
            .await
            .unwrap()
            .unwrap(),
        "authenticated initiation must be accepted"
    );
    assert!(
        publish_rx.try_recv().is_err(),
        "Packet processing does not publish a full stats map"
    );
    assert!(
        timeout(Duration::from_secs(1), packet_rx.recv())
            .await
            .unwrap()
            .unwrap(),
        "authenticated client keepalive completing the handshake must be accepted"
    );
    assert!(
        publish_rx.try_recv().is_err(),
        "Packet processing does not publish a full stats map"
    );
    handle.reload().await.unwrap();
    assert_eq!(
        publish_rx.recv().await.unwrap(),
        1,
        "Reload publishes immediately"
    );
    let shared = handle.stats().await;
    assert!(
        Arc::ptr_eq(&shared, &handle.stats().await),
        "Repeated API reads share a snapshot"
    );
    assert!(
        handle.stats().await["a"].last_handshake_unix.is_some(),
        "valid handshake updates published handshake stats"
    );

    // Valid keepalive from a different endpoint is authenticated, published and migrates endpoint.
    let TunnResult::WriteToNetwork(keepalive) = a.encapsulate(&[], &mut tx) else {
        panic!("expected encrypted keepalive")
    };
    let keepalive = keepalive.to_vec();
    migrated.send_to(&keepalive, address).await.unwrap();
    assert!(timeout(Duration::from_secs(1), packet_rx.recv())
        .await
        .unwrap()
        .unwrap());
    assert!(
        publish_rx.try_recv().is_err(),
        "Packet processing does not publish a full stats map"
    );
    handle.reload().await.unwrap();
    assert_eq!(publish_rx.recv().await.unwrap(), 2);
    assert!(
        handle.stats().await["a"].last_data_unix.is_some(),
        "valid keepalive updates published data stats"
    );

    // Valid encrypted data also traverses the real router packet path and publishes.
    let inner = ipv4::test_packet([10, 1, 0, 2], [10, 1, 0, 99], false, false);
    let TunnResult::WriteToNetwork(data) = a.encapsulate(&inner, &mut tx) else {
        panic!("expected encrypted data")
    };
    original.send_to(data, address).await.unwrap();
    assert!(timeout(Duration::from_secs(1), packet_rx.recv())
        .await
        .unwrap()
        .unwrap());
    assert!(
        publish_rx.try_recv().is_err(),
        "Packet processing does not publish a full stats map"
    );

    // Bad tag and exact replay both reach the indexed peer but must not publish.
    let TunnResult::WriteToNetwork(forged) = a.encapsulate(&[], &mut tx) else {
        panic!("expected keepalive for forgery")
    };
    let mut forged = forged.to_vec();
    *forged.last_mut().unwrap() ^= 1;
    attacker.send_to(&forged, address).await.unwrap();
    assert!(
        !timeout(Duration::from_secs(1), packet_rx.recv())
            .await
            .unwrap()
            .unwrap(),
        "bad authentication tag must be rejected"
    );
    assert!(
        publish_rx.try_recv().is_err(),
        "bad tag must not publish stats"
    );

    let TunnResult::WriteToNetwork(replay) = a.encapsulate(&[], &mut tx) else {
        panic!("expected replay packet")
    };
    let replay = replay.to_vec();
    original.send_to(&replay, address).await.unwrap();
    assert!(timeout(Duration::from_secs(1), packet_rx.recv())
        .await
        .unwrap()
        .unwrap());
    assert!(
        publish_rx.try_recv().is_err(),
        "Packet processing does not publish a full stats map"
    );
    original.send_to(&replay, address).await.unwrap();
    assert!(
        !timeout(Duration::from_secs(1), packet_rx.recv())
            .await
            .unwrap()
            .unwrap(),
        "exact replay must be rejected"
    );
    assert!(
        publish_rx.try_recv().is_err(),
        "exact replay must not publish stats"
    );
    let before = handle.stats().await;
    handle.reload().await.unwrap();
    assert_eq!(publish_rx.recv().await.unwrap(), 3);
    let after = handle.stats().await;
    assert_eq!(
        before["a"].rx_bytes, after["a"].rx_bytes,
        "Dropped traffic never increases delivered counters"
    );
    assert!(
        !Arc::ptr_eq(&before, &after),
        "Publishing replaces the snapshot, preserving old readers"
    );
    drop(handle);
}

#[tokio::test]
async fn statistics_are_sampled_once_per_second_and_shared_between_reads() {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (kernel, handle) = Kernel::initialize(socket, [25; 32], || Ok::<_, ()>(empty_snapshot()))
        .await
        .unwrap();
    let initial = handle.stats().await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(STATS_PUBLISH_COUNT.scope(
        std::cell::Cell::new(0),
        STATS_PUBLISH_OBSERVER.scope(tx, kernel.run()),
    ));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        rx.try_recv().is_err(),
        "No duplicate publication immediately after initialization"
    );
    assert!(Arc::ptr_eq(&initial, &handle.stats().await));
    assert_eq!(
        timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap(),
        1
    );
    let sample = handle.stats().await;
    assert!(!Arc::ptr_eq(&initial, &sample));
    assert!(Arc::ptr_eq(&sample, &handle.stats().await));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        rx.try_recv().is_err(),
        "No publication between one-second samples"
    );
    assert_eq!(
        timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap(),
        2
    );
    assert!(!Arc::ptr_eq(&sample, &handle.stats().await));
    drop(handle);
    assert!(matches!(task.await.unwrap(), Err(RunError::Stopped)));
}
