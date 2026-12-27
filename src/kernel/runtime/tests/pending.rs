use super::*;

fn queue_peers(first_key: u8) -> [crate::kernel::PeerIdentity; 2] {
    [("a", 2, first_key), ("b", 3, first_key + 1)].map(|(id, host, key)| {
        crate::kernel::PeerIdentity {
            id: id.into(),
            psk: None,
            key: [key; 32],
            ip: Ipv4Addr::new(10, 77, 0, host),
        }
    })
}

async fn setup_cold_forward(
    db_name: &str,
    secret_base: u8,
) -> (
    tempfile::TempDir,
    Arc<Store>,
    SocketAddr,
    KernelHandle,
    mpsc::UnboundedReceiver<QueueObservation>,
    TestClient,
    TestClient,
) {
    let dir = tempfile::tempdir().unwrap();
    let store = open_test_store(dir.path().join(db_name).to_str().unwrap(), "10.88.0.0/24");
    add_groups_with_acls(&store, &[("clients", &["backend"]), ("backend", &[])]);
    let a_secret = StaticSecret::from([secret_base; 32]);
    let b_secret = StaticSecret::from([secret_base + 1; 32]);
    add_peer_secret(&store, "a", "10.88.0.2", "clients", &a_secret);
    add_peer_secret(&store, "b", "10.88.0.3", "backend", &b_secret);
    create_forward_for_test(
        &store,
        model_forward("tcp", "tcp", "b", 5353, 5353, &["clients"]),
    );

    let hub_private = [secret_base + 2; 32];
    let hub_public = PublicKey::from(&StaticSecret::from(hub_private));
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    let (queue_observer, observations) = mpsc::unbounded_channel();
    let (kernel, handle) = initialize_store_runtime(server, store.clone(), hub_private)
        .await
        .unwrap();
    tokio::spawn(QUEUE_OBSERVER.scope(queue_observer, kernel.run()));

    let mut a = TestClient::new(a_secret, hub_public, secret_base as u32).await;
    let b = TestClient::new(b_secret, hub_public, (secret_base + 1) as u32).await;
    a.establish(address).await;
    (dir, store, address, handle, observations, a, b)
}

#[tokio::test]
async fn pending_drain_caps_retries_and_rotates_fairly_across_batches() {
    let [a, b] = queue_peers(1);
    let mut dataplane = DataPlane::default();
    dataplane.insert_test_peer(a.clone());
    dataplane.insert_test_peer(b.clone());
    let mut wireguard = wireguard::WireGuard::new([3; 32]);
    wireguard.install(vec![a, b]).unwrap();
    let mut state = RuntimeState {
        wireguard,
        dataplane,
        stats: HashMap::new(),
    };
    let now = Instant::now();
    let authenticated = state.dataplane.authenticated_peer("a").unwrap();
    for packet_id in 0..40u16 {
        let raw = udp_packet_with_id([10, 77, 0, 2], [10, 77, 0, 3], packet_id);
        let prepared = state
            .dataplane
            .route_slice(&authenticated, &raw, now)
            .unwrap();
        state
            .dataplane
            .finish(prepared, crate::kernel::EgressOutcome::NotReady, now);
    }
    assert_eq!(state.dataplane.pending_len(), 40);

    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut out = vec![0u8; 65535];
    let (observer, mut observations) = mpsc::unbounded_channel();
    DRAIN_RETRY_OBSERVER
        .scope(observer, async {
            assert_eq!(
                drain_pending(&socket, &mut state, &mut out, Some("a")).await,
                0,
                "an authenticated event for an unrelated target must not retry packets"
            );
            assert!(observations.try_recv().is_err());

            assert_eq!(
                drain_pending(&socket, &mut state, &mut out, Some("b")).await,
                MAX_PENDING_DRAIN_DELIVERIES
            );
            let first = (0..MAX_PENDING_DRAIN_DELIVERIES)
                .map(|_| {
                    let observation = observations.try_recv().unwrap();
                    assert_eq!(observation.target_id, "b");
                    observation.packet_id
                })
                .collect::<Vec<_>>();
            assert_eq!(first, (0..32).collect::<Vec<_>>());
            assert_eq!(state.dataplane.pending_len(), 40);

            // The timer's unfiltered fallback visits the rotated queue, then the
            // remaining tail; together it reaches every still-pending packet.
            assert_eq!(
                drain_pending(&socket, &mut state, &mut out, None).await,
                MAX_PENDING_DRAIN_DELIVERIES
            );
            let second = (0..MAX_PENDING_DRAIN_DELIVERIES)
                .map(|_| {
                    let observation = observations.try_recv().unwrap();
                    assert_eq!(observation.target_id, "b");
                    observation.packet_id
                })
                .collect::<Vec<_>>();
            assert_eq!(second[..8], (32..40).collect::<Vec<_>>());
            assert_eq!(
                drain_pending(&socket, &mut state, &mut out, None).await,
                MAX_PENDING_DRAIN_DELIVERIES
            );
            let third = (0..MAX_PENDING_DRAIN_DELIVERIES)
                .map(|_| {
                    let observation = observations.try_recv().unwrap();
                    assert_eq!(observation.target_id, "b");
                    observation.packet_id
                })
                .collect::<Vec<_>>();
            let mut covered = second;
            covered.extend(third);
            covered.sort_unstable();
            covered.dedup();
            assert_eq!(covered, (0..40).collect::<Vec<_>>());
            assert_eq!(state.dataplane.pending_len(), 40);
            assert!(observations.try_recv().is_err());
        })
        .await;
}

#[tokio::test]
async fn pending_retry_interval_drains_backlog_before_pending_ttl_without_auth_events() {
    let [a, b] = queue_peers(11);
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (mut kernel, handle) =
        Kernel::initialize(socket, [13; 32], || Ok::<_, ()>(empty_snapshot()))
            .await
            .unwrap();
    kernel.state.dataplane.insert_test_peer(a);
    kernel.state.dataplane.insert_test_peer(b);
    let authenticated = kernel.state.dataplane.authenticated_peer("a").unwrap();
    let queued_at = Instant::now();
    for packet_id in 0..256u16 {
        let raw = udp_packet_with_id([10, 77, 0, 2], [10, 77, 0, 3], packet_id);
        let prepared = kernel
            .state
            .dataplane
            .route_slice(&authenticated, &raw, queued_at)
            .unwrap();
        kernel
            .state
            .dataplane
            .finish(prepared, crate::kernel::EgressOutcome::NotReady, queued_at);
    }
    assert_eq!(kernel.state.dataplane.pending_len(), 256);

    let (retry_tx, mut retries) = mpsc::unbounded_channel();
    let (batch_tx, mut batches) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        DRAIN_RETRY_OBSERVER
            .scope(
                retry_tx,
                DRAIN_BATCH_OBSERVER.scope(
                    batch_tx,
                    DRAIN_EGRESS_OVERRIDE
                        .scope(crate::kernel::EgressOutcome::Delivered, kernel.run()),
                ),
            )
            .await
    });

    // No further authenticated packets are sent. Production's independent
    // 100 ms interval must drain eight bounded batches well before the 3 s TTL.
    let mut packet_ids = Vec::with_capacity(256);
    let started = Instant::now();
    timeout(Duration::from_millis(2500), async {
        loop {
            let batch = batches.recv().await.expect("runtime stopped before retry");
            assert_eq!(batch.prepared, MAX_PENDING_DRAIN_DELIVERIES);
            for _ in 0..batch.prepared {
                let observation = retries.recv().await.expect("missing retry observation");
                assert_eq!(observation.target_id, "b");
                packet_ids.push(observation.packet_id);
            }
            if batch.pending == 0 {
                break;
            }
        }
    })
    .await
    .expect("periodic pending retries exceeded the original TTL");
    assert!(started.elapsed() < Duration::from_secs(3));
    packet_ids.sort_unstable();
    assert_eq!(packet_ids, (0..256).collect::<Vec<_>>());
    assert!(retries.try_recv().is_err());
    task.abort();
    drop(handle);
}

#[tokio::test]
async fn cold_forward_two_syns_deliver_after_handshake_with_exact_reverse_mappings() {
    let (_dir, store, address, handle, mut observations, mut a, mut b) =
        setup_cold_forward("cold-two-syns.sqlite", 91).await;

    let requests = [
        service_packet(
            6,
            [10, 88, 0, 2],
            [10, 88, 0, 1],
            12345,
            5353,
            0x02,
            b"first-cold-syn",
        ),
        service_packet(
            6,
            [10, 88, 0, 2],
            [10, 88, 0, 1],
            12346,
            5353,
            0x02,
            b"second-cold-syn",
        ),
    ];
    for request in &requests {
        a.send_inner(address, request).await;
    }

    // Observe the actual application queue after each enqueue, not merely
    // the sender's UDP write or a later reload acknowledgement. This is the
    // barrier proving both SYNs are pending before policy is mutated.
    for expected_count in 1..=2 {
        let observed = timeout(Duration::from_secs(2), observations.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(observed.queued.len(), expected_count);
        assert_eq!(
            observed
                .queued
                .iter()
                .map(
                    |(source, target, forward, src, dst, target_ip, port, proto)| (
                        source.as_str(),
                        target.as_str(),
                        forward.as_deref(),
                        *src,
                        *dst,
                        *target_ip,
                        *port,
                        *proto
                    )
                )
                .collect::<Vec<_>>(),
            requests[..expected_count]
                .iter()
                .map(|request| (
                    "a",
                    "b",
                    Some("tcp"),
                    Ipv4Addr::new(10, 88, 0, 2),
                    Ipv4Addr::new(10, 88, 0, 1),
                    Ipv4Addr::new(10, 88, 0, 3),
                    u16::from_be_bytes([request[20], request[21]]),
                    6
                ))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            observed.queued_bytes,
            requests[..expected_count]
                .iter()
                .map(|request| request.len())
                .sum::<usize>()
        );
        assert_eq!(observed.flow_counts, (0, 0));
        assert_eq!(observed.source_counters, (0, 0));
    }
    let before_auth = handle.stats().await;
    assert_eq!(
        before_auth["a"].rx_bytes, 0,
        "cold forwarded SYNs are not committed before backend authentication"
    );
    assert_eq!(
        before_auth["b"].tx_bytes, 0,
        "no plaintext or byte accounting reaches an unauthenticated backend"
    );
    drop(before_auth);

    // Change unrelated persisted policy and apply it while both SYNs are
    // application-owned in the cold-target queue. Keep the tunnels intact.
    store.add_group(&model_group("unrelated", &[])).unwrap();
    handle.reload().await.unwrap();

    b.establish(address).await;
    // An authenticated encrypted keepalive exercises the real UDP path and
    // makes the target's post-handshake readiness explicit.
    b.send_keepalive(address).await;

    let mut mapped = Vec::new();
    for request in &requests {
        // The router may need to initiate its own session to B while
        // draining the pending packets. Complete that real peer-to-peer
        // WireGuard handshake response instead of treating it as app data.
        let delivered = b.recv_inner_completing_handshake(address).await;
        assert_eq!(&delivered[12..16], &[10, 88, 0, 1]);
        assert_eq!(&delivered[16..20], &[10, 88, 0, 3]);
        assert_eq!(u16::from_be_bytes([delivered[22], delivered[23]]), 5353);
        assert_eq!(delivered[8], 63, "SNAT/DNAT decrements TTL exactly once");
        assert_eq!(
            &delivered[40..],
            &request[40..],
            "each queued SYN payload is delivered unchanged"
        );
        assert_packet_checksums(&delivered);
        mapped.push((u16::from_be_bytes([delivered[20], delivered[21]]), request));
    }
    assert_ne!(
        mapped[0].0, mapped[1].0,
        "independent source tuples receive distinct SNAT ports"
    );
    assert_eq!(
        sampled_after_rx(&handle, "a", (requests[0].len() + requests[1].len()) as u64).await["a"]
            .rx_bytes,
        (requests[0].len() + requests[1].len()) as u64,
        "source accounting occurs only on actual delivery"
    );

    let mut replies = Vec::new();
    for (snat_port, request) in &mapped {
        let original_port = u16::from_be_bytes([request[20], request[21]]);
        let reply = service_packet(
            6,
            [10, 88, 0, 3],
            [10, 88, 0, 1],
            5353,
            *snat_port,
            0x12,
            b"syn-ack",
        );
        b.send_inner(address, &reply).await;
        let restored = a.recv_inner().await;
        assert_eq!(&restored[12..16], &[10, 88, 0, 1]);
        assert_eq!(&restored[16..20], &[10, 88, 0, 2]);
        assert_eq!(u16::from_be_bytes([restored[20], restored[21]]), 5353);
        assert_eq!(
            u16::from_be_bytes([restored[22], restored[23]]),
            original_port,
            "reverse mapping restores this SYN's exact original source port"
        );
        assert_eq!(&restored[40..], b"syn-ack");
        assert_packet_checksums(&restored);
        replies.push(reply);
    }
    b.assert_no_inner(address).await;
    let snapshot =
        sampled_after_rx(&handle, "b", (replies[0].len() + replies[1].len()) as u64).await;
    assert_eq!(
        snapshot["a"].rx_bytes,
        (requests[0].len() + requests[1].len()) as u64
    );
    assert_eq!(
        snapshot["b"].tx_bytes,
        (requests[0].len() + requests[1].len()) as u64
    );
    assert_eq!(
        snapshot["a"].tx_bytes,
        (replies[0].len() + replies[1].len()) as u64
    );
    assert_eq!(
        snapshot["b"].rx_bytes,
        (replies[0].len() + replies[1].len()) as u64
    );
}

#[tokio::test]
async fn cold_forward_deletion_ack_prevents_late_handshake_delivery() {
    let (_dir, store, address, handle, mut observations, mut a, mut b) =
        setup_cold_forward("cold-forward-delete.sqlite", 101).await;

    let queued_syn = service_packet(
        6,
        [10, 88, 0, 2],
        [10, 88, 0, 1],
        12345,
        5353,
        0x02,
        b"must-not-arrive",
    );
    a.send_inner(address, &queued_syn).await;
    let observed = timeout(Duration::from_secs(2), observations.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        observed.queued,
        vec![(
            "a".into(),
            "b".into(),
            Some("tcp".into()),
            Ipv4Addr::new(10, 88, 0, 2),
            Ipv4Addr::new(10, 88, 0, 1),
            Ipv4Addr::new(10, 88, 0, 3),
            12345,
            6
        )]
    );
    assert_eq!(observed.queued_bytes, queued_syn.len());
    assert_eq!(observed.flow_counts, (0, 0));
    assert_eq!(observed.source_counters, (0, 0));
    assert_eq!(
        handle.stats().await["a"].rx_bytes,
        0,
        "cold forwarded SYN is not committed before backend authentication"
    );

    // Remove the actual persisted forward and wait for the router to publish
    // the new snapshot before B completes its first handshake.
    store.remove_forward("tcp").unwrap();
    handle.reload().await.unwrap();

    b.establish(address).await;
    b.send_keepalive(address).await;
    b.assert_no_inner(address).await;
    assert_eq!(
        handle.stats().await["a"].rx_bytes,
        0,
        "acknowledged forward deletion discards the queued SYN without source accounting"
    );

    // The backend remains live and the directed ACL still authorizes direct
    // peer traffic after the forward-only policy change.
    let direct_syn = service_packet(
        6,
        [10, 88, 0, 2],
        [10, 88, 0, 3],
        23456,
        5353,
        0x02,
        b"direct-syn",
    );
    a.send_inner(address, &direct_syn).await;
    let delivered = b.recv_inner().await;
    assert_eq!(&delivered[12..16], &[10, 88, 0, 2]);
    assert_eq!(&delivered[16..20], &[10, 88, 0, 3]);
    assert_eq!(u16::from_be_bytes([delivered[20], delivered[21]]), 23456);
    assert_eq!(u16::from_be_bytes([delivered[22], delivered[23]]), 5353);
    assert_eq!(&delivered[40..], b"direct-syn");
    assert_packet_checksums(&delivered);

    let direct_reply = service_packet(
        6,
        [10, 88, 0, 3],
        [10, 88, 0, 2],
        5353,
        23456,
        0x12,
        b"direct-syn-ack",
    );
    b.send_inner(address, &direct_reply).await;
    let restored = a.recv_inner().await;
    assert_eq!(&restored[12..16], &[10, 88, 0, 3]);
    assert_eq!(&restored[16..20], &[10, 88, 0, 2]);
    assert_eq!(u16::from_be_bytes([restored[20], restored[21]]), 5353);
    assert_eq!(u16::from_be_bytes([restored[22], restored[23]]), 23456);
    assert_eq!(&restored[40..], b"direct-syn-ack");
    assert_packet_checksums(&restored);
}
