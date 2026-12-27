use super::*;
use boringtun::noise::rate_limiter::RateLimiter;
use std::net::Ipv4Addr;
use tokio::{
    net::UdpSocket,
    time::{timeout, Duration},
};

fn identity(id: &str, key: u8) -> PeerIdentity {
    PeerIdentity {
        psk: None,
        id: id.into(),
        key: *PublicKey::from(&StaticSecret::from([key; 32])).as_bytes(),
        ip: "10.0.0.2".parse().unwrap(),
    }
}

#[test]
fn install_retained_peer_eagerly_consumes_cursor_skips_collision_and_keeps_indexes_demultiplexed() {
    let mut wg = WireGuard::new([218; 32]);
    wg.install(vec![identity("retained", 31), identity("removed", 32)])
        .unwrap();
    let retained_index = wg.receiver_index("retained").unwrap();
    wg.next_index = 1;
    let retained = wg
        .install(vec![identity("retained", 31), identity("new", 33)])
        .unwrap();
    assert!(retained.contains("retained"));
    assert!(!retained.contains("new"));
    assert_eq!(wg.receiver_index("retained"), Some(retained_index));
    assert_eq!(wg.receiver_index("new"),Some(4<<8),"eager retained allocation consumes a candidate, skips its reserved-index collision, then allocates a unique fresh index");
    assert_ne!(wg.receiver_index("new"), Some(retained_index));
    assert_eq!(
        wg.indexes.get(&retained_index).map(AsRef::as_ref),
        Some("retained")
    );
    assert_eq!(
        wg.indexes
            .get(&wg.receiver_index("new").unwrap())
            .map(AsRef::as_ref),
        Some("new")
    );
    assert_eq!(
        wg.indexes.len(),
        2,
        "removed peer index is not retained in the demultiplexer"
    );
}

#[tokio::test]
async fn receive_cookie_reply_is_not_authenticated_and_cannot_migrate_endpoint() {
    let hub_private = [41; 32];
    let client_secret = StaticSecret::from([42; 32]);
    let mut wg = WireGuard::new(hub_private);
    wg.install(vec![PeerIdentity {
        psk: None,
        id: "p".into(),
        key: *PublicKey::from(&client_secret).as_bytes(),
        ip: "10.0.0.2".parse().unwrap(),
    }])
    .unwrap();
    let hub_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let client_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let attacker = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let old_endpoint = client_socket.local_addr().unwrap();
    wg.set_endpoint("p", Some(old_endpoint));
    let hub_public = PublicKey::from(&StaticSecret::from(hub_private));
    let limiter = Arc::new(RateLimiter::new(&PublicKey::from(&client_secret), 0));
    let mut client = Tunn::new(client_secret, hub_public, None, None, 99, Some(limiter));
    let mut out = vec![0; 65535];
    let plaintext = b"must not become authenticated application traffic";
    assert_eq!(
        wg.deliver(&hub_socket, "p", plaintext, &mut out).await,
        EgressOutcome::NotReady
    );
    let (n, _) = timeout(Duration::from_secs(1), client_socket.recv_from(&mut out))
        .await
        .unwrap()
        .unwrap();
    let mut client_out = vec![0; 65535];
    let TunnResult::WriteToNetwork(cookie) = client.decapsulate(
        Some(hub_socket.local_addr().unwrap().ip()),
        &out[..n],
        &mut client_out,
    ) else {
        panic!("overloaded real peer limiter must issue a cookie reply")
    };
    let cookie = cookie.to_vec();
    attacker
        .send_to(&cookie, hub_socket.local_addr().unwrap())
        .await
        .unwrap();
    let event = wg
        .receive(
            &hub_socket,
            attacker.local_addr().unwrap(),
            &cookie,
            &mut out,
        )
        .await
        .expect("indexed cookie reply reaches its tunnel");
    assert!(!event.authenticated);
    assert!(!event.handshake_authenticated);
    assert!(!event.data_authenticated);
    assert!(event.packets.is_empty());
    assert_eq!(
        wg.endpoint("p"),
        Some(old_endpoint),
        "cookie-reply processing must not migrate the authenticated endpoint"
    );
}

#[tokio::test]
async fn responder_confirms_handshake_once_on_authenticated_keepalive() {
    let hub_private = [51; 32];
    let client_secret = StaticSecret::from([52; 32]);
    let mut wg = WireGuard::new(hub_private);
    wg.install(vec![PeerIdentity {
        id: "p".into(),
        psk: None,
        key: *PublicKey::from(&client_secret).as_bytes(),
        ip: "10.0.0.2".parse().unwrap(),
    }])
    .unwrap();
    let hub_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let client_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut client = Tunn::new(
        client_secret,
        PublicKey::from(&StaticSecret::from(hub_private)),
        None,
        None,
        101,
        None,
    );
    let mut out = vec![0; 65535];

    let endpoint = client_socket.local_addr().unwrap();
    let mut tx = vec![0; 65535];
    let mut rx = vec![0; 65535];
    let TunnResult::WriteToNetwork(init) = client.encapsulate(&[], &mut tx) else {
        panic!("expected initiation")
    };
    let event = wg
        .receive(&hub_socket, endpoint, init, &mut out)
        .await
        .unwrap();
    assert!(event.authenticated);
    assert!(!event.handshake_authenticated);
    let (n, _) = timeout(Duration::from_secs(1), client_socket.recv_from(&mut rx))
        .await
        .unwrap()
        .unwrap();
    let TunnResult::WriteToNetwork(reply) = client.decapsulate(None, &rx[..n], &mut tx) else {
        panic!("expected key confirmation")
    };
    let mut corrupt = reply.to_vec();
    *corrupt.last_mut().unwrap() ^= 1;
    let event = wg
        .receive(&hub_socket, endpoint, &corrupt, &mut out)
        .await
        .unwrap();
    assert!(!event.handshake_authenticated);
    let event = wg
        .receive(&hub_socket, endpoint, reply, &mut out)
        .await
        .unwrap();
    assert!(event.handshake_authenticated);
    let TunnResult::WriteToNetwork(next) = client.encapsulate(&[], &mut tx) else {
        panic!("expected keepalive")
    };
    let event = wg
        .receive(&hub_socket, endpoint, next, &mut out)
        .await
        .unwrap();
    assert!(event.data_authenticated);
    assert!(!event.handshake_authenticated);
}

#[tokio::test]
async fn receive_handshake_response_authenticates_only_after_packet_data_and_application_retry() {
    let hub_private = [51; 32];
    let client_secret = StaticSecret::from([52; 32]);
    let mut wg = WireGuard::new(hub_private);
    wg.install(vec![PeerIdentity {
        psk: Some(crate::model::PresharedKey([53; 32])),
        id: "p".into(),
        key: *PublicKey::from(&client_secret).as_bytes(),
        ip: "10.0.0.2".parse().unwrap(),
    }])
    .unwrap();
    let hub_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let client_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let attacker = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let old_endpoint = "127.0.0.1:9".parse().unwrap();
    wg.set_endpoint("p", Some(client_socket.local_addr().unwrap()));
    let mut client = Tunn::new(
        client_secret,
        PublicKey::from(&StaticSecret::from(hub_private)),
        Some([53; 32]),
        None,
        101,
        None,
    );
    let mut out = vec![0; 65535];
    let mut plaintext = vec![0; 20];
    plaintext[0] = 0x45;
    plaintext[2..4].copy_from_slice(&20u16.to_be_bytes());
    plaintext[8] = 64;
    assert_eq!(
        wg.deliver(&hub_socket, "p", &plaintext, &mut out).await,
        EgressOutcome::NotReady
    );
    let (n, _) = timeout(Duration::from_secs(1), client_socket.recv_from(&mut out))
        .await
        .unwrap()
        .unwrap();
    let mut client_out = vec![0; 65535];
    let TunnResult::WriteToNetwork(response) = client.decapsulate(
        Some(hub_socket.local_addr().unwrap().ip()),
        &out[..n],
        &mut client_out,
    ) else {
        panic!("real initiation must produce a real handshake response")
    };
    let response = response.to_vec();

    let mut invalid = response.clone();
    invalid[12] ^= 1; // Corrupt the encrypted Noise response body, not the optional MAC2 field.
    attacker
        .send_to(&invalid, hub_socket.local_addr().unwrap())
        .await
        .unwrap();
    assert!(
        wg.receive(
            &hub_socket,
            attacker.local_addr().unwrap(),
            &invalid,
            &mut out
        )
        .await
        .is_none(),
        "invalid response MAC is rejected before authentication"
    );
    assert_eq!(
        wg.endpoint("p"),
        Some(client_socket.local_addr().unwrap()),
        "invalid response cannot migrate endpoint"
    );

    attacker
        .send_to(&response, hub_socket.local_addr().unwrap())
        .await
        .unwrap();
    let event = wg
        .receive(
            &hub_socket,
            attacker.local_addr().unwrap(),
            &response,
            &mut out,
        )
        .await
        .unwrap();
    assert!(event.authenticated);
    assert!(event.handshake_authenticated);
    assert!(!event.data_authenticated);
    assert!(
        event.packets.is_empty(),
        "BoringTun's response-triggered PacketData is transport control, not business plaintext"
    );
    assert_eq!(wg.endpoint("p"), Some(attacker.local_addr().unwrap()));
    let (n, _) = timeout(Duration::from_secs(1), attacker.recv_from(&mut out))
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(
            Tunn::parse_incoming_packet(&out[..n]),
            Ok(Packet::PacketData(_))
        ),
        "first authenticated response output is a real PacketData keepalive"
    );

    assert_eq!(
        wg.deliver(&hub_socket, "p", &plaintext, &mut out).await,
        EgressOutcome::Delivered,
        "application retry is delivered only after handshake readiness"
    );
    let (n, _) = timeout(Duration::from_secs(1), attacker.recv_from(&mut out))
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        Tunn::parse_incoming_packet(&out[..n]),
        Ok(Packet::PacketData(_))
    ));
    let mut client_out = vec![0; 65535];
    assert!(
        matches!(client.decapsulate(Some(attacker.local_addr().unwrap().ip()),&out[..n],&mut client_out),TunnResult::WriteToTunnelV4(packet,_) if packet==plaintext)
    );
    assert_ne!(wg.endpoint("p"), Some(old_endpoint));
}

#[test]
fn duplicate_identity_rejection_leaves_session_and_indexes_intact() {
    let mut wg = WireGuard::new([18; 32]);
    wg.install(vec![identity("live", 1)]).unwrap();
    let index = wg.receiver_index("live").unwrap();
    let cursor = wg.next_index;
    let endpoint = "127.0.0.1:54321".parse().unwrap();
    wg.set_endpoint("live", Some(endpoint));
    for invalid in [
        vec![identity("same", 2), identity("same", 3)],
        vec![identity("a", 4), identity("b", 4)],
    ] {
        assert!(wg.install(invalid).is_err());
        assert_eq!(wg.receiver_index("live"), Some(index));
        assert_eq!(wg.endpoint("live"), Some(endpoint));
        assert_eq!(wg.next_index, cursor);
        assert_eq!(wg.indexes[&index].as_ref(), "live");
        assert_eq!(wg.by_key[&identity("live", 1).key].as_ref(), "live");
        assert_eq!(wg.sessions.len(), 1);
    }
}

#[test]
fn wireguard_reconcile_retains_id_and_key_tunnel_but_updates_identity_ip() {
    let mut wg = WireGuard::new([213; 32]);
    let key = [7; 32];
    let retained = wg
        .install(vec![PeerIdentity {
            psk: None,
            id: "p".into(),
            key,
            ip: "10.77.0.2".parse().unwrap(),
        }])
        .unwrap();
    assert!(!retained.contains("p"));
    let index = wg.receiver_index("p").unwrap();
    let endpoint = "127.0.0.1:5000".parse().unwrap();
    wg.set_endpoint("p", Some(endpoint));
    let retained = wg
        .install(vec![PeerIdentity {
            psk: None,
            id: "p".into(),
            key,
            ip: "10.77.0.3".parse().unwrap(),
        }])
        .unwrap();
    assert!(retained.contains("p"));
    assert_eq!(wg.receiver_index("p"), Some(index));
    assert_eq!(wg.endpoint("p"), Some(endpoint));
    assert_eq!(
        wg.identity("p").unwrap().ip,
        "10.77.0.3".parse::<Ipv4Addr>().unwrap()
    );
    let replaced = wg
        .install(vec![PeerIdentity {
            psk: None,
            id: "p".into(),
            key: [8; 32],
            ip: "10.77.0.3".parse().unwrap(),
        }])
        .unwrap();
    assert!(!replaced.contains("p"));
    assert_ne!(wg.receiver_index("p"), Some(index));
}

#[tokio::test]
async fn wireguard_deliver_cold_known_endpoint_only_emits_handshake() {
    let mut wg = WireGuard::new([216; 32]);
    wg.install(vec![PeerIdentity {
        psk: None,
        id: "p".into(),
        key: *PublicKey::from(&StaticSecret::from([217; 32])).as_bytes(),
        ip: "10.77.0.2".parse().unwrap(),
    }])
    .unwrap();
    let sink = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let endpoint = sink.local_addr().unwrap();
    wg.set_endpoint("p", Some(endpoint));
    let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut out = vec![0; 65535];
    let plaintext = crate::kernel::test_support::udp_packet_with_flags(
        [10, 77, 0, 1],
        [10, 77, 0, 2],
        false,
        false,
    );
    assert_eq!(
        wg.deliver(&sender, "p", &plaintext, &mut out).await,
        crate::kernel::EgressOutcome::NotReady
    );
    let (n, _) = timeout(Duration::from_secs(1), sink.recv_from(&mut out))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        u32::from_le_bytes(out[..4].try_into().unwrap()),
        1,
        "only a real handshake initiation reaches the endpoint"
    );
    assert_ne!(&out[..n], plaintext.as_slice());
}
