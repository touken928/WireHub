use super::*;

#[tokio::test]
async fn boringtun_nat_tcp_udp_roundtrip_and_live_policy_revocation() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path().join("nat-e2e.sqlite").to_str().unwrap()).unwrap());
    store.bind_test_identity();
    store
        .setup("192.168.44.0/24", "hub.example:51820", 25)
        .unwrap();
    for g in [
        Group {
            id: "clients".into(),
            name: "clients".into(),
            allowed_groups: vec!["backend".into()],
        },
        Group {
            id: "backend".into(),
            name: "backend".into(),
            allowed_groups: vec![],
        },
        Group {
            id: "denied".into(),
            name: "denied".into(),
            allowed_groups: vec![],
        },
    ] {
        store.add_group(&g).unwrap();
    }
    store.set_acl("clients", &["backend".into()]).unwrap();
    // Isolate the forward allowlist assertion: C's group ACL itself permits
    // access to the backend, but its group is not in the forward allowlist.
    store.set_acl("denied", &["backend".into()]).unwrap();
    let secrets = [
        StaticSecret::from([31u8; 32]),
        StaticSecret::from([32u8; 32]),
        StaticSecret::from([33u8; 32]),
        StaticSecret::from([34u8; 32]),
    ];
    let specs = [
        ("a", "192.168.44.2", "clients"),
        ("b", "192.168.44.3", "backend"),
        ("c", "192.168.44.4", "denied"),
        ("d", "192.168.44.5", "backend"),
    ];
    for ((id, ip, group), secret) in specs.iter().zip(secrets.iter()) {
        store
            .add_peer(&Peer {
                id: (*id).into(),
                name: (*id).into(),
                public_key: base64::engine::general_purpose::STANDARD
                    .encode(PublicKey::from(secret).as_bytes()),
                ipv4: (*ip).into(),
                group_id: (*group).into(),
                enabled: true,
                received_bytes: 0,
                sent_bytes: 0,
                last_handshake_unix: None,
            })
            .unwrap();
    }
    create_forward_for_test(
        &store,
        Forward {
            id: "f".into(),
            name: "service".into(),
            protocol: "tcp".into(),
            target_peer_id: "b".into(),
            listen_port: 8080,
            target_port: 8080,
            allowed_group_ids: vec!["clients".into()].into(),
        },
    );
    create_forward_for_test(
        &store,
        Forward {
            id: "fu".into(),
            name: "udp service".into(),
            protocol: "udp".into(),
            target_peer_id: "b".into(),
            listen_port: 8080,
            target_port: 8080,
            allowed_group_ids: vec!["clients".into()].into(),
        },
    );
    create_forward_for_test(
        &store,
        Forward {
            id: "reserved".into(),
            name: "reserved tcp service".into(),
            protocol: "tcp".into(),
            target_peer_id: "b".into(),
            listen_port: 40000,
            target_port: 40000,
            allowed_group_ids: vec!["clients".into()].into(),
        },
    );
    let hub_private = [35u8; 32];
    let hub_public = PublicKey::from(&StaticSecret::from(hub_private));
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    let (kernel, handle) = initialize_store_runtime(server, store.clone(), hub_private)
        .await
        .unwrap();
    tokio::spawn(kernel.run());
    let sockets = [
        UdpSocket::bind("127.0.0.1:0").await.unwrap(),
        UdpSocket::bind("127.0.0.1:0").await.unwrap(),
        UdpSocket::bind("127.0.0.1:0").await.unwrap(),
        UdpSocket::bind("127.0.0.1:0").await.unwrap(),
    ];
    let mut clients: Vec<Tunn> = secrets
        .into_iter()
        .enumerate()
        .map(|(i, s)| Tunn::new(s, hub_public, None, None, 60 + i as u32, None))
        .collect();
    let mut tx = vec![0; 65535];
    let mut rx = vec![0; 65535];
    for i in 0..4 {
        establish_client(&sockets[i], address, &mut clients[i], &mut tx, &mut rx).await;
    }

    let mut translated_reply = None;
    let mut total_request_bytes = 0u64;
    let mut total_reply_bytes = 0u64;
    let mut requests = Vec::new();
    for (_proto, number, flags) in [("tcp", 6, 0x02), ("udp", 17, 0)] {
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
            ipv4::validate(&req, src_peer.ipv4.parse().unwrap())
                .and_then(|p| p.rewrite(crate::kernel::packet::RewritePlan::Keep))
                .is_some(),
            "fixture must pass authenticated IPv4 validation"
        );
        send_inner(&sockets[0], address, &mut clients[0], &req, &mut tx).await;
        requests.push((number, req));
    }
    // Both requests are outstanding before either backend reply arrives.
    let mut mapped_requests = Vec::new();
    for (number, req) in &requests {
        let translated = recv_inner(&sockets[1], &mut clients[1], &mut rx, &mut tx).await;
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
        send_inner(&sockets[1], address, &mut clients[1], &reply, &mut tx).await;
    }
    for (number, _) in requests.iter().rev() {
        let restored = recv_inner(&sockets[0], &mut clients[0], &mut rx, &mut tx).await;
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
    send_inner(&sockets[0], address, &mut clients[0], &direct, &mut tx).await;
    let delivered = recv_inner(&sockets[1], &mut clients[1], &mut rx, &mut tx).await;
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
    send_inner(
        &sockets[1],
        address,
        &mut clients[1],
        &direct_reply,
        &mut tx,
    )
    .await;
    let restored = recv_inner(&sockets[0], &mut clients[0], &mut rx, &mut tx).await;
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
        send_inner(&sockets[1], address, &mut clients[1], &invalid, &mut tx).await;
        assert_no_inner(&sockets[0], address, &mut clients[0], &mut rx, &mut tx).await;
    }
    // Counters are plaintext IPv4 bytes delivered across the hub boundary:
    // ingress accounts on the source peer, egress on the destination peer.
    let snapshot = sampled_after_rx(&handle, "a", total_request_bytes).await;
    let a_rx = snapshot["a"].rx_bytes;
    let a_tx = snapshot["a"].tx_bytes;
    let b_rx = snapshot["b"].rx_bytes;
    let b_tx = snapshot["b"].tx_bytes;
    assert_eq!(
        a_rx, total_request_bytes,
        "A ingress includes both delivered forward requests"
    );
    assert_eq!(
        a_tx, total_reply_bytes,
        "A egress includes both delivered reverse replies"
    );
    assert_eq!(
        b_rx, total_reply_bytes,
        "B ingress includes both delivered reverse replies"
    );
    assert_eq!(
        b_tx, total_request_bytes,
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
    let icmp_error = ipv4::test_icmp_error(
        Ipv4Addr::new(192, 168, 44, 3),
        Ipv4Addr::new(192, 168, 44, 1),
        3,
        4,
        &udp_quote[..28],
    );
    send_inner(&sockets[1], address, &mut clients[1], &icmp_error, &mut tx).await;
    let restored = recv_inner(&sockets[0], &mut clients[0], &mut rx, &mut tx).await;
    assert_eq!(&restored[12..20], &[192, 168, 44, 1, 192, 168, 44, 2]);
    assert_eq!(&restored[40..48], &[192, 168, 44, 2, 192, 168, 44, 1]);
    assert_eq!(u16::from_be_bytes([restored[48], restored[49]]), 12345);
    assert_eq!(u16::from_be_bytes([restored[26], restored[27]]), 1280);
    assert_eq!(checksum(&restored[..20]), 0);
    assert_eq!(checksum(&restored[20..]), 0);
    assert_eq!(checksum(&restored[28..48]), 0);
    let wrong_peer_error = ipv4::test_icmp_error(
        Ipv4Addr::new(192, 168, 44, 5),
        Ipv4Addr::new(192, 168, 44, 1),
        3,
        4,
        &udp_quote[..28],
    );
    send_inner(
        &sockets[3],
        address,
        &mut clients[3],
        &wrong_peer_error,
        &mut tx,
    )
    .await;
    assert_no_inner(&sockets[0], address, &mut clients[0], &mut rx, &mut tx).await;

    // A newly added TCP service is installed only after acknowledged reload;
    // existing authorized mappings remain live and the next TCP candidate is excluded.
    create_forward_for_test(
        &store,
        Forward {
            id: "reserved-next".into(),
            name: "next reserved tcp service".into(),
            protocol: "tcp".into(),
            target_peer_id: "b".into(),
            listen_port: 40001,
            target_port: 40001,
            allowed_group_ids: vec!["clients".into()].into(),
        },
    );
    handle.reload().await.unwrap();
    clients[0] = Tunn::new(
        StaticSecret::from([31u8; 32]),
        hub_public,
        None,
        None,
        60,
        None,
    );
    clients[1] = Tunn::new(
        StaticSecret::from([32u8; 32]),
        hub_public,
        None,
        None,
        61,
        None,
    );
    establish_client(&sockets[0], address, &mut clients[0], &mut tx, &mut rx).await;
    establish_client(&sockets[1], address, &mut clients[1], &mut tx, &mut rx).await;
    clients[2] = Tunn::new(
        StaticSecret::from([33u8; 32]),
        hub_public,
        None,
        None,
        62,
        None,
    );
    clients[3] = Tunn::new(
        StaticSecret::from([34u8; 32]),
        hub_public,
        None,
        None,
        63,
        None,
    );
    establish_client(&sockets[2], address, &mut clients[2], &mut tx, &mut rx).await;
    establish_client(&sockets[3], address, &mut clients[3], &mut tx, &mut rx).await;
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
    send_inner(
        &sockets[1],
        address,
        &mut clients[1],
        &stale_tcp_reply,
        &mut tx,
    )
    .await;
    assert_no_inner(&sockets[0], address, &mut clients[0], &mut rx, &mut tx).await;
    let retained_udp_reply = service_packet(
        17,
        [192, 168, 44, 3],
        [192, 168, 44, 1],
        8080,
        40000,
        0,
        b"reply",
    );
    send_inner(
        &sockets[1],
        address,
        &mut clients[1],
        &retained_udp_reply,
        &mut tx,
    )
    .await;
    let retained_reply = recv_inner(&sockets[0], &mut clients[0], &mut rx, &mut tx).await;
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
        send_inner(&sockets[0], address, &mut clients[0], &request, &mut tx).await;
        let translated = recv_inner(&sockets[1], &mut clients[1], &mut rx, &mut tx).await;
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
    send_inner(&sockets[2], address, &mut clients[2], &denied, &mut tx).await;
    assert!(
        timeout(Duration::from_millis(200), sockets[1].recv_from(&mut rx))
            .await
            .is_err()
    );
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
    send_inner(&sockets[3], address, &mut clients[3], &spoof, &mut tx).await;
    assert!(
        timeout(Duration::from_millis(200), sockets[0].recv_from(&mut rx))
            .await
            .is_err()
    );

    // Forward allowlist revocation is acknowledged and flushes NAT state.
    for mut forward in store.forwards().unwrap() {
        forward.allowed_group_ids.remove_group("clients");
        store
            .update_forward(&mut forward, store.revision().unwrap())
            .unwrap();
    }
    handle.reload().await.unwrap();
    clients[0] = Tunn::new(
        StaticSecret::from([31u8; 32]),
        hub_public,
        None,
        None,
        60,
        None,
    );
    clients[1] = Tunn::new(
        StaticSecret::from([32u8; 32]),
        hub_public,
        None,
        None,
        61,
        None,
    );
    establish_client(&sockets[0], address, &mut clients[0], &mut tx, &mut rx).await;
    establish_client(&sockets[1], address, &mut clients[1], &mut tx, &mut rx).await;
    // The reload must clear established NAT mappings: a reply translated for
    // the previous flow cannot be delivered to A using its stale mapping.
    send_inner(
        &sockets[1],
        address,
        &mut clients[1],
        translated_reply.as_ref().unwrap(),
        &mut tx,
    )
    .await;
    assert_no_inner(&sockets[0], address, &mut clients[0], &mut rx, &mut tx).await;
    send_inner(&sockets[1], address, &mut clients[1], &icmp_error, &mut tx).await;
    assert_no_inner(&sockets[0], address, &mut clients[0], &mut rx, &mut tx).await;
    send_inner(
        &sockets[0],
        address,
        &mut clients[0],
        &service_packet(
            17,
            [192, 168, 44, 2],
            [192, 168, 44, 1],
            12345,
            8080,
            0,
            b"revoked",
        ),
        &mut tx,
    )
    .await;
    assert_no_inner(&sockets[1], address, &mut clients[1], &mut rx, &mut tx).await;
    // Regrant service access, then remove the UDP forward and verify deletion.
    for mut forward in store.forwards().unwrap() {
        forward.allowed_group_ids = vec!["clients".into()].into();
        store
            .update_forward(&mut forward, store.revision().unwrap())
            .unwrap();
    }
    store.remove_forward("fu").unwrap();
    handle.reload().await.unwrap();
    clients[0] = Tunn::new(
        StaticSecret::from([31u8; 32]),
        hub_public,
        None,
        None,
        60,
        None,
    );
    establish_client(&sockets[0], address, &mut clients[0], &mut tx, &mut rx).await;
    send_inner(
        &sockets[0],
        address,
        &mut clients[0],
        &service_packet(
            17,
            [192, 168, 44, 2],
            [192, 168, 44, 1],
            12345,
            8080,
            0,
            b"removed",
        ),
        &mut tx,
    )
    .await;
    assert_no_inner(&sockets[1], address, &mut clients[1], &mut rx, &mut tx).await;
}

#[tokio::test]
async fn unrelated_reload_preserves_established_forward_tcp_tunnel_and_nat_tuple() {
    let dir = tempfile::tempdir().unwrap();
    let store =
        Arc::new(Store::open(dir.path().join("cold-forward.sqlite").to_str().unwrap()).unwrap());
    store.bind_test_identity();
    store
        .setup("10.88.0.0/24", "hub.example:51820", 25)
        .unwrap();
    store
        .add_group(&Group {
            id: "clients".into(),
            name: "clients".into(),
            allowed_groups: vec!["backend".into()],
        })
        .unwrap();
    store
        .add_group(&Group {
            id: "backend".into(),
            name: "backend".into(),
            allowed_groups: vec![],
        })
        .unwrap();
    store.set_acl("clients", &["backend".into()]).unwrap();
    let a_secret = StaticSecret::from([81u8; 32]);
    let b_secret = StaticSecret::from([82u8; 32]);
    for (id, secret, ip, group) in [
        ("a", &a_secret, "10.88.0.2", "clients"),
        ("b", &b_secret, "10.88.0.3", "backend"),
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
    create_forward_for_test(
        &store,
        Forward {
            id: "tcp".into(),
            name: "tcp service".into(),
            protocol: "tcp".into(),
            target_peer_id: "b".into(),
            listen_port: 5353,
            target_port: 5353,
            allowed_group_ids: vec!["clients".into()].into(),
        },
    );
    let hub_private = [83u8; 32];
    let hub_public = PublicKey::from(&StaticSecret::from(hub_private));
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    let (kernel, handle) = initialize_store_runtime(server, store.clone(), hub_private)
        .await
        .unwrap();
    tokio::spawn(kernel.run());
    let a_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let b_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut a = Tunn::new(a_secret.clone(), hub_public, None, None, 81, None);
    let mut b = Tunn::new(b_secret.clone(), hub_public, None, None, 82, None);
    let mut tx = vec![0; 65535];
    let mut rx = vec![0; 65535];
    establish_client(&a_socket, address, &mut a, &mut tx, &mut rx).await;
    establish_client(&b_socket, address, &mut b, &mut tx, &mut rx).await;

    let request = service_packet(
        6,
        [10, 88, 0, 2],
        [10, 88, 0, 1],
        12345,
        5353,
        0x02,
        b"syn-data",
    );
    send_inner(&a_socket, address, &mut a, &request, &mut tx).await;
    let delivered = recv_inner(&b_socket, &mut b, &mut rx, &mut tx).await;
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
    send_inner(&b_socket, address, &mut b, &syn_ack, &mut tx).await;
    let restored = recv_inner(&a_socket, &mut a, &mut rx, &mut tx).await;
    assert_eq!(&restored[12..16], &[10, 88, 0, 1]);
    assert_eq!(&restored[16..20], &[10, 88, 0, 2]);
    assert_eq!(u16::from_be_bytes([restored[20], restored[21]]), 5353);
    assert_eq!(u16::from_be_bytes([restored[22], restored[23]]), 12345);
    assert_eq!(&restored[40..], b"syn-ack");
    assert_packet_checksums(&restored);

    // Insert an unrelated group, then reload with this connection already
    // established. Keep the exact same client tunnel objects throughout.
    store
        .add_group(&Group {
            id: "unrelated".into(),
            name: "unrelated".into(),
            allowed_groups: vec![],
        })
        .unwrap();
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
    send_inner(&a_socket, address, &mut a, &ack, &mut tx).await;
    let after_reload = recv_inner(&b_socket, &mut b, &mut rx, &mut tx).await;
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
    send_inner(&b_socket, address, &mut b, &backend_data, &mut tx).await;
    let restored = recv_inner(&a_socket, &mut a, &mut rx, &mut tx).await;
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
