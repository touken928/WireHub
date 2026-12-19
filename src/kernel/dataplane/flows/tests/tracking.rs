use super::*;

#[test]
fn related_icmp_requires_committed_live_flow_and_matching_backend_identity() {
    let a = peer("a", "10.77.0.2");
    let b = peer("b", "10.77.0.3");
    let now = t();
    for proto in [6, 17] {
        for forwarded in [false, true] {
            let mut flows = Flows::default();
            let f = forward(if proto == 6 { "tcp" } else { "udp" }, 443);
            let frontend = if forwarded {
                flows.hub_ip
            } else {
                b.ipv4.parse().unwrap()
            };
            let original = packet(proto, a.ipv4.parse().unwrap(), 1234, frontend, 443, 2);
            let (wire, r) = if forwarded {
                flows.prepare_forward_packet_test(&original, &a, &f, &b, now)
            } else {
                flows.prepare_direct_test(&original, &a, &b, now)
            }
            .unwrap();
            let translated_src = Ipv4Addr::new(wire[12], wire[13], wire[14], wire[15]);
            for (kind, code) in [(3, 3), (3, 4), (11, 0), (12, 0)] {
                let raw = ipv4::test_icmp_error(
                    b.ipv4.parse().unwrap(),
                    translated_src,
                    kind,
                    code,
                    &wire[..28],
                );
                let error = ipv4::validate_forwarded(&raw).unwrap();
                assert!(
                    flows.lookup_reply_test(&error, &b, now).is_none(),
                    "pending reservations grant no error access"
                );
            }
            flows.complete(r, true, now);
            let key = flows.flows.keys().next().unwrap().clone();
            let deadline = flows.flows[&key].deadline();
            let raw =
                ipv4::test_icmp_error(b.ipv4.parse().unwrap(), translated_src, 3, 3, &wire[..28]);
            let error = ipv4::validate_forwarded(&raw).unwrap();
            let (target, rewritten, r) = flows
                .lookup_reply_test(&error, &b, now + Duration::from_secs(59))
                .unwrap();
            assert_eq!(target, a.id);
            assert_eq!(&rewritten[12..16], &frontend.octets());
            assert_eq!(
                &rewritten[16..20],
                &a.ipv4.parse::<Ipv4Addr>().unwrap().octets()
            );
            assert_eq!(
                &rewritten[40..44],
                &a.ipv4.parse::<Ipv4Addr>().unwrap().octets()
            );
            assert_eq!(&rewritten[44..48], &frontend.octets());
            assert!(
                r.is_none(),
                "related ICMP lookup does not allocate a connection reservation"
            );
            assert_eq!(
                flows.flows[&key].deadline(),
                deadline,
                "ICMP does not refresh business-flow idle time"
            );
            assert!(flows.has_reply_mapping(&error, &b, now));
            for bad_peer in [
                peer("different-id", "10.77.0.3"),
                Peer {
                    public_key: "different-key".into(),
                    ..b.clone()
                },
            ] {
                assert!(flows.lookup_reply_test(&error, &bad_peer, now).is_none());
            }
            let mut wrong_wire = wire.clone();
            wrong_wire[22..24].copy_from_slice(&444u16.to_be_bytes());
            let wrong = ipv4::validate_forwarded(&ipv4::test_icmp_error(
                b.ipv4.parse().unwrap(),
                translated_src,
                3,
                3,
                &wrong_wire[..28],
            ))
            .unwrap();
            assert!(flows.lookup_reply_test(&wrong, &b, now).is_none());
            assert!(flows.lookup_reply_test(&error, &b, deadline).is_none());
            assert!(!flows.has_reply_mapping(&error, &b, deadline));
        }
    }
}

#[test]
fn direct_flow_uses_destination_identity_and_exact_reverse_tuple() {
    let mut flows = Flows::default();
    let src = peer("source", "10.77.0.2");
    let dst = peer("destination", "10.77.0.3");
    let now = t();
    let p = packet(
        17,
        "10.77.0.2".parse().unwrap(),
        1234,
        "10.77.0.3".parse().unwrap(),
        5678,
        0,
    );
    let (_, r) = flows.prepare_direct_test(&p, &src, &dst, now).unwrap();
    assert!(flows
        .lookup_reply_test(
            &packet(
                17,
                "10.77.0.3".parse().unwrap(),
                5678,
                "10.77.0.2".parse().unwrap(),
                1234,
                0
            ),
            &dst,
            now
        )
        .is_none());
    flows.complete(r, true, now);
    let (target, _, r) = flows
        .lookup_reply_test(
            &packet(
                17,
                "10.77.0.3".parse().unwrap(),
                5678,
                "10.77.0.2".parse().unwrap(),
                1234,
                0,
            ),
            &dst,
            now,
        )
        .unwrap();
    assert_eq!(target, "source");
    flows.complete(
        r.expect("connection reply reservation"),
        true,
        now + Duration::from_secs(10),
    );
    for altered in [
        ("wrong-peer", "10.77.0.3", 5678, "10.77.0.2", 1234),
        ("destination", "10.77.0.4", 5678, "10.77.0.2", 1234),
        ("destination", "10.77.0.3", 5679, "10.77.0.2", 1234),
        ("destination", "10.77.0.3", 5678, "10.77.0.2", 1235),
    ] {
        let peer = peer(
            altered.0,
            if altered.0 == "destination" {
                "10.77.0.3"
            } else {
                "10.77.0.9"
            },
        );
        let p = packet(
            17,
            altered.1.parse().unwrap(),
            altered.2,
            altered.3.parse().unwrap(),
            altered.4,
            0,
        );
        assert!(flows
            .lookup_reply_test(&p, &peer, now + Duration::from_secs(11))
            .is_none());
    }
    assert!(
        flows
            .prepare_direct_test(
                &packet(
                    6,
                    "10.77.0.2".parse().unwrap(),
                    1234,
                    "10.77.0.3".parse().unwrap(),
                    5678,
                    2
                ),
                &src,
                &dst,
                now
            )
            .is_some(),
        "direct TCP SYN can initiate a tracked flow"
    );
}

#[test]
fn direct_tcp_one_way_acl_tracks_reply_but_denies_reverse_syn() {
    let mut flows = Flows::default();
    let source = peer("source", "10.77.0.2");
    let destination = peer("destination", "10.77.0.3");
    let now = t();
    let syn = packet(
        6,
        "10.77.0.2".parse().unwrap(),
        1234,
        "10.77.0.3".parse().unwrap(),
        443,
        0x02,
    );
    let (_, reservation) = flows
        .prepare_direct_test(&syn, &source, &destination, now)
        .expect("one-way ACL permits initiating direct TCP SYN");
    flows.complete(reservation, true, now);

    for flags in [0x12, 0x10] {
        // SYN/ACK reply, then continuation ACK
        let reply = packet(
            6,
            "10.77.0.3".parse().unwrap(),
            443,
            "10.77.0.2".parse().unwrap(),
            1234,
            flags,
        );
        let (target, _, reservation) = flows
            .lookup_reply_test(&reply, &destination, now)
            .expect("exact reverse TCP tuple is authorized");
        assert_eq!(target, "source");
        flows.complete(
            reservation.expect("connection reply reservation"),
            true,
            now,
        );
    }
    let reverse_syn = packet(
        6,
        "10.77.0.3".parse().unwrap(),
        443,
        "10.77.0.2".parse().unwrap(),
        1234,
        0x02,
    );
    assert!(
        flows
            .lookup_reply_test(&reverse_syn, &destination, now)
            .is_none(),
        "reverse bare SYN is a new initiation, not a reply"
    );
    let wrong_tuple = packet(
        6,
        "10.77.0.3".parse().unwrap(),
        444,
        "10.77.0.2".parse().unwrap(),
        1234,
        0x12,
    );
    assert!(flows
        .lookup_reply_test(&wrong_tuple, &destination, now)
        .is_none());
}

#[test]
fn forward_translation_identity_and_reverse_success_refresh_boundary() {
    let mut flows = Flows::default();
    let source = peer("source", "10.77.0.2");
    let backend = peer("backend", "10.77.0.3");
    let mut f = forward("udp", 9000);
    f.listen_port = 8000;
    let now = t();
    let p = packet(
        17,
        "10.77.0.2".parse().unwrap(),
        1234,
        "10.77.0.1".parse().unwrap(),
        8000,
        0,
    );
    let (translated, r) = flows
        .prepare_forward_packet_test(&p, &source, &f, &backend, now)
        .unwrap();
    assert_eq!(&translated[12..16], &[10, 77, 0, 1]);
    assert_eq!(u16::from_be_bytes([translated[22], translated[23]]), 9000);
    let snat = u16::from_be_bytes([translated[20], translated[21]]);
    flows.complete(r, true, now);
    let reply = packet(
        17,
        "10.77.0.3".parse().unwrap(),
        9000,
        "10.77.0.1".parse().unwrap(),
        snat,
        0,
    );
    for (peer, src, sport, dst, dport) in [
        (&backend, "10.77.0.4", 9000, "10.77.0.1", snat),
        (&backend, "10.77.0.3", 9001, "10.77.0.1", snat),
        (&backend, "10.77.0.3", 9000, "10.77.0.2", snat),
        (&backend, "10.77.0.3", 9000, "10.77.0.1", snat + 1),
        (&source, "10.77.0.3", 9000, "10.77.0.1", snat),
    ] {
        let p = packet(
            17,
            src.parse().unwrap(),
            sport,
            dst.parse().unwrap(),
            dport,
            0,
        );
        assert!(flows.lookup_reply_test(&p, peer, now).is_none());
    }
    let (target, rewritten, r) = flows
        .lookup_reply_test(&reply, &backend, now + Duration::from_secs(59))
        .unwrap();
    assert_eq!(target, "source");
    assert_eq!(&rewritten[12..16], &[10, 77, 0, 1]);
    assert_eq!(u16::from_be_bytes([rewritten[20], rewritten[21]]), 8000);
    assert_eq!(u16::from_be_bytes([rewritten[22], rewritten[23]]), 1234);
    flows.complete(
        r.expect("connection reply reservation"),
        true,
        now + Duration::from_secs(59),
    );
    assert!(flows
        .lookup_reply_test(&reply, &backend, now + Duration::from_secs(118))
        .is_some());
    assert!(flows
        .lookup_reply_test(&reply, &backend, now + Duration::from_secs(119))
        .is_none());
    assert!(flows.reverse.is_empty());
}

#[test]
fn failed_initial_delivery_does_not_grant_reply_access_or_refresh_active_flow() {
    let mut flows = Flows::default();
    let source = peer("source", "10.77.0.2");
    let backend = peer("backend", "10.77.0.3");
    let now = t();
    let f = forward("udp", 9000);
    let p = packet(
        17,
        "10.77.0.2".parse().unwrap(),
        1234,
        "10.77.0.1".parse().unwrap(),
        9000,
        0,
    );
    let (_, r) = flows
        .prepare_forward_packet_test(&p, &source, &f, &backend, now)
        .unwrap();
    assert!(flows
        .lookup_reply_test(
            &packet(
                17,
                "10.77.0.3".parse().unwrap(),
                9000,
                "10.77.0.1".parse().unwrap(),
                40000,
                0
            ),
            &backend,
            now
        )
        .is_none());
    flows.complete(r, false, now);
    assert!(
        flows.pending.is_empty() && flows.pending_reverse.is_empty() && flows.reverse.is_empty()
    );

    let (_, r) = flows
        .prepare_forward_packet_test(&p, &source, &f, &backend, now)
        .unwrap();
    flows.complete(r, true, now);
    let (_, _, r) = flows
        .lookup_reply_test(
            &packet(
                17,
                "10.77.0.3".parse().unwrap(),
                9000,
                "10.77.0.1".parse().unwrap(),
                40001,
                0,
            ),
            &backend,
            now + Duration::from_secs(30),
        )
        .unwrap();
    flows.complete(
        r.expect("connection reply reservation"),
        false,
        now + Duration::from_secs(30),
    );
    assert!(flows
        .lookup_reply_test(
            &packet(
                17,
                "10.77.0.3".parse().unwrap(),
                9000,
                "10.77.0.1".parse().unwrap(),
                40001,
                0
            ),
            &backend,
            now + Duration::from_secs(60)
        )
        .is_none());
}

#[test]
fn expired_forward_reclaimed_and_tcp_requires_syn_only_for_new_record() {
    let mut flows = Flows::default();
    let source = peer("source", "10.77.0.2");
    let backend = peer("backend", "10.77.0.3");
    let f = forward("tcp", 443);
    let now = t();
    let syn = packet(
        6,
        "10.77.0.2".parse().unwrap(),
        1234,
        "10.77.0.1".parse().unwrap(),
        443,
        2,
    );
    let (_, r) = flows
        .prepare_forward_packet_test(&syn, &source, &f, &backend, now)
        .unwrap();
    flows.complete(r, true, now);
    let ack = packet(
        6,
        "10.77.0.2".parse().unwrap(),
        1234,
        "10.77.0.1".parse().unwrap(),
        443,
        16,
    );
    assert!(flows
        .prepare_forward_packet_test(&ack, &source, &f, &backend, now + Duration::from_secs(59))
        .is_some());
    // Complete that existing delivery so its reservation does not affect pending state.
    let (_, r) = flows
        .prepare_forward_packet_test(&ack, &source, &f, &backend, now + Duration::from_secs(59))
        .unwrap();
    flows.complete(r, true, now + Duration::from_secs(59));
    assert!(flows
        .prepare_forward_packet_test(&ack, &source, &f, &backend, now + Duration::from_secs(120))
        .is_none());
    assert!(flows.flows.is_empty() && flows.reverse.is_empty());
    assert!(flows
        .prepare_forward_packet_test(&syn, &source, &f, &backend, now + Duration::from_secs(120))
        .is_some());
}

#[test]
fn service_port_collision_removes_only_matching_protocol_snat_mapping() {
    let mut flows = Flows::default();
    use crate::kernel::dataplane::snapshot::PeerConfig;
    let hub = flows.hub_ip;
    let group = std::sync::Arc::new(crate::model::Group {
        id: "g".into(),
        name: "g".into(),
        allowed_groups: vec![],
    });
    let mut config = RoutingConfig {
        hub_ip: Some(hub),
        ..Default::default()
    };
    for (id, n) in [("source", 2), ("backend", 3)] {
        config.peers.insert(
            id.into(),
            PeerConfig {
                id: id.into(),
                key: [n; 32],
                ip: Ipv4Addr::new(10, 77, 0, n),
                psk: None,
                group: group.clone(),
            },
        );
    }
    let rule = |protocol: &str, port| {
        let mut f = forward(protocol, port);
        f.id = format!("{protocol}-{port}");
        f.allowed_group_ids = crate::model::ForwardAccess::AllPeers;
        ForwardConfig::from(f)
    };
    let udp = rule("udp", 9000);
    let tcp = rule("tcp", 9000);
    config.forwards = vec![udp.clone(), tcp.clone()].into();
    flows.reconcile(&RoutingConfig::default(), &config);
    let source = &config.peers["source"];
    let target = &config.peers["backend"];
    let now = t();
    for (port, rule) in [(1234, &udp), (1235, &udp), (1236, &tcp)] {
        let raw = packet(rule.protocol.number(), source.ip, port, hub, 9000, 2);
        let (_, token) = flows
            .prepare_forward_packet(&raw, source, rule, target, now)
            .unwrap();
        flows.complete(token, true, now);
    }
    assert_eq!(flows.test_index_counts(), (3, 0, 3));
    let mut next = config.clone();
    next.forwards = vec![udp, tcp, rule("udp", 40000)].into();
    flows.reconcile(&config, &next);
    assert_eq!(flows.test_index_counts(), (2, 0, 2));
    let ports: HashSet<_> = flows
        .reverse
        .keys()
        .map(|reply| (reply.proto, reply.dport))
        .collect();
    assert_eq!(ports, HashSet::from([(17, 40001), (6, 40000)]));
    assert_eq!(flows.peer_counts["source"], 2);
}
