use super::*;

#[test]
fn direct_retry_reuses_validated_packet_storage() {
    let mut dp = plane();
    let now = Instant::now();
    let raw = request();
    let original = raw.as_ptr();
    let packet = dp
        .ingress(&dp.authenticated_peer("a").unwrap(), raw)
        .unwrap();
    assert_eq!(packet.packet.bytes().as_ptr(), original);
    let first = dp.prepare(packet, now).unwrap();
    assert_eq!(first.bytes().as_ptr(), original);
    dp.finish(first, EgressOutcome::NotReady, now);
    let mut remaining = dp.pending_len();
    let retry = dp.prepare_retry(&mut remaining, now).unwrap();
    assert_eq!(retry.bytes().as_ptr(), original);
    let delivered = dp.finish(retry, EgressOutcome::Delivered, now).unwrap();
    assert_eq!(delivered.bytes, request().len() as u64);
    assert_eq!(dp.pending_counts(), (0, 0));
}

#[test]
fn pending_is_bounded_expires_and_ttl_is_decremented_only_on_ingress() {
    let mut dp = plane();
    let raw = request();
    let now = Instant::now();
    for _ in 0..=PENDING_LIMIT {
        let prepared = dp.prepare(ingress(&dp, &raw), now).unwrap();
        assert_eq!(prepared.bytes()[8], 63);
        dp.finish(prepared, EgressOutcome::NotReady, now);
    }
    assert_eq!(
        dp.pending_counts(),
        (PENDING_LIMIT, PENDING_LIMIT * raw.len())
    );
    let mut remaining = dp.pending_len();
    let retry = dp
        .prepare_retry(&mut remaining, now + Duration::from_secs(1))
        .unwrap();
    assert_eq!(retry.bytes()[8], 63, "retry must not decrement TTL again");
    dp.finish(retry, EgressOutcome::NotReady, now + Duration::from_secs(1));
    let mut remaining = usize::MAX;
    assert!(dp
        .prepare_retry(&mut remaining, now + Duration::from_secs(4))
        .is_none());
    assert_eq!(dp.pending_counts(), (0, 0));
}

#[test]
fn retry_target_filter_preserves_unrelated_pending_without_preparing_it() {
    let mut dp = plane();
    let now = Instant::now();
    let raw = request();
    let prepared = dp.prepare(ingress(&dp, &raw), now).unwrap();
    dp.finish(prepared, EgressOutcome::NotReady, now);
    let deadline = dp.pending.iter().next().unwrap().deadline;
    let counts = dp.flow_counts();
    let mut remaining = dp.pending_len();

    assert!(dp
        .prepare_retry_for_target(&mut remaining, now + Duration::from_millis(1), Some("a"))
        .is_none());
    assert_eq!(remaining, 0);
    assert_eq!(dp.pending_counts(), (1, raw.len()));
    assert_eq!(dp.pending_queue_bytes(), raw.len());
    assert_eq!(dp.pending.iter().next().unwrap().deadline, deadline);
    assert_eq!(dp.flow_counts(), counts);

    let mut remaining = dp.pending_len();
    let retry = dp
        .prepare_retry_for_target(&mut remaining, now + Duration::from_millis(1), Some("b"))
        .expect("matching target retry should be prepared");
    assert_eq!(retry.target_id(), "b");
    assert_eq!(retry.bytes()[8], 63, "retry must not decrement TTL again");
    assert_eq!(dp.pending_counts(), (0, 0));
}

#[test]
fn stale_authenticated_identity_and_pending_route_provenance_are_rejected() {
    let mut dp = plane();
    let raw = request();
    let auth = dp.authenticated_peer("a").unwrap();
    let prepared = dp
        .prepare(dp.ingress(&auth, &raw).unwrap(), Instant::now())
        .unwrap();
    dp.finish(prepared, EgressOutcome::NotReady, Instant::now());
    let mut new = dp.config.clone();
    new.peers.insert("b".into(), peer("b", [10, 77, 0, 4], 2));
    new.by_ip.remove(&Ipv4Addr::new(10, 77, 0, 3));
    new.by_ip.insert(Ipv4Addr::new(10, 77, 0, 4), "b".into());
    dp.reconcile(new);
    assert_eq!(dp.pending_counts(), (0, 0));
    assert!(
        dp.ingress(&auth, &raw).is_some(),
        "unchanged authenticated source remains valid"
    );
    let stale = dp.authenticated_peer("b").unwrap();
    let mut changed = dp.config.clone();
    changed
        .peers
        .insert("b".into(), peer("b", [10, 77, 0, 5], 9));
    dp.reconcile(changed);
    assert!(dp.ingress(&stale, &raw).is_none());
}

#[test]
fn pending_deadline_is_not_extended_by_retries() {
    let mut dp = plane();
    let raw = request();
    let now = Instant::now();
    let prepared = dp.prepare(ingress(&dp, &raw), now).unwrap();
    dp.finish(prepared, EgressOutcome::NotReady, now);
    for secs in [1, 2] {
        let mut remaining = dp.pending_len();
        let retry = dp
            .prepare_retry(&mut remaining, now + Duration::from_secs(secs))
            .unwrap();
        dp.finish(
            retry,
            EgressOutcome::NotReady,
            now + Duration::from_secs(secs),
        );
    }
    assert_eq!(dp.pending_counts(), (1, raw.len()));
    let mut remaining = dp.pending_len();
    let retry = dp
        .prepare_retry(&mut remaining, now + Duration::from_millis(2999))
        .expect("delivery remains live until original deadline");
    dp.finish(
        retry,
        EgressOutcome::NotReady,
        now + Duration::from_millis(2999),
    );
    assert_eq!(dp.pending_counts(), (1, raw.len()));
    let mut remaining = dp.pending_len();
    assert!(dp
        .prepare_retry(&mut remaining, now + Duration::from_secs(3))
        .is_none());
    assert_eq!(dp.pending_counts(), (0, 0));
}

#[test]
fn pending_count_and_byte_limits_are_independent() {
    let mut count_plane = plane();
    let now = Instant::now();
    for _ in 0..=PENDING_LIMIT {
        let mut raw = request();
        raw[9] = 1;
        raw[20] = 8;
        raw[21] = 0;
        raw[22..24].fill(0);
        let icmp_sum = crate::kernel::packet::checksum(&raw[20..]);
        raw[22..24].copy_from_slice(&icmp_sum.to_be_bytes());
        raw[10..12].fill(0);
        let ip_sum = crate::kernel::packet::checksum(&raw[..20]);
        raw[10..12].copy_from_slice(&ip_sum.to_be_bytes());
        let ingress = ingress(&count_plane, &raw);
        let prepared = count_plane.prepare(ingress, now).unwrap();
        count_plane.finish(prepared, EgressOutcome::NotReady, now);
    }
    assert_eq!(
        count_plane.pending_counts(),
        (PENDING_LIMIT, PENDING_LIMIT * 28)
    );

    let mut byte_plane = plane();
    let mut accepted_bytes = 0;
    let mut accepted = 0;
    for port in 0..32u16 {
        let mut raw = vec![0; 65535];
        raw[0] = 0x45;
        raw[2..4].copy_from_slice(&65535u16.to_be_bytes());
        raw[8] = 64;
        raw[9] = 17;
        raw[12..16].copy_from_slice(&[10, 77, 0, 2]);
        raw[16..20].copy_from_slice(&[10, 77, 0, 3]);
        raw[20..22].copy_from_slice(&port.to_be_bytes());
        raw[22..24].copy_from_slice(&5678u16.to_be_bytes());
        raw[24..26].copy_from_slice(&65515u16.to_be_bytes());
        let sum = crate::kernel::packet::checksum(&raw[..20]);
        raw[10..12].copy_from_slice(&sum.to_be_bytes());
        let ingress = ingress(&byte_plane, &raw);
        let prepared = byte_plane.prepare(ingress, now).unwrap();
        byte_plane.finish(prepared, EgressOutcome::NotReady, now);
        if byte_plane.pending_len() == accepted + 1 {
            accepted += 1;
            accepted_bytes += raw.len();
        }
    }
    assert!(accepted < PENDING_LIMIT && accepted_bytes <= PENDING_BYTES);
    assert!(
        accepted_bytes + 65535 > PENDING_BYTES,
        "byte limit, not count limit, rejected the next packet"
    );
    assert_eq!(byte_plane.pending_counts(), (accepted, accepted_bytes));
    assert_eq!(
        byte_plane.flow_counts(),
        (0, 0),
        "NotReady rolls back all active/pending flow and quota state"
    );
}

#[test]
fn retry_batch_budget_counts_discarded_items_and_delivers_following_live_item() {
    let mut dp = plane();
    let now = Instant::now();
    let raw = request();
    let valid_stamp = RouteStamp {
        source_id: "a".into(),
        source_key: dp.config.peers["a"].key_identity(),
        source_ip: dp.config.peers["a"].ip,
        target_id: "b".into(),
        target_key: dp.config.peers["b"].key_identity(),
        target_ip: dp.config.peers["b"].ip,
        origin: RouteOrigin::Direct,
    };
    let live = ingress(&dp, &raw);

    // Build three independent discard cases ahead of the valid queue item.
    // They are observations only: none owns a flow reservation.
    let expired = PendingPacket {
        ingress: live.clone(),
        stamp: valid_stamp.clone(),
        deadline: now,
    };
    let mut bad_stamp = valid_stamp.clone();
    bad_stamp.target_ip = Ipv4Addr::new(10, 77, 0, 99);
    let bad_provenance = PendingPacket {
        ingress: live.clone(),
        stamp: bad_stamp,
        deadline: now + PENDING_TTL,
    };
    let icmp_raw = ipv4::test_icmp_error(
        Ipv4Addr::new(10, 77, 0, 2),
        Ipv4Addr::new(10, 77, 0, 3),
        3,
        3,
        &raw,
    );
    let icmp_ingress = dp
        .ingress(&dp.authenticated_peer("a").unwrap(), &icmp_raw)
        .unwrap();
    let cannot_prepare = PendingPacket {
        ingress: icmp_ingress,
        stamp: valid_stamp,
        deadline: now + PENDING_TTL,
    };
    for item in [expired, bad_provenance, cannot_prepare] {
        dp.pending.enqueue(item);
    }
    let live_delivery = dp.prepare(live, now).unwrap();
    dp.finish(live_delivery, EgressOutcome::NotReady, now);

    let mut remaining = 4;
    let delivery = dp
        .prepare_retry(&mut remaining, now + Duration::from_millis(1))
        .expect("the live item must be prepared in the same batch after three discards");
    assert_eq!(remaining, 0, "each popped entry consumes budget");
    assert_eq!(dp.pending_len(), 0);
    assert_eq!(
        delivery.bytes()[8],
        63,
        "retry does not decrement TTL a second time"
    );
    dp.finish(
        delivery,
        EgressOutcome::NotReady,
        now + Duration::from_millis(1),
    );
    assert_eq!(
        dp.pending_counts(),
        (1, raw.len()),
        "NotReady requeues one original copy only"
    );
    assert_eq!(
        dp.flow_counts(),
        (0, 0),
        "retry does not retain flow reservations"
    );
}

#[test]
fn pending_deadline_is_preserved_at_2999ms_and_expires_at_three_seconds() {
    let mut dp = plane();
    let now = Instant::now();
    let raw = request();
    let prepared = dp.prepare(ingress(&dp, &raw), now).unwrap();
    dp.finish(prepared, EgressOutcome::NotReady, now);
    for at in [
        Duration::from_secs(1),
        Duration::from_secs(2),
        Duration::from_millis(2999),
    ] {
        let mut remaining = dp.pending_len();
        let retry = dp
            .prepare_retry(&mut remaining, now + at)
            .expect("must remain live before original deadline");
        dp.finish(retry, EgressOutcome::NotReady, now + at);
    }
    assert_eq!(dp.pending_counts(), (1, raw.len()));
    let mut remaining = dp.pending_len();
    assert!(dp
        .prepare_retry(&mut remaining, now + Duration::from_secs(3))
        .is_none());
    assert_eq!(dp.pending_counts(), (0, 0));
}
