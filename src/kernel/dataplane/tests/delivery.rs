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
        let request = dp.prepare(ingress(&dp, &raw), now).unwrap();
        assert!(dp.finish(request, EgressOutcome::Delivered, now).is_some());
        let mut reply = ipv4::test_packet([10, 77, 0, 3], [10, 77, 0, 2], false, false);
        reply[20..22].copy_from_slice(&5678u16.to_be_bytes());
        reply[22..24].copy_from_slice(&1234u16.to_be_bytes());
        reply[10..12].fill(0);
        let sum = crate::kernel::packet::checksum(&reply[..20]);
        reply[10..12].copy_from_slice(&sum.to_be_bytes());
        assert!(
            group_allows(
                dp.config.peers.get("b").unwrap().group.as_ref(),
                dp.config.peers.get("a").unwrap().group.as_ref()
            ),
            "reverse direct route is otherwise ACL-permitted"
        );
        let auth = dp.authenticated_peer("b").unwrap();
        let packet = dp.ingress(&auth, &reply).unwrap();
        let delivery = dp.prepare(packet, now).unwrap();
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
    let ingress = ingress(&dp, &raw);
    let source = dp.config.peers.get("a").unwrap().clone();
    let target = dp.config.peers.get("b").unwrap().clone();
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
        .prepare_direct(&ingress.packet, &source, &target, now)
        .unwrap();
    assert!(rewrite_reserved(
        &mut dp.flows,
        &ingress.packet,
        invalid_plan,
        Some(reservation),
        now,
    )
    .is_none());
    assert_eq!(dp.flow_counts(), (0, 0));
    assert_eq!(dp.flows.test_index_counts(), (0, 0, 0));
    let (_, retry_reservation) = dp
        .flows
        .prepare_direct(&ingress.packet, &source, &target, now)
        .expect("same tuple can be prepared again");
    dp.flows.complete(retry_reservation, false, now);

    let (_rewrite, reservation) = dp
        .flows
        .prepare_direct(&ingress.packet, &source, &target, now)
        .unwrap();
    dp.flows.complete(reservation, true, now);
    let before = dp.flows.test_active_observation().unwrap().0;
    let (_, reservation) = dp
        .flows
        .prepare_direct(
            &ingress.packet,
            &source,
            &target,
            now + Duration::from_secs(1),
        )
        .unwrap();
    assert!(rewrite_reserved(
        &mut dp.flows,
        &ingress.packet,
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
    fn tcp(
        src: [u8; 4],
        dst: [u8; 4],
        sport: u16,
        dport: u16,
        flags: u8,
        seq: u32,
        ack: u32,
    ) -> Vec<u8> {
        let mut raw = vec![0; 40];
        raw[0] = 0x45;
        raw[2..4].copy_from_slice(&40u16.to_be_bytes());
        raw[8] = 64;
        raw[9] = 6;
        raw[12..16].copy_from_slice(&src);
        raw[16..20].copy_from_slice(&dst);
        raw[20..22].copy_from_slice(&sport.to_be_bytes());
        raw[22..24].copy_from_slice(&dport.to_be_bytes());
        raw[24..28].copy_from_slice(&seq.to_be_bytes());
        raw[28..32].copy_from_slice(&ack.to_be_bytes());
        raw[32] = 0x50;
        raw[33] = flags;
        let mut pseudo = Vec::new();
        pseudo.extend_from_slice(&src);
        pseudo.extend_from_slice(&dst);
        pseudo.extend_from_slice(&[0, 6]);
        pseudo.extend_from_slice(&20u16.to_be_bytes());
        pseudo.extend_from_slice(&raw[20..]);
        let sum = crate::kernel::packet::checksum(&pseudo);
        raw[36..38].copy_from_slice(&sum.to_be_bytes());
        let sum = crate::kernel::packet::checksum(&raw[..20]);
        raw[10..12].copy_from_slice(&sum.to_be_bytes());
        raw
    }
    let mut dp = plane();
    let t0 = Instant::now();
    let a = [10, 77, 0, 2];
    let b = [10, 77, 0, 3];
    let syn = tcp(a, b, 1234, 443, 0x02, 100, 0);
    let syn_delivery = dp.prepare(ingress(&dp, &syn), t0).unwrap();
    dp.finish(syn_delivery, EgressOutcome::Delivered, t0);
    let syn_ack = tcp(b, a, 443, 1234, 0x12, 200, 101);
    let syn_ack_ingress = dp
        .ingress(&dp.authenticated_peer("b").unwrap(), &syn_ack)
        .unwrap();
    let syn_ack_delivery = dp
        .prepare(syn_ack_ingress, t0 + Duration::from_secs(1))
        .unwrap();
    dp.finish(
        syn_ack_delivery,
        EgressOutcome::Delivered,
        t0 + Duration::from_secs(1),
    );
    let ack = tcp(a, b, 1234, 443, 0x10, 101, 201);
    let ack_delivery = dp
        .prepare(ingress(&dp, &ack), t0 + Duration::from_secs(2))
        .unwrap();
    dp.finish(
        ack_delivery,
        EgressOutcome::Delivered,
        t0 + Duration::from_secs(2),
    );
    assert_eq!(dp.flow_counts(), (1, 0));
    let deadline = dp.flows.test_active_observation().unwrap().0;

    // An unrelated topology addition must not invalidate the established mapping.
    let mut unchanged = dp.config.clone();
    unchanged
        .peers
        .insert("c".into(), peer("c", [10, 77, 0, 4], 3));
    dp.reconcile(unchanged);
    assert_eq!(dp.flow_counts(), (1, 0));

    let icmp = ipv4::test_icmp_error(Ipv4Addr::from(b), Ipv4Addr::from(a), 3, 3, &syn);
    let related = dp
        .ingress(&dp.authenticated_peer("b").unwrap(), &icmp)
        .unwrap();
    let related_delivery = dp
        .prepare(related.clone(), t0 + Duration::from_secs(59))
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
    let source = revoked.peers.get_mut("a").unwrap();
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
        dp.prepare(related, t0 + Duration::from_secs(60)).is_none(),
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
    let mut raw = vec![0; 28];
    raw[0] = 0x45;
    raw[2..4].copy_from_slice(&28u16.to_be_bytes());
    raw[8] = 64;
    raw[9] = 1;
    raw[12..16].copy_from_slice(&[10, 77, 0, 2]);
    raw[16..20].copy_from_slice(&[10, 77, 0, 3]);
    raw[20] = 8;
    let sum = crate::kernel::packet::checksum(&raw[20..]);
    raw[22..24].copy_from_slice(&sum.to_be_bytes());
    let sum = crate::kernel::packet::checksum(&raw[..20]);
    raw[10..12].copy_from_slice(&sum.to_be_bytes());
    let ingress = ingress(&dp, &raw);
    let delivery = dp
        .prepare(ingress.clone(), now)
        .expect("group ACL permits echo");
    assert!(delivery.reservation.is_none());
    dp.finish(delivery, EgressOutcome::Delivered, now);
    assert_eq!(dp.flow_counts(), (0, 0));
    let mut new = dp.config.clone();
    new.peers.get_mut("b").unwrap().group = Arc::new(Group {
        id: "other".into(),
        name: "other".into(),
        allowed_groups: vec![],
    });
    dp.reconcile(new);
    assert!(
        dp.prepare(ingress, now + Duration::from_secs(1)).is_none(),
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
