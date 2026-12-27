use super::*;

#[test]
fn forward_pending_provenance_changes_are_reconciled_without_retry_or_reservation() {
    for changed in [
        "source ip",
        "target ip",
        "source key",
        "target key",
        "forward id",
        "protocol",
        "port",
        "listen port",
        "target",
        "allowlist",
        "source group",
    ] {
        let mut dp = plane();
        let now = Instant::now();
        let hub = Ipv4Addr::new(10, 77, 0, 1);
        dp.config.hub_ip = Some(hub);
        dp.config.forwards = vec![ForwardConfig {
            id: "f".into(),
            protocol: TransportProtocol::Udp,
            target_peer_id: "b".into(),
            target_idx: None,
            listen_port: 5678,
            target_port: 5678,
            allowed_group_ids: vec!["g".into()].into(),
            allowed_mask: None,
        }]
        .into();
        let raw = transport_packet(17, [10, 77, 0, 2], hub.octets(), 1234, 5678, 0, &[]);
        let prepared = route_a(&mut dp, &raw, now).unwrap();
        dp.finish(prepared, EgressOutcome::NotReady, now);
        assert_eq!(
            dp.pending_counts().0,
            1,
            "fixture must hold forward pending for {changed}"
        );
        let mut new = dp.config.clone();
        match changed {
            "source ip" => new.reindex_peer_ip("a", Ipv4Addr::new(10, 77, 0, 9)),
            "target ip" => new.reindex_peer_ip("b", Ipv4Addr::new(10, 77, 0, 9)),
            "source key" => new.peer_mut("a").unwrap().key = [9; 32],
            "target key" => new.peer_mut("b").unwrap().key = [9; 32],
            "source group" => {
                new.peer_mut("a").unwrap().group = Arc::new(Group {
                    id: "g2".into(),
                    name: "g2".into(),
                    allowed_groups: vec![],
                });
            }
            "forward id" => new.forwards.edit(0, |rule| rule.id = "changed".into()),
            "protocol" => new
                .forwards
                .edit(0, |rule| rule.protocol = TransportProtocol::Tcp),
            "listen port" => new.forwards.edit(0, |rule| rule.listen_port = 5679),
            "port" => new.forwards.edit(0, |rule| rule.target_port = 5679),
            "target" => new
                .forwards
                .edit(0, |rule| rule.target_peer_id = "a".into()),
            "allowlist" => new
                .forwards
                .edit(0, |rule| rule.allowed_group_ids = Default::default()),
            _ => unreachable!(),
        }
        dp.reconcile(new);
        assert_eq!(
            dp.pending_counts(),
            (0, 0),
            "changed {changed} invalidates queued provenance"
        );
        let mut remaining = 1;
        assert!(
            dp.prepare_retry(&mut remaining, now + Duration::from_millis(1))
                .is_none(),
            "no stale item is retried after {changed}"
        );
        assert_eq!(
            dp.flow_counts(),
            (0, 0),
            "reconcile leaves no reservation after {changed}"
        );
    }
}

#[test]
fn indexed_services_isolate_protocol_ports_and_recompile_on_policy_reload() {
    let mut dp = plane();
    let mut next = dp.config.clone();
    next.hub_ip = Some(Ipv4Addr::new(10, 77, 0, 1));
    next.forwards = (0..1024)
        .map(|i| ForwardConfig {
            id: format!("f{i}").into(),
            protocol: if i % 2 == 0 {
                TransportProtocol::Udp
            } else {
                TransportProtocol::Tcp
            },
            target_peer_id: "b".into(),
            target_idx: None,
            listen_port: 10000 + i,
            target_port: 10000 + i,
            allowed_group_ids: vec!["g".into()].into(),
            allowed_mask: None,
        })
        .collect::<Vec<_>>()
        .into();
    dp.reconcile(next);
    let mut raw = udp_packet_with_flags([10, 77, 0, 2], [10, 77, 0, 1], false, false);
    raw[22..24].copy_from_slice(&11022u16.to_be_bytes());
    let now = Instant::now();
    let delivered = route_a(&mut dp, &raw, now).unwrap();
    assert_eq!(delivered.target_id(), "b");
    assert!(dp
        .finish(delivered, EgressOutcome::Delivered, now)
        .is_some());
    raw[22..24].copy_from_slice(&11023u16.to_be_bytes());
    assert!(
        route_a(&mut dp, &raw, now).is_none(),
        "UDP cannot select TCP service on an adjacent port"
    );
    let mut next = dp.config.clone();
    next.forwards.edit(1022, |rule| rule.listen_port = 12000);
    dp.reconcile(next);
    raw[22..24].copy_from_slice(&11022u16.to_be_bytes());
    assert!(
        route_a(&mut dp, &raw, now).is_none(),
        "Old service disappears on reload"
    );
    raw[22..24].copy_from_slice(&12000u16.to_be_bytes());
    let delivered = route_a(&mut dp, &raw, now).unwrap();
    assert!(dp
        .finish(delivered, EgressOutcome::Delivered, now)
        .is_some());
}

fn service_fixture(
    protocol: u8,
    src: Ipv4Addr,
    dst: Ipv4Addr,
    sport: u16,
    dport: u16,
    reply: bool,
) -> Vec<u8> {
    if protocol == 6 {
        tcp_seq_ack_packet(
            src.octets(),
            dst.octets(),
            sport,
            dport,
            if reply { 200 } else { 100 },
            if reply { 101 } else { 0 },
            if reply { 0x12 } else { 0x02 },
            &[],
        )
    } else {
        transport_packet(17, src.octets(), dst.octets(), sport, dport, 0, &[])
    }
}

fn forward_plane(protocol: u8) -> DataPlane {
    let mut dp = plane();
    let hub = Ipv4Addr::new(10, 77, 0, 1);
    dp.config.hub_ip = Some(hub);
    dp.config.forwards = vec![ForwardConfig {
        id: "service".into(),
        protocol: if protocol == 6 {
            TransportProtocol::Tcp
        } else {
            TransportProtocol::Udp
        },
        target_peer_id: "b".into(),
        target_idx: None,
        listen_port: 5678,
        target_port: 5678,
        allowed_group_ids: vec!["g".into()].into(),
        allowed_mask: None,
    }]
    .into();
    dp
}

#[test]
fn forward_only_grants_exact_service_without_direct_or_reverse_initiation() {
    for protocol in [6, 17] {
        for same_group in [false, true] {
            let mut dp = forward_plane(protocol);
            dp.config.forwards.edit(0, |rule| rule.listen_port = 8080);
            let now = Instant::now();
            Arc::make_mut(&mut dp.config.peer_mut("a").unwrap().group)
                .allowed_groups
                .clear();
            let target = dp.config.peer_mut("b").unwrap();
            target.group = Arc::new(Group {
                id: if same_group { "g" } else { "other" }.into(),
                name: "backend".into(),
                allowed_groups: vec![],
            });
            let a = Ipv4Addr::new(10, 77, 0, 2);
            let b = Ipv4Addr::new(10, 77, 0, 3);
            let hub = dp.config.hub_ip.unwrap();
            for (proto, dst, port) in [
                (protocol, b, 5678),
                (protocol, hub, 5678),
                (if protocol == 6 { 17 } else { 6 }, hub, 8080),
            ] {
                let raw = service_fixture(proto, a, dst, 1234, port, false);
                assert!(
                    route_a(&mut dp, &raw, now).is_none(),
                    "Service grant must not authorize direct, other-port or other-protocol access"
                );
            }
            let raw = service_fixture(protocol, a, hub, 1234, 8080, false);
            let prepared = route_a(&mut dp, &raw, now)
                .expect("Independent forward grant must work without any group ACL");
            assert_eq!(prepared.target_id(), "b");
            assert_eq!(
                u16::from_be_bytes([prepared.bytes()[22], prepared.bytes()[23]]),
                5678
            );
            let snat = u16::from_be_bytes([prepared.bytes()[20], prepared.bytes()[21]]);
            dp.finish(prepared, EgressOutcome::Delivered, now);
            let reply = service_fixture(protocol, b, hub, 5678, snat, true);
            let source = dp.authenticated_peer("b").unwrap();
            let prepared = dp
                .route_slice(&source, &reply, now)
                .expect("Established reverse mapping must not require a reverse ACL");
            assert_eq!(prepared.target_id(), "a");
            assert_eq!(&prepared.bytes()[12..16], &hub.octets());
            assert_eq!(
                u16::from_be_bytes([prepared.bytes()[20], prepared.bytes()[21]]),
                8080
            );
            dp.finish(prepared, EgressOutcome::Delivered, now);
            let reverse = service_fixture(protocol, b, a, 9999, 5678, false);
            assert!(
                dp.route_slice(&source, &reverse, now).is_none(),
                "Forward grant must not authorize reverse initiation"
            );
            let mut revoked = dp.config.clone();
            revoked
                .forwards
                .edit(0, |rule| rule.allowed_group_ids = Default::default());
            dp.reconcile(revoked);
            assert_eq!(dp.flow_counts(), (0, 0));
            assert!(route_a(&mut dp, &raw, now).is_none());
            assert!(
                dp.route_slice(&source, &reply, now).is_none(),
                "Revoked reply must not resurrect its NAT mapping"
            );
        }
    }
}

#[test]
fn direct_acl_changes_preserve_active_and_queued_forwards_but_allowlist_revocation_removes_both() {
    for protocol in [6, 17] {
        let mut dp = forward_plane(protocol);
        let now = Instant::now();
        let a = Ipv4Addr::new(10, 77, 0, 2);
        let hub = dp.config.hub_ip.unwrap();
        for (port, outcome) in [
            (1234, EgressOutcome::NotReady),
            (1235, EgressOutcome::Delivered),
        ] {
            let raw = service_fixture(protocol, a, hub, port, 5678, false);
            let prepared = route_a(&mut dp, &raw, now).unwrap();
            dp.finish(prepared, outcome, now);
        }
        assert_eq!(dp.pending_counts().0, 1);
        assert_eq!(dp.flow_counts(), (1, 0));
        let mut changed = dp.config.clone();
        Arc::make_mut(&mut changed.peer_mut("a").unwrap().group)
            .allowed_groups
            .clear();
        let target = changed.peer_mut("b").unwrap();
        target.group = Arc::new(Group {
            id: "other".into(),
            name: "other".into(),
            allowed_groups: vec![],
        });
        dp.reconcile(changed);
        assert_eq!(
            dp.pending_counts().0,
            1,
            "Direct ACL and backend group changes must preserve independent queued service grants"
        );
        assert_eq!(
            dp.flow_counts(),
            (1, 0),
            "Direct ACL revocation must not revoke active forwarded NAT"
        );
        let mut remaining = 1;
        let prepared = dp
            .prepare_retry(&mut remaining, now + Duration::from_millis(1))
            .unwrap();
        dp.finish(prepared, EgressOutcome::NotReady, now);
        let mut revoked = dp.config.clone();
        revoked
            .forwards
            .edit(0, |rule| rule.allowed_group_ids = Default::default());
        dp.reconcile(revoked);
        assert_eq!(dp.pending_counts(), (0, 0));
        assert_eq!(dp.flow_counts(), (0, 0));
        assert!(dp.prepare_retry(&mut remaining, now).is_none());
    }
}

#[test]
fn editing_listen_port_revokes_active_and_queued_tcp_and_udp_and_allows_new_entry() {
    for protocol in [6, 17] {
        let mut dp = forward_plane(protocol);
        let now = Instant::now();
        let a = Ipv4Addr::new(10, 77, 0, 2);
        let b = Ipv4Addr::new(10, 77, 0, 3);
        let hub = dp.config.hub_ip.unwrap();
        let mut reply_port = 0;
        for (sport, outcome) in [
            (1234, EgressOutcome::Delivered),
            (1235, EgressOutcome::NotReady),
        ] {
            let raw = service_fixture(protocol, a, hub, sport, 5678, false);
            let prepared = route_a(&mut dp, &raw, now).unwrap();
            if sport == 1234 {
                reply_port = u16::from_be_bytes([prepared.bytes()[20], prepared.bytes()[21]]);
            }
            dp.finish(prepared, outcome, now);
        }
        assert_eq!(dp.flow_counts(), (1, 0));
        assert_eq!(dp.pending_counts().0, 1);
        let mut changed = dp.config.clone();
        changed.forwards.edit(0, |rule| rule.listen_port = 8080);
        dp.reconcile(changed);
        assert_eq!(dp.flow_counts(), (0, 0));
        assert_eq!(dp.pending_counts().0, 0);
        let old_request = service_fixture(protocol, a, hub, 1234, 5678, false);
        assert!(route_a(&mut dp, &old_request, now).is_none());
        let source = dp.authenticated_peer("b").unwrap();
        let reply = service_fixture(protocol, b, hub, 5678, reply_port, true);
        assert!(dp.route_slice(&source, &reply, now).is_none());
        let new_request = service_fixture(protocol, a, hub, 1234, 8080, false);
        let prepared = route_a(&mut dp, &new_request, now).unwrap();
        assert_eq!(
            u16::from_be_bytes([prepared.bytes()[22], prepared.bytes()[23]]),
            5678
        );
        assert!(dp.finish(prepared, EgressOutcome::Delivered, now).is_some());
    }
}
