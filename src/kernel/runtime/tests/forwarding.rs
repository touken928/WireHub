use super::*;

#[tokio::test]
async fn boringtun_nat_tcp_udp_roundtrip_and_live_policy_revocation() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_test_store(
        dir.path().join("nat-e2e.sqlite").to_str().unwrap(),
        "192.168.44.0/24",
    );
    // Isolate the forward allowlist assertion: C's group ACL itself permits
    // access to the backend, but its group is not in the forward allowlist.
    add_groups_with_acls(
        &store,
        &[
            ("clients", &["backend"]),
            ("backend", &[]),
            ("denied", &["backend"]),
        ],
    );

    let secrets = [
        StaticSecret::from([31u8; 32]),
        StaticSecret::from([32u8; 32]),
        StaticSecret::from([33u8; 32]),
        StaticSecret::from([34u8; 32]),
    ];
    for ((id, ip, group), secret) in [
        ("a", "192.168.44.2", "clients"),
        ("b", "192.168.44.3", "backend"),
        ("c", "192.168.44.4", "denied"),
        ("d", "192.168.44.5", "backend"),
    ]
    .iter()
    .zip(secrets.iter())
    {
        add_peer_secret(&store, id, ip, group, secret);
    }
    create_forward_for_test(
        &store,
        model_forward("f", "tcp", "b", 8080, 8080, &["clients"]),
    );
    create_forward_for_test(
        &store,
        model_forward("fu", "udp", "b", 8080, 8080, &["clients"]),
    );
    create_forward_for_test(
        &store,
        model_forward("reserved", "tcp", "b", 40000, 40000, &["clients"]),
    );

    let (address, hub_public, handle, _task) = spawn_store_runtime(store.clone(), [35u8; 32]).await;
    let mut clients = Vec::with_capacity(4);
    for (i, secret) in secrets.into_iter().enumerate() {
        let mut client = TestClient::new(secret, hub_public, 60 + i as u32).await;
        client.establish(address).await;
        clients.push(client);
    }

    let mut translated_reply = None;
    let mut total_request_bytes = 0u64;
    let mut total_reply_bytes = 0u64;
    let mut requests = Vec::new();
    for (number, flags) in [(6, 0x02), (17, 0)] {
        let req = service_packet(
            number,
            [192, 168, 44, 2],
            [192, 168, 44, 1],
            12345,
            8080,
            flags,
            b"request",
        );
        total_request_bytes += req.len() as u64;
        let src_peer = store
            .peers()
            .unwrap()
            .into_iter()
            .find(|p| p.id == "a")
            .unwrap();
        assert!(store.group("clients").unwrap().is_some());
        assert!(
            ipv4::Packet::validate_slice(&req, src_peer.ipv4.parse().unwrap())
                .and_then(|p| p.rewrite(crate::kernel::packet::RewritePlan::Keep))
                .is_some(),
            "fixture must pass authenticated IPv4 validation"
        );
        clients[0].send_inner(address, &req).await;
        requests.push((number, req));
    }

    // Both requests are outstanding before either backend reply arrives.
    let mut mapped_requests = Vec::new();
    for (number, req) in &requests {
        let translated = clients[1].recv_inner().await;
        assert_eq!(&translated[12..16], &[192, 168, 44, 1]);
        assert_eq!(&translated[16..20], &[192, 168, 44, 3]);
        let snat_port = u16::from_be_bytes([translated[20], translated[21]]);
        assert_eq!(
            snat_port,
            if *number == 6 { 40001 } else { 40000 },
            "initial protocol-specific SNAT allocation"
        );
        assert_eq!(u16::from_be_bytes([translated[22], translated[23]]), 8080);
        assert_eq!(
            translated[8], 63,
            "SNAT/DNAT must not decrement TTL a second time"
        );
        assert_packet_checksums(&translated);
        assert_eq!(translated[9], *number);
        let payload_at = if *number == 6 { 40 } else { 28 };
        assert_eq!(&translated[payload_at..], &req[payload_at..]);
        mapped_requests.push((*number, snat_port));
    }
    for (number, snat_port) in mapped_requests.iter().rev() {
        let reply = service_packet(
            *number,
            [192, 168, 44, 3],
            [192, 168, 44, 1],
            8080,
            *snat_port,
            if *number == 6 { 0x12 } else { 0 },
            b"reply",
        );
        total_reply_bytes += reply.len() as u64;
        translated_reply = Some(reply.clone());
        clients[1].send_inner(address, &reply).await;
    }
    for (number, _) in requests.iter().rev() {
        let restored = clients[0].recv_inner().await;
        assert_eq!(&restored[12..16], &[192, 168, 44, 1]);
        assert_eq!(&restored[16..20], &[192, 168, 44, 2]);
        assert_eq!(u16::from_be_bytes([restored[20], restored[21]]), 8080);
        assert_eq!(u16::from_be_bytes([restored[22], restored[23]]), 12345);
        assert_eq!(restored[9], *number);
        let payload_at = if *number == 6 { 40 } else { 28 };
        assert_eq!(&restored[payload_at..], b"reply");
        assert_eq!(restored[8], 63);
        assert_packet_checksums(&restored);
    }

    // Warm direct UDP is stateful in both directions and admits only the
    // exact authenticated reverse tuple.
    let direct = service_packet(
        17,
        [192, 168, 44, 2],
        [192, 168, 44, 3],
        12345,
        9090,
        0,
        b"direct",
    );
    clients[0].send_inner(address, &direct).await;
    let delivered = clients[1].recv_inner().await;
    assert_eq!(&delivered[12..20], &direct[12..20]);
    total_request_bytes += direct.len() as u64;
    let direct_reply = service_packet(
        17,
        [192, 168, 44, 3],
        [192, 168, 44, 2],
        9090,
        12345,
        0,
        b"direct-reply",
    );
    clients[1].send_inner(address, &direct_reply).await;
    let restored = clients[0].recv_inner().await;
    assert_eq!(&restored[12..20], &direct_reply[12..20]);
    total_reply_bytes += direct_reply.len() as u64;
    for invalid in [
        service_packet(
            17,
            [192, 168, 44, 3],
            [192, 168, 44, 2],
            9091,
            12345,
            0,
            b"changed-source-port",
        ),
        service_packet(
            17,
            [192, 168, 44, 3],
            [192, 168, 44, 2],
            9090,
            12346,
            0,
            b"changed-destination-port",
        ),
    ] {
        clients[1].send_inner(address, &invalid).await;
        clients[0].assert_no_inner(address).await;
    }

    // Counters are plaintext IPv4 bytes delivered across the hub boundary:
    // ingress accounts on the source peer, egress on the destination peer.
    let snapshot = sampled_after_rx(&handle, "a", total_request_bytes).await;
    assert_eq!(
        snapshot["a"].rx_bytes, total_request_bytes,
        "A ingress includes both delivered forward requests"
    );
    assert_eq!(
        snapshot["a"].tx_bytes, total_reply_bytes,
        "A egress includes both delivered reverse replies"
    );
    assert_eq!(
        snapshot["b"].rx_bytes, total_reply_bytes,
        "B ingress includes both delivered reverse replies"
    );
    assert_eq!(
        snapshot["b"].tx_bytes, total_request_bytes,
        "B egress includes both delivered forward requests"
    );
    drop(snapshot);

    // A backend error is related traffic even without a reverse group ACL.
    let udp_quote = service_packet(
        17,
        [192, 168, 44, 1],
        [192, 168, 44, 3],
        40000,
        8080,
        0,
        b"request",
    );
    let icmp_error = icmp_error_packet(
        Ipv4Addr::new(192, 168, 44, 3),
        Ipv4Addr::new(192, 168, 44, 1),
        3,
        4,
        &udp_quote[..28],
    );
    clients[1].send_inner(address, &icmp_error).await;
    let restored = clients[0].recv_inner().await;
    assert_eq!(&restored[12..20], &[192, 168, 44, 1, 192, 168, 44, 2]);
    assert_eq!(&restored[40..48], &[192, 168, 44, 2, 192, 168, 44, 1]);
    assert_eq!(u16::from_be_bytes([restored[48], restored[49]]), 12345);
    assert_eq!(u16::from_be_bytes([restored[26], restored[27]]), 1280);
    assert_eq!(checksum(&restored[..20]), 0);
    assert_eq!(checksum(&restored[20..]), 0);
    assert_eq!(checksum(&restored[28..48]), 0);
    let wrong_peer_error = icmp_error_packet(
        Ipv4Addr::new(192, 168, 44, 5),
        Ipv4Addr::new(192, 168, 44, 1),
        3,
        4,
        &udp_quote[..28],
    );
    clients[3].send_inner(address, &wrong_peer_error).await;
    clients[0].assert_no_inner(address).await;

    // A newly added TCP service is installed only after acknowledged reload;
    // existing authorized mappings remain live and the next TCP candidate is excluded.
    create_forward_for_test(
        &store,
        model_forward("reserved-next", "tcp", "b", 40001, 40001, &["clients"]),
    );
    handle.reload().await.unwrap();
    for client in &mut clients {
        client.reset_and_establish(address).await;
    }

    // The newly configured TCP service claims the old TCP mapping's SNAT
    // port (40001), so that reply must no longer reach A. The UDP mapping
    // uses a protocol-independent port allocation (40000) and remains valid.
    let stale_tcp_reply = service_packet(
        6,
        [192, 168, 44, 3],
        [192, 168, 44, 1],
        8080,
        40001,
        0x12,
        b"reply",
    );
    clients[1].send_inner(address, &stale_tcp_reply).await;
    clients[0].assert_no_inner(address).await;
    let retained_udp_reply = service_packet(
        17,
        [192, 168, 44, 3],
        [192, 168, 44, 1],
        8080,
        40000,
        0,
        b"reply",
    );
    clients[1].send_inner(address, &retained_udp_reply).await;
    let retained_reply = clients[0].recv_inner().await;
    assert_eq!(
        &retained_reply[28..],
        b"reply",
        "non-colliding UDP mapping remains live"
    );
    for (number, flags) in [(6, 0x02), (17, 0)] {
        let request = service_packet(
            number,
            [192, 168, 44, 2],
            [192, 168, 44, 1],
            12346,
            8080,
            flags,
            b"after-reload",
        );
        clients[0].send_inner(address, &request).await;
        let translated = clients[1].recv_inner().await;
        let snat = u16::from_be_bytes([translated[20], translated[21]]);
        if number == 6 {
            assert!(
                ![40000, 40001].contains(&snat),
                "reserved TCP service ports are excluded"
            );
        } else {
            assert_eq!(
                snat, 40001,
                "UDP SNAT cursor is retained across reload and remains protocol-specific"
            );
        }
    }

    // C has a directed backend ACL, but the current forward allowlist excludes it.
    let denied = service_packet(
        17,
        [192, 168, 44, 4],
        [192, 168, 44, 1],
        2345,
        8080,
        0,
        b"denied",
    );
    clients[2].send_inner(address, &denied).await;
    clients[1]
        .assert_no_datagram(
            Duration::from_millis(200),
            "forward allowlist excludes unauthorized group",
        )
        .await;

    // D is freshly authenticated after policy reload, but spoofing B's inner
    // source is rejected before reverse NAT.
    let spoof = service_packet(
        17,
        [192, 168, 44, 3],
        [192, 168, 44, 1],
        8080,
        40000,
        0,
        b"spoof",
    );
    clients[3].send_inner(address, &spoof).await;
    clients[0]
        .assert_no_datagram(
            Duration::from_millis(200),
            "spoofed backend reply must be rejected before reverse NAT",
        )
        .await;

    // Forward allowlist revocation is acknowledged and flushes NAT state.
    for mut forward in store.forwards().unwrap() {
        forward.allowed_group_ids.remove_group("clients");
        store
            .update_forward(&mut forward, store.revision().unwrap())
            .unwrap();
    }
    handle.reload().await.unwrap();
    clients[0].reset_and_establish(address).await;
    clients[1].reset_and_establish(address).await;

    // The reload must clear established NAT mappings: a reply translated for
    // the previous flow cannot be delivered to A using its stale mapping.
    clients[1]
        .send_inner(address, translated_reply.as_ref().unwrap())
        .await;
    clients[0].assert_no_inner(address).await;
    clients[1].send_inner(address, &icmp_error).await;
    clients[0].assert_no_inner(address).await;
    let revoked_req = service_packet(
        17,
        [192, 168, 44, 2],
        [192, 168, 44, 1],
        12345,
        8080,
        0,
        b"revoked",
    );
    clients[0].send_inner(address, &revoked_req).await;
    clients[1].assert_no_inner(address).await;

    // Regrant service access, then remove the UDP forward and verify deletion.
    for mut forward in store.forwards().unwrap() {
        forward.allowed_group_ids = vec!["clients".into()].into();
        store
            .update_forward(&mut forward, store.revision().unwrap())
            .unwrap();
    }
    store.remove_forward("fu").unwrap();
    handle.reload().await.unwrap();
    clients[0].reset_and_establish(address).await;
    let removed_req = service_packet(
        17,
        [192, 168, 44, 2],
        [192, 168, 44, 1],
        12345,
        8080,
        0,
        b"removed",
    );
    clients[0].send_inner(address, &removed_req).await;
    clients[1].assert_no_inner(address).await;
}

#[tokio::test]
async fn unrelated_reload_preserves_established_forward_tcp_tunnel_and_nat_tuple() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_test_store(
        dir.path().join("cold-forward.sqlite").to_str().unwrap(),
        "10.88.0.0/24",
    );
    add_groups_with_acls(&store, &[("clients", &["backend"]), ("backend", &[])]);
    let a_secret = StaticSecret::from([81u8; 32]);
    let b_secret = StaticSecret::from([82u8; 32]);
    add_peer_secret(&store, "a", "10.88.0.2", "clients", &a_secret);
    add_peer_secret(&store, "b", "10.88.0.3", "backend", &b_secret);
    create_forward_for_test(
        &store,
        model_forward("tcp", "tcp", "b", 5353, 5353, &["clients"]),
    );

    let (address, hub_public, handle, _task) = spawn_store_runtime(store.clone(), [83u8; 32]).await;
    let mut a = TestClient::new(a_secret, hub_public, 81).await;
    let mut b = TestClient::new(b_secret, hub_public, 82).await;
    a.establish(address).await;
    b.establish(address).await;

    let request = service_packet(
        6,
        [10, 88, 0, 2],
        [10, 88, 0, 1],
        12345,
        5353,
        0x02,
        b"syn-data",
    );
    a.send_inner(address, &request).await;
    let delivered = b.recv_inner().await;
    assert_eq!(&delivered[12..16], &[10, 88, 0, 1]);
    assert_eq!(&delivered[16..20], &[10, 88, 0, 3]);
    let translated_port = u16::from_be_bytes([delivered[20], delivered[21]]);
    assert_ne!(translated_port, 12345);
    assert_eq!(u16::from_be_bytes([delivered[22], delivered[23]]), 5353);
    assert_eq!(&delivered[40..], b"syn-data");
    assert_eq!(
        delivered[8], 63,
        "forward packet TTL is decremented exactly once"
    );
    assert_packet_checksums(&delivered);

    // Complete the backend side of the established stream before reload.
    let syn_ack = service_packet(
        6,
        [10, 88, 0, 3],
        [10, 88, 0, 1],
        5353,
        translated_port,
        0x12,
        b"syn-ack",
    );
    b.send_inner(address, &syn_ack).await;
    let restored = a.recv_inner().await;
    assert_eq!(&restored[12..16], &[10, 88, 0, 1]);
    assert_eq!(&restored[16..20], &[10, 88, 0, 2]);
    assert_eq!(u16::from_be_bytes([restored[20], restored[21]]), 5353);
    assert_eq!(u16::from_be_bytes([restored[22], restored[23]]), 12345);
    assert_eq!(&restored[40..], b"syn-ack");
    assert_packet_checksums(&restored);

    // Insert an unrelated group, then reload with this connection already
    // established. Keep the exact same client tunnel objects throughout.
    store.add_group(&model_group("unrelated", &[])).unwrap();
    handle.reload().await.unwrap();

    // Same client Tunn objects, established TCP tuple, and no fresh SYN or
    // handshake across an unrelated policy reload.
    let ack = service_packet(
        6,
        [10, 88, 0, 2],
        [10, 88, 0, 1],
        12345,
        5353,
        0x10,
        b"client-data",
    );
    a.send_inner(address, &ack).await;
    let after_reload = b.recv_inner().await;
    assert_eq!(
        u16::from_be_bytes([after_reload[20], after_reload[21]]),
        translated_port
    );
    assert_eq!(&after_reload[40..], b"client-data");
    assert_packet_checksums(&after_reload);
    let backend_data = service_packet(
        6,
        [10, 88, 0, 3],
        [10, 88, 0, 1],
        5353,
        translated_port,
        0x10,
        b"backend-data",
    );
    b.send_inner(address, &backend_data).await;
    let restored = a.recv_inner().await;
    assert_eq!(&restored[12..16], &[10, 88, 0, 1]);
    assert_eq!(&restored[16..20], &[10, 88, 0, 2]);
    assert_eq!(u16::from_be_bytes([restored[20], restored[21]]), 5353);
    assert_eq!(u16::from_be_bytes([restored[22], restored[23]]), 12345);
    assert_eq!(&restored[40..], b"backend-data");
    assert_packet_checksums(&restored);
    let snapshot = sampled_after_rx(&handle, "a", (request.len() + ack.len()) as u64).await;
    assert!(snapshot["a"].rx_bytes >= (request.len() + ack.len()) as u64);
    assert!(snapshot["b"].tx_bytes >= (delivered.len() + after_reload.len()) as u64);
}
