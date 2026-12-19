use super::*;

#[tokio::test]
async fn unrelated_reload_preserves_established_client_tunnels_and_direct_udp_flow() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path().join("retain.sqlite").to_str().unwrap()).unwrap());
    store.bind_test_identity();
    store
        .setup("10.91.0.0/24", "hub.example:51820", 25)
        .unwrap();
    store
        .add_group(&Group {
            id: "a".into(),
            name: "A".into(),
            allowed_groups: vec!["b".into()],
        })
        .unwrap();
    store
        .add_group(&Group {
            id: "b".into(),
            name: "B".into(),
            allowed_groups: vec![],
        })
        .unwrap();
    store.set_acl("a", &["b".into()]).unwrap();
    let a_secret = StaticSecret::from([171u8; 32]);
    let b_secret = StaticSecret::from([172u8; 32]);
    for (id, secret, ip, group) in [
        ("a", &a_secret, "10.91.0.2", "a"),
        ("b", &b_secret, "10.91.0.3", "b"),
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
    let hub_private = [173u8; 32];
    let hub_public = PublicKey::from(&StaticSecret::from(hub_private));
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    let (mut pause, started, release) = pause_first_reload();
    let source = store.clone();
    let (kernel, handle) = Kernel::initialize(server, hub_private, move || {
        pause();
        source.runtime_snapshot()
    })
    .await
    .unwrap();
    tokio::spawn(kernel.run());
    let a_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let b_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut a = Tunn::new(a_secret, hub_public, None, None, 71, None);
    let mut b = Tunn::new(b_secret, hub_public, None, None, 72, None);
    let mut tx = vec![0; 65535];
    let mut rx = vec![0; 65535];
    establish_client(&a_socket, address, &mut a, &mut tx, &mut rx).await;
    establish_client(&b_socket, address, &mut b, &mut tx, &mut rx).await;
    let request = service_packet(
        17,
        [10, 91, 0, 2],
        [10, 91, 0, 3],
        12000,
        9000,
        0,
        b"before-reload",
    );
    send_inner(&a_socket, address, &mut a, &request, &mut tx).await;
    assert_eq!(
        &recv_inner(&b_socket, &mut b, &mut rx, &mut tx).await[28..],
        b"before-reload"
    );
    store
        .add_group(&Group {
            id: "unrelated".into(),
            name: "unrelated".into(),
            allowed_groups: vec![],
        })
        .unwrap();
    let control = handle.clone();
    let reload = tokio::spawn(async move { control.reload().await });
    timeout(Duration::from_secs(2), started)
        .await
        .unwrap()
        .unwrap();
    send_inner(&a_socket, address, &mut a, &request, &mut tx).await;
    let during = timeout(
        Duration::from_secs(1),
        recv_inner(&b_socket, &mut b, &mut rx, &mut tx),
    )
    .await
    .expect("UDP delivery stalled during snapshot load");
    assert_eq!(&during[28..], b"before-reload");
    assert!(!reload.is_finished());
    release.send(()).unwrap();
    reload.await.unwrap().unwrap();

    // Keep the exact same client Tunn objects and use the established UDP tuple.
    let continuation = service_packet(
        17,
        [10, 91, 0, 2],
        [10, 91, 0, 3],
        12000,
        9000,
        0,
        b"after-reload",
    );
    send_inner(&a_socket, address, &mut a, &continuation, &mut tx).await;
    let delivered = timeout(
        Duration::from_millis(500),
        recv_inner(&b_socket, &mut b, &mut rx, &mut tx),
    )
    .await;
    assert!(
        delivered.is_ok(),
        "unrelated reload retains receiver index, tunnel session, and established direct UDP flow"
    );
    assert_eq!(&delivered.unwrap()[28..], b"after-reload");
    let snapshot = sampled_after_rx(
        &handle,
        "a",
        (2 * request.len() + continuation.len()) as u64,
    )
    .await;
    assert!(
        snapshot["a"].rx_bytes >= (2 * request.len() + continuation.len()) as u64,
        "application counters remain cumulative over reload"
    );
}

#[tokio::test]
async fn boringtun_clients_handshake_and_route_only_authorized_ipv4() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path().join("test.sqlite").to_str().unwrap()).unwrap());
    store.bind_test_identity();
    store
        .setup("10.77.0.0/24", "hub.example:51820", 25)
        .unwrap();
    store
        .add_group(&Group {
            id: "a".into(),
            name: "A".into(),
            allowed_groups: vec!["b".into()],
        })
        .unwrap();
    store
        .add_group(&Group {
            id: "b".into(),
            name: "B".into(),
            allowed_groups: vec![],
        })
        .unwrap();
    store.set_acl("a", &["b".into()]).unwrap();
    let client_a_secret = StaticSecret::from([7u8; 32]);
    let client_b_secret = StaticSecret::from([8u8; 32]);
    let client_c_secret = StaticSecret::from([10u8; 32]);
    for (id, secret, ip, group) in [
        ("a", &client_a_secret, "10.77.0.2", "a"),
        ("b", &client_b_secret, "10.77.0.3", "b"),
        ("c", &client_c_secret, "10.77.0.4", "a"),
    ] {
        let public = PublicKey::from(secret);
        let peer = Peer {
            id: id.into(),
            name: id.into(),
            public_key: base64::engine::general_purpose::STANDARD.encode(public.as_bytes()),
            ipv4: ip.into(),
            group_id: group.into(),
            enabled: true,
            received_bytes: 0,
            sent_bytes: 0,
            last_handshake_unix: None,
        };
        store.add_peer(&peer).unwrap();
    }
    let hub_private = [9u8; 32];
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    let (kernel, handle) = initialize_store_runtime(server, store.clone(), hub_private)
        .await
        .unwrap();
    tokio::spawn(kernel.run());
    let hub_public = PublicKey::from(&StaticSecret::from(hub_private));
    let client_a_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let client_b_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let client_b_migrated_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let client_c_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut client_a = Tunn::new(client_a_secret.clone(), hub_public, None, None, 33, None);
    let mut client_b = Tunn::new(client_b_secret.clone(), hub_public, None, None, 34, None);
    let mut client_c = Tunn::new(client_c_secret, hub_public, None, None, 35, None);
    let mut tx = vec![0u8; 65535];
    let mut rx = vec![0u8; 65535];
    for (socket, client) in [
        (&client_a_socket, &mut client_a),
        (&client_b_socket, &mut client_b),
    ] {
        let TunnResult::WriteToNetwork(init) = client.encapsulate(&[], &mut tx) else {
            panic!("expected handshake initiation")
        };
        socket.send_to(init, address).await.unwrap();
        let (n, _) = timeout(Duration::from_secs(3), socket.recv_from(&mut rx))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            u32::from_le_bytes(rx[..4].try_into().unwrap()),
            2,
            "server must return a handshake response"
        );
        let result = client.decapsulate(None, &rx[..n], &mut tx);
        match result {
            TunnResult::Done => {}
            TunnResult::WriteToNetwork(packet) => {
                socket.send_to(packet, address).await.unwrap();
            }
            other => panic!("client rejected handshake response: {other:?}"),
        }
    }
    let TunnResult::WriteToNetwork(init) = client_c.encapsulate(&[], &mut tx) else {
        panic!("expected client C handshake initiation")
    };
    client_c_socket.send_to(init, address).await.unwrap();
    let (n, _) = timeout(Duration::from_secs(3), client_c_socket.recv_from(&mut rx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        u32::from_le_bytes(rx[..4].try_into().unwrap()),
        2,
        "server must return client C handshake response"
    );
    if let TunnResult::WriteToNetwork(packet) = client_c.decapsulate(None, &rx[..n], &mut tx) {
        client_c_socket.send_to(packet, address).await.unwrap();
    }

    // An unrelated mutation retains the exact established tunnel sessions.
    store
        .add_group(&Group {
            id: "unrelated".into(),
            name: "unrelated".into(),
            allowed_groups: vec![],
        })
        .unwrap();
    handle.reload().await.unwrap();
    // A valid transport packet from a migrated socket still authenticates
    // endpoint migration independently of the reload.
    let TunnResult::WriteToNetwork(keepalive) = client_b.encapsulate(&[], &mut tx) else {
        panic!("expected B keepalive")
    };
    client_b_migrated_socket
        .send_to(keepalive, address)
        .await
        .unwrap();

    let packet = ipv4::test_packet([10, 77, 0, 2], [10, 77, 0, 3], false, false);
    let TunnResult::WriteToNetwork(wire) = client_a.encapsulate(&packet, &mut tx) else {
        panic!("expected encrypted data")
    };
    client_a_socket.send_to(wire, address).await.unwrap();
    let first_inner = recv_inner(&client_b_migrated_socket, &mut client_b, &mut rx, &mut tx).await;
    assert_eq!(&first_inner[12..20], &packet[12..20]);
    assert_eq!(
        first_inner[8], 63,
        "pending forwarding decrements TTL only once"
    );
    let after_data = sampled_after_rx(&handle, "a", packet.len() as u64).await;
    assert_eq!(after_data["a"].rx_bytes, packet.len() as u64);
    assert_eq!(after_data["b"].tx_bytes, packet.len() as u64);
    drop(after_data);

    // The pending delivery used the authenticated response endpoint; warm
    // traffic continues to route there without another handshake.
    let second_packet = ipv4::test_packet([10, 77, 0, 2], [10, 77, 0, 3], false, false);
    let TunnResult::WriteToNetwork(wire) = client_a.encapsulate(&second_packet, &mut tx) else {
        panic!("expected second encrypted packet")
    };
    client_a_socket.send_to(wire, address).await.unwrap();
    let second_inner = loop {
        let (n, _) = timeout(
            Duration::from_secs(3),
            client_b_migrated_socket.recv_from(&mut rx),
        )
        .await
        .unwrap()
        .unwrap();
        match client_b.decapsulate(None, &rx[..n], &mut tx) {
            TunnResult::WriteToTunnelV4(packet, _) => break packet.to_vec(),
            TunnResult::WriteToNetwork(reply) => {
                client_b_migrated_socket
                    .send_to(reply, address)
                    .await
                    .unwrap();
            }
            _ => {}
        }
    };
    assert_eq!(&second_inner[12..20], &second_packet[12..20]);
    assert_eq!(second_inner[8], 63, "forwarding decrements TTL");
    assert!(
        timeout(
            Duration::from_millis(100),
            client_b_socket.recv_from(&mut rx)
        )
        .await
        .is_err(),
        "hub continued using the old destination endpoint"
    );

    // Reverse direction is denied, as are same-group routing, source spoofing,
    // malformed headers and both first and non-first IPv4 fragments.
    for (source, destination, _same_group, _spoof, malformed, fragment) in [
        ([10, 77, 0, 3], [10, 77, 0, 2], false, false, false, false),
        ([10, 77, 0, 2], [10, 77, 0, 4], true, false, false, false),
        ([10, 77, 0, 99], [10, 77, 0, 3], false, true, false, false),
        ([10, 77, 0, 2], [10, 77, 0, 3], false, false, true, false),
        ([10, 77, 0, 2], [10, 77, 0, 3], false, false, false, true),
    ] {
        let (socket, client) = if source[3] == 3 {
            (&client_b_migrated_socket, &mut client_b)
        } else {
            (&client_a_socket, &mut client_a)
        };
        let packet = ipv4::test_packet(source, destination, malformed, fragment);
        let TunnResult::WriteToNetwork(wire) = client.encapsulate(&packet, &mut tx) else {
            panic!("expected encrypted packet")
        };
        socket.send_to(wire, address).await.unwrap();
        let (denied_socket, denied_client) = match destination[3] {
            2 => (&client_a_socket, &mut client_a),
            3 => (&client_b_migrated_socket, &mut client_b),
            4 => (&client_c_socket, &mut client_c),
            _ => unreachable!(),
        };
        assert_no_inner(denied_socket, address, denied_client, &mut rx, &mut tx).await;
    }

    // A successful acknowledgement means the old tunnels and policy are gone.
    store.set_acl("a", &[]).unwrap();
    handle.reload().await.unwrap();
    // The initiating client establishes a fresh session after policy reload.
    client_a = Tunn::new(client_a_secret, hub_public, None, None, 33, None);
    let TunnResult::WriteToNetwork(init) = client_a.encapsulate(&[], &mut tx) else {
        panic!("expected post-reload handshake")
    };
    client_a_socket.send_to(init, address).await.unwrap();
    let (n, _) = timeout(Duration::from_secs(3), client_a_socket.recv_from(&mut rx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(u32::from_le_bytes(rx[..4].try_into().unwrap()), 2);
    if let TunnResult::WriteToNetwork(packet) = client_a.decapsulate(None, &rx[..n], &mut tx) {
        client_a_socket.send_to(packet, address).await.unwrap();
    }
    let TunnResult::WriteToNetwork(wire) = client_a.encapsulate(&packet, &mut tx) else {
        panic!("expected encrypted packet")
    };
    client_a_socket.send_to(wire, address).await.unwrap();
    assert_no_inner(
        &client_b_migrated_socket,
        address,
        &mut client_b,
        &mut rx,
        &mut tx,
    )
    .await;

    let unknown = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let unknown_secret = StaticSecret::from([11u8; 32]);
    let mut unknown_client = Tunn::new(unknown_secret, hub_public, None, None, 35, None);
    let TunnResult::WriteToNetwork(init) = unknown_client.encapsulate(&[], &mut tx) else {
        panic!("expected initiation")
    };
    unknown.send_to(init, address).await.unwrap();
    assert!(
        timeout(Duration::from_millis(150), unknown.recv_from(&mut rx))
            .await
            .is_err(),
        "unknown static key must not receive a response"
    );
}

#[tokio::test]
async fn reload_revocation_blocks_established_direct_flow_requests_and_replies() {
    let dir = tempfile::tempdir().unwrap();
    let store =
        Arc::new(Store::open(dir.path().join("cold-revoke.sqlite").to_str().unwrap()).unwrap());
    store.bind_test_identity();
    store
        .setup("10.89.0.0/24", "hub.example:51820", 25)
        .unwrap();
    store
        .add_group(&Group {
            id: "a".into(),
            name: "A".into(),
            allowed_groups: vec!["b".into()],
        })
        .unwrap();
    store
        .add_group(&Group {
            id: "b".into(),
            name: "B".into(),
            allowed_groups: vec![],
        })
        .unwrap();
    store.set_acl("a", &["b".into()]).unwrap();
    let a_secret = StaticSecret::from([91u8; 32]);
    let b_secret = StaticSecret::from([92u8; 32]);
    for (id, secret, ip, group) in [
        ("a", &a_secret, "10.89.0.2", "a"),
        ("b", &b_secret, "10.89.0.3", "b"),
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
    let hub_private = [93u8; 32];
    let hub_public = PublicKey::from(&StaticSecret::from(hub_private));
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    let (kernel, handle) = initialize_store_runtime(server, store.clone(), hub_private)
        .await
        .unwrap();
    tokio::spawn(kernel.run());
    let a_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let b_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut a = Tunn::new(a_secret.clone(), hub_public, None, None, 91, None);
    let mut b = Tunn::new(b_secret.clone(), hub_public, None, None, 92, None);
    let mut tx = vec![0; 65535];
    let mut rx = vec![0; 65535];
    establish_client(&a_socket, address, &mut a, &mut tx, &mut rx).await;
    establish_client(&b_socket, address, &mut b, &mut tx, &mut rx).await;
    let request = service_packet(
        17,
        [10, 89, 0, 2],
        [10, 89, 0, 3],
        2345,
        9090,
        0,
        b"before-revoke",
    );
    send_inner(&a_socket, address, &mut a, &request, &mut tx).await;
    assert_eq!(
        &recv_inner(&b_socket, &mut b, &mut rx, &mut tx).await[28..],
        b"before-revoke"
    );

    // Revocation removes established state before acknowledging policy.
    store.set_acl("a", &[]).unwrap();
    handle.reload().await.unwrap();
    let reply = service_packet(
        17,
        [10, 89, 0, 3],
        [10, 89, 0, 2],
        9090,
        2345,
        0,
        b"revoked-reply",
    );
    send_inner(&b_socket, address, &mut b, &reply, &mut tx).await;
    assert_no_inner(&a_socket, address, &mut a, &mut rx, &mut tx).await;
    send_inner(
        &a_socket,
        address,
        &mut a,
        &service_packet(
            17,
            [10, 89, 0, 2],
            [10, 89, 0, 3],
            2345,
            9090,
            0,
            b"after-revoke",
        ),
        &mut tx,
    )
    .await;
    assert_no_inner(&b_socket, address, &mut b, &mut rx, &mut tx).await;
    let snapshot = handle.stats().await;
    assert_eq!(
        snapshot["a"].rx_bytes,
        request.len() as u64,
        "revoked traffic is not counted as delivered ingress"
    );
    assert_eq!(
        snapshot["b"].tx_bytes,
        request.len() as u64,
        "revoked traffic is not counted as delivered egress"
    );
}
