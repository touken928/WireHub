use super::*;

#[test]
fn shared_rate_limiter_cookie_challenge_accepts_same_source_retry() {
    let hub_secret = StaticSecret::from([201u8; 32]);
    let hub_public = PublicKey::from(&hub_secret);
    let limiter = Arc::new(RateLimiter::new(&hub_public, 0));
    let mut hub = Tunn::new(
        hub_secret,
        PublicKey::from(&StaticSecret::from([202u8; 32])),
        None,
        None,
        1,
        Some(limiter.clone()),
    );
    let mut client = Tunn::new(
        StaticSecret::from([202u8; 32]),
        hub_public,
        None,
        None,
        2,
        None,
    );
    let mut tx = vec![0; 65535];
    let mut out = vec![0; 65535];
    let TunnResult::WriteToNetwork(init) = client.encapsulate(&[], &mut tx) else {
        panic!("expected initiation")
    };
    let addr = "127.0.0.1:12345".parse::<SocketAddr>().unwrap();
    let TunnResult::WriteToNetwork(cookie) = limiter
        .verify_packet(Some(addr.ip()), init, &mut out)
        .unwrap_err()
    else {
        panic!("under-load initiation receives cookie challenge")
    };
    assert!(matches!(
        client.decapsulate(Some(addr.ip()), cookie, &mut tx),
        TunnResult::Done
    ));
    let TunnResult::WriteToNetwork(retry) = client.format_handshake_initiation(&mut tx, true)
    else {
        panic!("cookie retry initiation")
    };
    let packet = limiter
        .verify_packet(Some(addr.ip()), retry, &mut out)
        .expect("same limiter accepts valid MAC2 retry");
    assert!(matches!(packet, Packet::HandshakeInit(_)));
    assert!(matches!(
        hub.decapsulate(Some(addr.ip()), retry, &mut out),
        TunnResult::WriteToNetwork(_)
    ));
}

#[tokio::test]
async fn zero_peer_router_resets_shared_cookie_limiter_on_timer_and_reload() {
    let store = Arc::new(Store::open(":memory:").unwrap());
    store.bind_test_identity();
    let hub_private = [211u8; 32];
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    let (kernel, handle) = initialize_store_runtime(server, store, hub_private)
        .await
        .unwrap();
    tokio::spawn(kernel.run());
    assert!(
        handle.is_ready(),
        "successful UDP startup with no setup is ready"
    );
    let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let hub_public = PublicKey::from(&StaticSecret::from(hub_private));
    let mut tx = vec![0; 65535];
    let mut rx = vec![0; 65535];

    // Saturate the router-owned limiter with valid MAC1 initiations while
    // there are no configured peers; the threshold challenge proves these
    // packets reached the shared cookie domain before any peer lookup.
    let mut challenged_client = Tunn::new(
        StaticSecret::from([212u8; 32]),
        hub_public,
        None,
        None,
        1,
        None,
    );
    for i in 0..110u8 {
        let mut client = Tunn::new(
            StaticSecret::from([i.wrapping_add(1); 32]),
            hub_public,
            None,
            None,
            10 + i as u32,
            None,
        );
        if let TunnResult::WriteToNetwork(init) = client.encapsulate(&[], &mut tx) {
            sender.send_to(init, address).await.unwrap();
        }
    }
    while timeout(Duration::from_millis(30), sender.recv_from(&mut rx))
        .await
        .is_ok()
    {}
    let TunnResult::WriteToNetwork(first) = challenged_client.encapsulate(&[], &mut tx) else {
        panic!("expected initiation")
    };
    sender.send_to(first, address).await.unwrap();
    let (n, _) = timeout(Duration::from_secs(1), sender.recv_from(&mut rx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        u32::from_le_bytes(rx[..4].try_into().unwrap()),
        3,
        "shared limiter emits a cookie under load"
    );
    assert!(matches!(
        challenged_client.decapsulate(Some(address.ip()), &rx[..n], &mut tx),
        TunnResult::Done
    ));
    // Drain load challenges before waiting for the one-second reset tick.
    while timeout(Duration::from_millis(30), sender.recv_from(&mut rx))
        .await
        .is_ok()
    {}
    time::sleep(Duration::from_millis(1100)).await;

    // The same router-owned limiter must have reset despite having zero
    // peers. An unknown peer is silently ignored after verification; a
    // stale limiter would instead answer with another cookie challenge.
    let mut after_tick = Tunn::new(
        StaticSecret::from([213u8; 32]),
        hub_public,
        None,
        None,
        222,
        None,
    );
    let TunnResult::WriteToNetwork(init) = after_tick.encapsulate(&[], &mut tx) else {
        panic!("expected post-tick initiation")
    };
    sender.send_to(init, address).await.unwrap();
    assert!(
        timeout(Duration::from_millis(150), sender.recv_from(&mut rx))
            .await
            .is_err(),
        "zero-peer timer tick resets the shared limiter"
    );

    // Reload does not replace the cookie domain: a retry carrying the
    // router-issued cookie remains verified after acknowledged reload.
    handle.reload().await.unwrap();
    // Re-saturate after the timer reset so this retry must authenticate its
    // MAC2 against the original cookie domain rather than pass under load.
    for i in 0..110u8 {
        let mut client = Tunn::new(
            StaticSecret::from([i.wrapping_add(31); 32]),
            hub_public,
            None,
            None,
            300 + i as u32,
            None,
        );
        if let TunnResult::WriteToNetwork(init) = client.encapsulate(&[], &mut tx) {
            sender.send_to(init, address).await.unwrap();
        }
    }
    while timeout(Duration::from_millis(30), sender.recv_from(&mut rx))
        .await
        .is_ok()
    {}
    let TunnResult::WriteToNetwork(retry) =
        challenged_client.format_handshake_initiation(&mut tx, true)
    else {
        panic!("cookie retry initiation")
    };
    sender.send_to(retry, address).await.unwrap();
    assert!(
        timeout(Duration::from_millis(150), sender.recv_from(&mut rx))
            .await
            .is_err(),
        "reload retained the cookie limiter and accepted its same-source retry"
    );
}

#[tokio::test]
async fn only_authenticated_keepalive_can_migrate_peer_endpoint() {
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
    store
        .add_group(&Group {
            id: "b".into(),
            name: "B".into(),
            allowed_groups: vec!["a".into()],
        })
        .unwrap();
    store.set_acl("b", &["a".into()]).unwrap();
    let a_secret = StaticSecret::from([17u8; 32]);
    let b_secret = StaticSecret::from([18u8; 32]);
    for (id, secret, ip, group) in [
        ("a", &a_secret, "10.1.0.2", "a"),
        ("b", &b_secret, "10.1.0.3", "b"),
    ] {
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
    let hub_private = [19u8; 32];
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    let (kernel, handle) = initialize_store_runtime(server, store, hub_private)
        .await
        .unwrap();
    let task = tokio::spawn(kernel.run());
    let hub_public = PublicKey::from(&StaticSecret::from(hub_private));
    let original = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let migrated = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let attacker = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let b_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut a = Tunn::new(a_secret, hub_public, None, None, 51, None);
    let mut b = Tunn::new(b_secret, hub_public, None, None, 52, None);
    let mut tx = vec![0u8; 65535];
    let mut rx = vec![0u8; 65535];
    establish_client(&original, address, &mut a, &mut tx, &mut rx).await;
    establish_client(&b_socket, address, &mut b, &mut tx, &mut rx).await;

    let TunnResult::WriteToNetwork(keepalive) = a.encapsulate(&[], &mut tx) else {
        panic!("expected encrypted keepalive")
    };
    let keepalive = keepalive.to_vec();
    migrated.send_to(&keepalive, address).await.unwrap();
    time::sleep(Duration::from_millis(50)).await;
    let route_to_a = ipv4::test_packet([10, 1, 0, 3], [10, 1, 0, 2], false, false);
    let TunnResult::WriteToNetwork(wire) = b.encapsulate(&route_to_a, &mut tx) else {
        panic!("expected encrypted routed packet")
    };
    b_socket.send_to(wire, address).await.unwrap();
    let (n, _) = timeout(Duration::from_secs(3), migrated.recv_from(&mut rx))
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(
            a.decapsulate(None, &rx[..n], &mut tx),
            TunnResult::WriteToTunnelV4(_, _)
        ),
        "hub uses the new endpoint after authenticated keepalive"
    );
    assert!(
        timeout(Duration::from_millis(100), original.recv_from(&mut rx))
            .await
            .is_err(),
        "hub stopped using the old endpoint"
    );

    let TunnResult::WriteToNetwork(forged) = a.encapsulate(&[], &mut tx) else {
        panic!("expected keepalive for forgery")
    };
    let mut forged = forged.to_vec();
    *forged.last_mut().unwrap() ^= 1;
    attacker.send_to(&forged, address).await.unwrap();
    time::sleep(Duration::from_millis(50)).await;
    attacker.send_to(&keepalive, address).await.unwrap();
    time::sleep(Duration::from_millis(50)).await;
    let TunnResult::WriteToNetwork(wire) = b.encapsulate(&route_to_a, &mut tx) else {
        panic!("expected encrypted routed packet")
    };
    b_socket.send_to(wire, address).await.unwrap();
    let (n, _) = timeout(Duration::from_secs(3), migrated.recv_from(&mut rx))
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(
            a.decapsulate(None, &rx[..n], &mut tx),
            TunnResult::WriteToTunnelV4(_, _)
        ),
        "invalid and replayed packets cannot hijack the endpoint"
    );
    assert!(
        timeout(Duration::from_millis(100), attacker.recv_from(&mut rx))
            .await
            .is_err(),
        "forged/replayed sender receives no routed packet"
    );
    drop(handle);
    assert!(matches!(task.await.unwrap(), Err(RunError::Stopped)));
}

#[tokio::test]
async fn invalid_mac_initiation_shapes_do_not_reach_anonymous_parse() {
    let store = Arc::new(Store::open(":memory:").unwrap());
    store.bind_test_identity();
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = socket.local_addr().unwrap();
    let (kernel, handle) = initialize_store_runtime(socket, store, [161u8; 32])
        .await
        .unwrap();
    let task = tokio::spawn(kernel.run());
    let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let before = ANON_PARSE_COUNT.with(|count| count.load(Ordering::SeqCst));
    let mut malformed = [0u8; 148];
    malformed[..4].copy_from_slice(&1u32.to_le_bytes());
    sender.send_to(&malformed, address).await.unwrap();
    time::sleep(Duration::from_millis(100)).await;
    let parsed = ANON_PARSE_COUNT.with(|count| count.load(Ordering::SeqCst)) - before;
    assert_eq!(
        parsed, 0,
        "invalid-MAC initiation must be rejected before anonymous parsing"
    );
    drop(handle);
    assert!(matches!(task.await.unwrap(), Err(RunError::Stopped)));
}
