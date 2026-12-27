use super::*;

#[tokio::test]
async fn unrelated_reload_preserves_established_client_tunnels_and_direct_udp_flow() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_test_store(
        dir.path().join("retain.sqlite").to_str().unwrap(),
        "10.91.0.0/24",
    );
    add_groups_with_acls(&store, &[("a", &["b"]), ("b", &[])]);
    let a_secret = StaticSecret::from([171u8; 32]);
    let b_secret = StaticSecret::from([172u8; 32]);
    add_peer_secret(&store, "a", "10.91.0.2", "a", &a_secret);
    add_peer_secret(&store, "b", "10.91.0.3", "b", &b_secret);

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

    let mut a = TestClient::new(a_secret, hub_public, 71).await;
    let mut b = TestClient::new(b_secret, hub_public, 72).await;
    a.establish(address).await;
    b.establish(address).await;

    let request = service_packet(
        17,
        [10, 91, 0, 2],
        [10, 91, 0, 3],
        12000,
        9000,
        0,
        b"before-reload",
    );
    a.send_inner(address, &request).await;
    assert_eq!(&b.recv_inner().await[28..], b"before-reload");

    store.add_group(&model_group("unrelated", &[])).unwrap();
    let control = handle.clone();
    let reload = tokio::spawn(async move { control.reload().await });
    timeout(Duration::from_secs(2), started)
        .await
        .unwrap()
        .unwrap();

    a.send_inner(address, &request).await;
    let during = timeout(Duration::from_secs(1), b.recv_inner())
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
    a.send_inner(address, &continuation).await;
    let delivered = timeout(Duration::from_millis(500), b.recv_inner()).await;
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
    let store = open_test_store(
        dir.path().join("test.sqlite").to_str().unwrap(),
        "10.77.0.0/24",
    );
    add_groups_with_acls(&store, &[("a", &["b"]), ("b", &[])]);
    let a_secret = StaticSecret::from([7u8; 32]);
    let b_secret = StaticSecret::from([8u8; 32]);
    let c_secret = StaticSecret::from([10u8; 32]);
    add_peer_secret(&store, "a", "10.77.0.2", "a", &a_secret);
    add_peer_secret(&store, "b", "10.77.0.3", "b", &b_secret);
    add_peer_secret(&store, "c", "10.77.0.4", "a", &c_secret);

    let (address, hub_public, handle, _task) = spawn_store_runtime(store.clone(), [9u8; 32]).await;
    let mut a = TestClient::new(a_secret, hub_public, 33).await;
    let mut b = TestClient::new(b_secret, hub_public, 34).await;
    let mut c = TestClient::new(c_secret, hub_public, 35).await;
    a.establish(address).await;
    b.establish(address).await;
    c.establish(address).await;

    // An unrelated mutation retains the exact established tunnel sessions.
    store.add_group(&model_group("unrelated", &[])).unwrap();
    handle.reload().await.unwrap();

    // A valid transport packet from a migrated socket still authenticates
    // endpoint migration independently of the reload.
    let old_b_socket =
        std::mem::replace(&mut b.socket, UdpSocket::bind("127.0.0.1:0").await.unwrap());
    b.send_keepalive(address).await;

    let packet = test_packet([10, 77, 0, 2], [10, 77, 0, 3], false, false);
    a.send_inner(address, &packet).await;
    let first_inner = b.recv_inner().await;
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
    let second_packet = test_packet([10, 77, 0, 2], [10, 77, 0, 3], false, false);
    a.send_inner(address, &second_packet).await;
    let second_inner = b.recv_inner_completing_handshake(address).await;
    assert_eq!(&second_inner[12..20], &second_packet[12..20]);
    assert_eq!(second_inner[8], 63, "forwarding decrements TTL");
    let mut probe_rx = [0u8; 65535];
    assert!(
        timeout(
            Duration::from_millis(100),
            old_b_socket.recv_from(&mut probe_rx)
        )
        .await
        .is_err(),
        "hub continued using the old destination endpoint"
    );

    // Reverse direction is denied, as are same-group routing, source spoofing,
    // malformed headers and both first and non-first IPv4 fragments.
    for (source, destination, malformed, fragment) in [
        ([10, 77, 0, 3], [10, 77, 0, 2], false, false),
        ([10, 77, 0, 2], [10, 77, 0, 4], false, false),
        ([10, 77, 0, 99], [10, 77, 0, 3], false, false),
        ([10, 77, 0, 2], [10, 77, 0, 3], true, false),
        ([10, 77, 0, 2], [10, 77, 0, 3], false, true),
    ] {
        let raw = test_packet(source, destination, malformed, fragment);
        if source[3] == 3 {
            b.send_inner(address, &raw).await;
        } else {
            a.send_inner(address, &raw).await;
        }
        match destination[3] {
            2 => a.assert_no_inner(address).await,
            3 => b.assert_no_inner(address).await,
            4 => c.assert_no_inner(address).await,
            _ => unreachable!(),
        }
    }

    // A successful acknowledgement means the old tunnels and policy are gone.
    store.set_acl("a", &[]).unwrap();
    handle.reload().await.unwrap();
    // The initiating client establishes a fresh session after policy reload.
    a.reset_and_establish(address).await;
    a.send_inner(address, &packet).await;
    b.assert_no_inner(address).await;

    let mut unknown = TestClient::new(StaticSecret::from([11u8; 32]), hub_public, 35).await;
    unknown.send_keepalive(address).await;
    assert!(
        timeout(
            Duration::from_millis(150),
            unknown.socket.recv_from(&mut unknown.rx)
        )
        .await
        .is_err(),
        "unknown static key must not receive a response"
    );
}

#[tokio::test]
async fn reload_revocation_blocks_established_direct_flow_requests_and_replies() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_test_store(
        dir.path().join("cold-revoke.sqlite").to_str().unwrap(),
        "10.89.0.0/24",
    );
    add_groups_with_acls(&store, &[("a", &["b"]), ("b", &[])]);
    let a_secret = StaticSecret::from([91u8; 32]);
    let b_secret = StaticSecret::from([92u8; 32]);
    add_peer_secret(&store, "a", "10.89.0.2", "a", &a_secret);
    add_peer_secret(&store, "b", "10.89.0.3", "b", &b_secret);

    let (address, hub_public, handle, _task) = spawn_store_runtime(store.clone(), [93u8; 32]).await;
    let mut a = TestClient::new(a_secret, hub_public, 91).await;
    let mut b = TestClient::new(b_secret, hub_public, 92).await;
    a.establish(address).await;
    b.establish(address).await;

    let request = service_packet(
        17,
        [10, 89, 0, 2],
        [10, 89, 0, 3],
        2345,
        9090,
        0,
        b"before-revoke",
    );
    a.send_inner(address, &request).await;
    assert_eq!(&b.recv_inner().await[28..], b"before-revoke");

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
    b.send_inner(address, &reply).await;
    a.assert_no_inner(address).await;
    let after = service_packet(
        17,
        [10, 89, 0, 2],
        [10, 89, 0, 3],
        2345,
        9090,
        0,
        b"after-revoke",
    );
    a.send_inner(address, &after).await;
    b.assert_no_inner(address).await;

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
