use super::*;

#[test]
fn pending_dedup_service_exclusion_protocol_sharing_and_capacity() {
    let backend = peer("backend", "10.77.0.3");
    let source = peer("source", "10.77.0.2");
    let mut reserved = forward("udp", 8000);
    reserved.listen_port = 40000;
    let mut flows = Flows::default();
    let config = RoutingConfig {
        hub_ip: Some(flows.hub_ip),
        forwards: vec![reserved.into()].into(),
        ..Default::default()
    };
    flows.reconcile(&RoutingConfig::default(), &config);
    let now = t();
    let udp_forward = forward("udp", 53);
    let udp = packet(
        17,
        "10.77.0.2".parse().unwrap(),
        1111,
        "10.77.0.1".parse().unwrap(),
        53,
        0,
    );
    let (first, reservation) = flows
        .prepare_forward_packet_test(&udp, &source, &udp_forward, &backend, now)
        .unwrap();
    assert_eq!(u16::from_be_bytes([first[20], first[21]]), 40001);
    assert!(flows
        .prepare_forward_packet_test(&udp, &source, &udp_forward, &backend, now)
        .is_none());
    // Identical numeric port may be used independently by TCP.
    let tcp_forward = forward("tcp", 53);
    let tcp = packet(
        6,
        "10.77.0.2".parse().unwrap(),
        1111,
        "10.77.0.1".parse().unwrap(),
        53,
        2,
    );
    let (translated_tcp, tcp_reservation) = flows
        .prepare_forward_packet_test(&tcp, &source, &tcp_forward, &backend, now)
        .unwrap();
    assert_eq!(
        u16::from_be_bytes([translated_tcp[20], translated_tcp[21]]),
        40000
    );
    flows.complete(reservation, false, now);
    flows.complete(tcp_reservation, true, now);

    let mut full = Flows::default();
    for n in 0..CAPACITY {
        let key = Tuple {
            peer: format!("p{n}"),
            ip: Ipv4Addr::LOCALHOST,
            port: n as u16,
            frontend_ip: Ipv4Addr::LOCALHOST,
            frontend_port: 9,
            protocol: 17,
        };
        let flow = Flow {
            reply: Reverse {
                peer: format!("b{n}"),
                proto: 17,
                src: Ipv4Addr::LOCALHOST,
                sport: 9,
                dst: Ipv4Addr::LOCALHOST,
                dport: n as u16,
            },
            initiator_key: PeerKey::Invalid(String::new()),
            backend_key: PeerKey::Invalid(String::new()),
            forward_id: None,
            last: now,
            generation: n as u64,
            state: FlowState::Udp,
        };
        full.pending_reverse.insert(flow.reply.clone());
        full.pending.insert(key, flow);
    }
    assert!(full.reserve_capacity("capacity-check", now).is_none());

    let mut exhausted = Flows::default();
    for port in SNAT_START..=SNAT_END {
        exhausted.pending_reverse.insert(Reverse {
            peer: backend.id.clone(),
            proto: 17,
            src: backend.ipv4.parse().unwrap(),
            sport: 53,
            dst: exhausted.hub_ip,
            dport: port,
        });
    }
    assert!(exhausted.choose_snat(17, &backend, 53).is_none());
}

#[test]
fn per_initiator_quota_is_shared_by_protocols_and_released_on_cleanup() {
    let backend = peer("backend", "10.77.0.3");
    let source = peer("source", "10.77.0.2");
    let other = peer("other", "10.77.0.4");
    let udp_forward = forward("udp", 53);
    let tcp_forward = forward("tcp", 443);
    let now = t();
    let mut flows = Flows::default();

    // Active UDP and pending TCP both count; distinct source ports cannot
    // evade the per-initiator limit, and a different initiator is unaffected.
    for port in 0..(PEER_CAPACITY / 2) {
        let p = packet(
            17,
            source.ipv4.parse().unwrap(),
            port as u16,
            flows.hub_ip,
            53,
            0,
        );
        let (_, r) = flows
            .prepare_forward_packet_test(&p, &source, &udp_forward, &backend, now)
            .unwrap();
        flows.complete(r, true, now);
    }
    for port in (PEER_CAPACITY / 2)..PEER_CAPACITY {
        let p = packet(
            6,
            source.ipv4.parse().unwrap(),
            port as u16,
            flows.hub_ip,
            443,
            2,
        );
        assert!(flows
            .prepare_forward_packet_test(&p, &source, &tcp_forward, &backend, now)
            .is_some());
    }
    let denied = packet(
        17,
        source.ipv4.parse().unwrap(),
        10_000,
        flows.hub_ip,
        53,
        0,
    );
    assert!(flows
        .prepare_forward_packet_test(&denied, &source, &udp_forward, &backend, now)
        .is_none());
    let allowed = packet(17, other.ipv4.parse().unwrap(), 10_000, flows.hub_ip, 53, 0);
    assert!(flows
        .prepare_forward_packet_test(&allowed, &other, &udp_forward, &backend, now)
        .is_some());

    // Repeated traffic on an already-active key refreshes without quota.
    let existing = packet(17, source.ipv4.parse().unwrap(), 0, flows.hub_ip, 53, 0);
    assert!(flows
        .prepare_forward_packet_test(&existing, &source, &udp_forward, &backend, now)
        .is_some());

    // Failed pending delivery releases a slot immediately.
    let pending_key = Tuple {
        peer: source.id.clone(),
        ip: source.ipv4.parse().unwrap(),
        port: (PEER_CAPACITY / 2) as u16,
        frontend_ip: flows.hub_ip,
        frontend_port: 443,
        protocol: 6,
    };
    let generation = flows.pending.get(&pending_key).unwrap().generation;
    flows.complete(
        Reservation {
            key: pending_key,
            generation,
            kind: ReservationKind::New,
            event: ConnectionEvent::Udp,
        },
        false,
        now,
    );
    let replacement = packet(
        6,
        source.ipv4.parse().unwrap(),
        PEER_CAPACITY as u16,
        flows.hub_ip,
        443,
        2,
    );
    assert!(flows
        .prepare_forward_packet_test(&replacement, &source, &tcp_forward, &backend, now)
        .is_some());

    // Expiration, reconcile, and clear all restore admission capacity.
    flows.expire(now + Duration::from_secs(301));
    let after_expiry = packet(
        17,
        source.ipv4.parse().unwrap(),
        11_000,
        flows.hub_ip,
        53,
        0,
    );
    assert!(flows
        .prepare_forward_packet_test(
            &after_expiry,
            &source,
            &udp_forward,
            &backend,
            now + Duration::from_secs(301)
        )
        .is_some());
    {
        let empty = RoutingConfig {
            hub_ip: Some(flows.hub_ip),
            ..Default::default()
        };
        flows.reconcile(&empty, &empty)
    };
    assert!(flows.flows.is_empty() && flows.pending.is_empty());
    assert!(flows
        .prepare_forward_packet_test(
            &after_expiry,
            &source,
            &udp_forward,
            &backend,
            now + Duration::from_secs(302)
        )
        .is_some());
    flows.clear();
    assert!(flows
        .prepare_forward_packet_test(
            &after_expiry,
            &source,
            &udp_forward,
            &backend,
            now + Duration::from_secs(303)
        )
        .is_some());
}

#[test]
fn direct_quota_sweeps_peer_expiry_and_ignores_late_reservations() {
    let source = peer("source", "10.77.0.2");
    let destination = peer("destination", "10.77.0.3");
    let now = t();
    let mut flows = Flows::default();
    let mut last_reservation = None;

    for port in 0..PEER_CAPACITY {
        let p = packet(
            17,
            source.ipv4.parse().unwrap(),
            port as u16,
            destination.ipv4.parse().unwrap(),
            9000,
            0,
        );
        let (_, reservation) = flows
            .prepare_direct_test(&p, &source, &destination, now)
            .unwrap();
        if port + 1 == PEER_CAPACITY {
            last_reservation = Some(reservation);
        } else {
            flows.complete(reservation, true, now);
        }
    }
    assert_eq!(flows.peer_counts.get(&source.id), Some(&PEER_CAPACITY));

    // Pending state also consumes quota. Expire it at the per-peer
    // boundary while the global table is nowhere near full.
    let pending_packet = packet(
        17,
        source.ipv4.parse().unwrap(),
        1000,
        destination.ipv4.parse().unwrap(),
        9000,
        0,
    );
    assert!(flows
        .prepare_direct_test(&pending_packet, &source, &destination, now)
        .is_none());
    flows.expire(now + UDP_IDLE);
    let reservation = last_reservation.unwrap();
    flows.complete(reservation, true, now + UDP_IDLE);
    assert!(flows.flows.is_empty());
    assert!(!flows.peer_counts.contains_key(&source.id));

    // Admission itself performs the same targeted cleanup; no separate
    // periodic global sweep is required for a full peer.
    let p = packet(
        17,
        source.ipv4.parse().unwrap(),
        1001,
        destination.ipv4.parse().unwrap(),
        9000,
        0,
    );
    assert!(flows
        .prepare_direct_test(&p, &source, &destination, now + UDP_IDLE)
        .is_some());
}

#[test]
fn quota_full_without_expiry_does_not_rescan_table_per_attempt() {
    let mut flows = Flows::default();
    let now = t();
    for peer_id in ["p1", "p2"] {
        for port in 0..PEER_CAPACITY {
            let key = Tuple {
                peer: peer_id.into(),
                ip: Ipv4Addr::LOCALHOST,
                port: port as u16,
                frontend_ip: Ipv4Addr::LOCALHOST,
                frontend_port: 9,
                protocol: 17,
            };
            let flow = Flow {
                reply: Reverse {
                    peer: "backend".into(),
                    proto: 17,
                    src: Ipv4Addr::LOCALHOST,
                    sport: 9,
                    dst: Ipv4Addr::LOCALHOST,
                    dport: port as u16,
                },
                initiator_key: PeerKey::Invalid(String::new()),
                backend_key: PeerKey::Invalid(String::new()),
                forward_id: None,
                last: now,
                generation: port as u64,
                state: FlowState::Udp,
            };
            flows.flows.insert(key, flow);
        }
    }
    flows.rebuild_peer_counts();
    flows.recompute_earliest_expiry();
    let before = flows.expiry_scans;
    for _ in 0..12 {
        assert!(flows.reserve_capacity("p1", now).is_none());
    }
    assert_eq!(flows.expiry_scans, before);
    assert!(
        flows.reserve_capacity("p1", now + UDP_IDLE).is_some(),
        "at expiry boundary a sweep must immediately reclaim quota"
    );
    assert_eq!(flows.expiry_scans, before + 1);
}

#[test]
fn rst_releases_full_peer_quota_after_short_grace_for_tcp_and_udp() {
    let mut flows = Flows::default();
    let source = peer("source", "10.77.0.2");
    let backend = peer("backend", "10.77.0.3");
    let tcp_forward = forward("tcp", 443);
    let udp_forward = forward("udp", 53);
    let now = t();
    for port in 0..PEER_CAPACITY {
        let syn = packet(
            6,
            source.ipv4.parse().unwrap(),
            port as u16,
            flows.hub_ip,
            443,
            0x02,
        );
        let (_, reservation) = flows
            .prepare_forward_packet_test(&syn, &source, &tcp_forward, &backend, now)
            .unwrap();
        flows.complete(reservation, true, now);
    }
    assert_eq!(flows.peer_counts.get(&source.id), Some(&PEER_CAPACITY));
    for port in 0..PEER_CAPACITY {
        let rst = packet(
            6,
            source.ipv4.parse().unwrap(),
            port as u16,
            flows.hub_ip,
            443,
            0x04,
        );
        let (_, reservation) = flows
            .prepare_forward_packet_test(
                &rst,
                &source,
                &tcp_forward,
                &backend,
                now + Duration::from_secs(1),
            )
            .unwrap();
        flows.complete(reservation, true, now + Duration::from_secs(1));
    }
    let boundary = now + Duration::from_secs(1) + TCP_CLOSED_GRACE;
    let new_syn = packet(
        6,
        source.ipv4.parse().unwrap(),
        1000,
        flows.hub_ip,
        443,
        0x02,
    );
    let new_udp = packet(17, source.ipv4.parse().unwrap(), 1001, flows.hub_ip, 53, 0);
    assert!(flows
        .prepare_forward_packet_test(&new_syn, &source, &tcp_forward, &backend, boundary)
        .is_some());
    assert!(flows
        .prepare_forward_packet_test(&new_udp, &source, &udp_forward, &backend, boundary)
        .is_some());
    assert_eq!(flows.peer_counts.get(&source.id), Some(&2));
}
