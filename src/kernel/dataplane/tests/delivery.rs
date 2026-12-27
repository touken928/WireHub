use super::*;

#[test]
fn reply_only_retry_does_not_fall_back_after_mapping_expires() {
    for retry_at in [
        Duration::from_secs(60),
        Duration::from_secs(60) + Duration::from_millis(1),
    ] {
        let mut dp = plane();
        let now = Instant::now();
        let raw = request();
        let request = route_a(&mut dp, &raw, now).unwrap();
        assert!(dp.finish(request, EgressOutcome::Delivered, now).is_some());
        let reply = transport_packet(17, [10, 77, 0, 3], [10, 77, 0, 2], 5678, 1234, 0, &[]);
        assert!(
            group_allows(
                dp.config.peer("b").unwrap().group.as_ref(),
                dp.config.peer("a").unwrap().group.as_ref()
            ),
            "reverse direct route is otherwise ACL-permitted"
        );
        let auth = dp.authenticated_peer("b").unwrap();
        let delivery = dp.route_slice(&auth, &reply, now).unwrap();
        assert_eq!(delivery.stamp.origin, RouteOrigin::ReplyOnly);
        dp.finish(
            delivery,
            EgressOutcome::NotReady,
            now + Duration::from_secs(59),
        );
        assert_eq!(dp.pending_counts(), (1, reply.len()));
        assert_eq!(
            dp.pending_counts(),
            (1, reply.len()),
            "queue deadline is later than flow expiry before retry"
        );
        let mut remaining = usize::MAX;
        assert!(
            dp.prepare_retry(&mut remaining, now + retry_at).is_none(),
            "expired reply mapping must not fall back to direct route"
        );
        // Flow expiration is reclaimed by the normal bounded sweep, not by
        // an unrelated reply lookup/retry.
        dp.expire(now + retry_at);
        assert_eq!(dp.flow_counts(), (0, 0), "retry creates no new direct flow");
        assert_eq!(dp.pending_counts(), (0, 0));
    }
}

#[test]
fn rewrite_failure_releases_new_reservation_and_preserves_active_flow() {
    let mut dp = plane();
    let now = Instant::now();
    let raw = request();
    let source = dp.config.peer("a").unwrap().clone();
    let target = dp.config.peer("b").unwrap().clone();
    let mut packet = Packet::validate_slice(&raw, source.ip).unwrap();
    let invalid_plan = RewritePlan::Related {
        original: crate::kernel::packet::PacketTuple {
            src: source.ip,
            src_port: 1234,
            dst: target.ip,
            dst_port: 5678,
        },
        sender: source.ip,
        recipient: target.ip,
    };
    let (_, reservation) = dp
        .flows
        .prepare_direct(packet.meta(), &source, &target, now)
        .unwrap();
    assert!(apply_rewrite(
        &mut dp.flows,
        &mut packet,
        invalid_plan,
        Some(reservation),
        now,
    )
    .is_none());
    assert_eq!(dp.flow_counts(), (0, 0));
    assert_eq!(dp.flows.test_index_counts(), (0, 0, 0));
    let (_, retry_reservation) = dp
        .flows
        .prepare_direct(packet.meta(), &source, &target, now)
        .expect("same tuple can be prepared again");
    dp.flows.complete(retry_reservation, false, now);

    let (_rewrite, reservation) = dp
        .flows
        .prepare_direct(packet.meta(), &source, &target, now)
        .unwrap();
    dp.flows.complete(reservation, true, now);
    let before = dp.flows.test_active_observation().unwrap().0;
    let (_, reservation) = dp
        .flows
        .prepare_direct(
            packet.meta(),
            &source,
            &target,
            now + Duration::from_secs(1),
        )
        .unwrap();
    assert!(apply_rewrite(
        &mut dp.flows,
        &mut packet,
        invalid_plan,
        Some(reservation),
        now + Duration::from_secs(1),
    )
    .is_none());
    assert_eq!(dp.flow_counts(), (1, 0));
    assert_eq!(
        dp.flows.test_active_observation().unwrap().0,
        before,
        "failed rewrite does not refresh active flow"
    );
    assert_eq!(dp.flows.test_index_counts().0, 1);
}

#[test]
fn established_tcp_related_icmp_queue_is_cleared_when_initiator_acl_is_revoked() {
    let mut dp = plane();
    let t0 = Instant::now();
    let a = [10, 77, 0, 2];
    let b = [10, 77, 0, 3];
    let syn = tcp_seq_ack_packet(a, b, 1234, 443, 100, 0, 0x02, &[]);
    let syn_delivery = route_a(&mut dp, &syn, t0).unwrap();
    dp.finish(syn_delivery, EgressOutcome::Delivered, t0);
    let syn_ack = tcp_seq_ack_packet(b, a, 443, 1234, 200, 101, 0x12, &[]);
    let auth_b = dp.authenticated_peer("b").unwrap();
    let syn_ack_delivery = dp
        .route_slice(&auth_b, &syn_ack, t0 + Duration::from_secs(1))
        .unwrap();
    dp.finish(
        syn_ack_delivery,
        EgressOutcome::Delivered,
        t0 + Duration::from_secs(1),
    );
    let ack = tcp_seq_ack_packet(a, b, 1234, 443, 101, 201, 0x10, &[]);
    let ack_delivery = route_a(&mut dp, &ack, t0 + Duration::from_secs(2)).unwrap();
    dp.finish(
        ack_delivery,
        EgressOutcome::Delivered,
        t0 + Duration::from_secs(2),
    );
    assert_eq!(dp.flow_counts(), (1, 0));
    let deadline = dp.flows.test_active_observation().unwrap().0;

    // An unrelated topology addition must not invalidate the established mapping.
    let mut unchanged = dp.config.clone();
    unchanged.insert_peer(peer("c", [10, 77, 0, 4], 3));
    dp.reconcile(unchanged);
    assert_eq!(dp.flow_counts(), (1, 0));

    let icmp = icmp_error_packet(Ipv4Addr::from(b), Ipv4Addr::from(a), 3, 3, &syn);
    let related_delivery = dp
        .route_slice(&auth_b, &icmp, t0 + Duration::from_secs(59))
        .expect("committed TCP mapping admits related ICMP");
    assert_eq!(related_delivery.stamp.origin, RouteOrigin::ReplyOnly);
    assert_eq!(
        related_delivery.bytes()[8],
        63,
        "ICMP TTL is decremented once on ingress"
    );
    dp.finish(
        related_delivery,
        EgressOutcome::NotReady,
        t0 + Duration::from_secs(59),
    );
    assert_eq!(dp.pending_counts(), (1, icmp.len()));
    assert_eq!(
        dp.flows.test_active_observation().unwrap().0,
        deadline,
        "related ICMP does not refresh the established flow deadline"
    );

    let mut revoked = dp.config.clone();
    let source = revoked.peer_mut("a").unwrap();
    source.group = Arc::new(Group {
        id: "g".into(),
        name: "g".into(),
        allowed_groups: vec![],
    });
    dp.reconcile(revoked);
    assert_eq!(
        dp.flow_counts(),
        (0, 0),
        "ACL revocation clears active and pending flow state"
    );
    assert_eq!(
        dp.flows.test_index_counts(),
        (0, 0, 0),
        "ACL revocation clears reverse indexes and quota counts"
    );
    assert_eq!(
        dp.pending_counts(),
        (0, 0),
        "ACL revocation clears queued bytes"
    );
    assert!(
        dp.route_slice(&auth_b, &icmp, t0 + Duration::from_secs(60))
            .is_none(),
        "related ICMP never falls back to the otherwise permitted reverse direct route"
    );
    let mut remaining = 1;
    assert!(
        dp.prepare_retry(&mut remaining, t0 + Duration::from_secs(60))
            .is_none(),
        "expired mapping cannot fall back to a reverse direct route after revoke"
    );
    assert_eq!(remaining, 1);
}

#[test]
fn stateless_icmp_echo_delivery_needs_acl_and_never_creates_flow() {
    let mut dp = plane();
    let now = Instant::now();
    let raw = icmp_echo_packet([10, 77, 0, 2], [10, 77, 0, 3], 0, 28);
    let delivery = route_a(&mut dp, &raw, now).expect("group ACL permits echo");
    assert!(delivery.reservation.is_none());
    dp.finish(delivery, EgressOutcome::Delivered, now);
    assert_eq!(dp.flow_counts(), (0, 0));
    let mut new = dp.config.clone();
    new.peer_mut("b").unwrap().group = Arc::new(Group {
        id: "other".into(),
        name: "other".into(),
        allowed_groups: vec![],
    });
    dp.reconcile(new);
    assert!(
        route_a(&mut dp, &raw, now + Duration::from_secs(1)).is_none(),
        "revoked ACL denies stateless echo"
    );
    assert_eq!(dp.flow_counts(), (0, 0));
}

#[test]
fn acl_is_directed_and_default_deny() {
    let a = Group {
        id: "a".into(),
        name: "A".into(),
        allowed_groups: vec!["b".into()],
    };
    let b = Group {
        id: "b".into(),
        name: "B".into(),
        allowed_groups: vec![],
    };
    assert!(group_allows(&a, &b));
    assert!(!group_allows(&b, &a));
    assert!(!group_allows(&a, &a));
}

#[test]
fn forward_authorization_is_independent_of_direct_group_acl() {
    let mut access = crate::model::ForwardAccess::Groups(vec!["a".into()]);
    assert!(access.allows("a"));
    assert!(!access.allows("other"));
    access = crate::model::ForwardAccess::AllPeers;
    assert!(access.allows("a"));
    assert!(access.allows("other"));
    assert!(access.allows(""));
    access = crate::model::ForwardAccess::default();
    assert!(!access.allows("a"));
}
