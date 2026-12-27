use super::*;

#[test]
fn tcp_fin_and_rst_use_fixed_close_grace_and_successful_delivery_only() {
    let mut flows = Flows::default();
    let source = peer("source", "10.77.0.2");
    let backend = peer("backend", "10.77.0.3");
    let tcp_forward = forward("tcp", 443);
    let udp_forward = forward("udp", 53);
    let now = t();
    let syn = packet(6, source.ip, 1234, flows.hub_ip, 443, 0x02);
    let (translated, reservation) = flows
        .prepare_forward_packet_test(&syn, &source, &tcp_forward, &backend, now)
        .unwrap();
    let snat = u16::from_be_bytes([translated[20], translated[21]]);
    flows.complete(reservation, true, now);
    let slot = *flows.by_forward.values().next().unwrap();
    let key = flows.entries[slot as usize]
        .as_ref()
        .unwrap()
        .forward
        .clone();

    // An undelivered FIN is not lifecycle state.
    let failed_fin = packet(6, source.ip, 1234, flows.hub_ip, 443, 0x11);
    let (_, reservation) = flows
        .prepare_forward_packet_test(
            &failed_fin,
            &source,
            &tcp_forward,
            &backend,
            now + Duration::from_secs(1),
        )
        .unwrap();
    flows.complete(reservation, false, now + Duration::from_secs(1));
    assert_eq!(
        flows.entries[slot as usize]
            .as_ref()
            .unwrap()
            .state
            .fin_directions(),
        0
    );

    // One successful FIN leaves the opposite direction available and uses normal idle timeout.
    let (_, reservation) = flows
        .prepare_forward_packet_test(
            &failed_fin,
            &source,
            &tcp_forward,
            &backend,
            now + Duration::from_secs(2),
        )
        .unwrap();
    flows.complete(reservation, true, now + Duration::from_secs(2));
    assert_eq!(
        flows.entries[slot as usize]
            .as_ref()
            .unwrap()
            .state
            .fin_directions(),
        1
    );
    let same_syn = packet(6, source.ip, 1234, flows.hub_ip, 443, 0x02);
    assert!(flows
        .prepare_forward_packet_test(
            &same_syn,
            &source,
            &tcp_forward,
            &backend,
            now + Duration::from_secs(3)
        )
        .is_none());
    assert!(flows
        .lookup_reply_test(
            &packet(
                6,
                "10.77.0.3".parse().unwrap(),
                443,
                flows.hub_ip,
                snat,
                0x10
            ),
            &backend,
            now + Duration::from_secs(40)
        )
        .is_some());

    // Prepare both directions before either completion, then complete in reverse order.
    let close_at = now + Duration::from_secs(41);
    let (_, initiator_fin) = flows
        .prepare_forward_packet_test(&failed_fin, &source, &tcp_forward, &backend, close_at)
        .unwrap();
    let reply_fin = packet(
        6,
        "10.77.0.3".parse().unwrap(),
        443,
        flows.hub_ip,
        snat,
        0x11,
    );
    let (_, _, reverse_fin) = flows
        .lookup_reply_test(&reply_fin, &backend, close_at)
        .unwrap();
    let (_, old_ack) = flows
        .prepare_forward_packet_test(
            &packet(6, source.ip, 1234, flows.hub_ip, 443, 0x10),
            &source,
            &tcp_forward,
            &backend,
            close_at,
        )
        .unwrap();
    flows.complete(
        reverse_fin.expect("connection reply reservation"),
        true,
        close_at,
    );
    flows.complete(initiator_fin, true, close_at);
    assert_eq!(
        flows.entries[slot as usize]
            .as_ref()
            .unwrap()
            .state
            .fin_directions(),
        3
    );
    assert_eq!(
        flows.entries[slot as usize]
            .as_ref()
            .unwrap()
            .state
            .closed_until(),
        Some(close_at + TCP_CLOSED_GRACE)
    );
    flows.complete(old_ack, true, close_at + Duration::from_secs(1));
    assert_eq!(
        flows.entries[slot as usize]
            .as_ref()
            .unwrap()
            .state
            .closed_until(),
        Some(close_at + TCP_CLOSED_GRACE)
    );
    assert!(flows
        .prepare_forward_packet_test(
            &same_syn,
            &source,
            &tcp_forward,
            &backend,
            close_at + Duration::from_secs(2)
        )
        .is_none());

    // Replays cannot extend the fixed grace deadline.
    let (_, _, reservation) = flows
        .lookup_reply_test(&reply_fin, &backend, close_at)
        .unwrap();
    flows.complete(
        reservation.expect("connection reply reservation"),
        true,
        close_at,
    );
    let retransmit_at = close_at + Duration::from_secs(20);
    let (_, _, reservation) = flows
        .lookup_reply_test(&reply_fin, &backend, retransmit_at)
        .unwrap();
    flows.complete(
        reservation.expect("connection reply reservation"),
        true,
        retransmit_at,
    );
    assert_eq!(
        flows.entries[slot as usize]
            .as_ref()
            .unwrap()
            .state
            .closed_until(),
        Some(close_at + TCP_CLOSED_GRACE)
    );
    assert!(flows
        .lookup_reply_test(&reply_fin, &backend, close_at + TCP_CLOSED_GRACE)
        .is_none());
    assert!(!flows.by_forward.contains_key(&key));

    // RST has the same grace; after expiry the TCP tuple can be initiated again and UDP quota is free.
    let rst_key_port = 1235;
    let rst_syn = packet(6, source.ip, rst_key_port, flows.hub_ip, 443, 0x02);
    let (_, reservation) = flows
        .prepare_forward_packet_test(
            &rst_syn,
            &source,
            &tcp_forward,
            &backend,
            close_at + TCP_CLOSED_GRACE,
        )
        .unwrap();
    flows.complete(reservation, true, close_at + TCP_CLOSED_GRACE);
    let rst = packet(6, source.ip, rst_key_port, flows.hub_ip, 443, 0x04);
    let rst_at = close_at + TCP_CLOSED_GRACE + Duration::from_secs(1);
    let (_, reservation) = flows
        .prepare_forward_packet_test(&rst, &source, &tcp_forward, &backend, rst_at)
        .unwrap();
    flows.complete(reservation, true, rst_at);
    let (rst_key, rst_slot) = flows
        .by_forward
        .iter()
        .find(|(key, _)| key.sport == rst_key_port)
        .map(|(k, &s)| (k.clone(), s))
        .unwrap();
    assert_eq!(
        flows.entries[rst_slot as usize]
            .as_ref()
            .unwrap()
            .state
            .closed_until(),
        Some(rst_at + TCP_CLOSED_GRACE)
    );
    assert!(flows
        .prepare_forward_packet_test(
            &rst_syn,
            &source,
            &tcp_forward,
            &backend,
            rst_at + Duration::from_secs(1)
        )
        .is_none());
    let rst_replay_at = rst_at + Duration::from_secs(20);
    let (_, reservation) = flows
        .prepare_forward_packet_test(&rst, &source, &tcp_forward, &backend, rst_replay_at)
        .unwrap();
    flows.complete(reservation, true, rst_replay_at);
    assert_eq!(
        flows.entries[rst_slot as usize]
            .as_ref()
            .unwrap()
            .state
            .closed_until(),
        Some(rst_at + TCP_CLOSED_GRACE)
    );
    let freed_at = rst_at + TCP_CLOSED_GRACE;
    flows.expire(freed_at);
    assert!(!flows.by_forward.contains_key(&rst_key));
    let new_syn = packet(6, source.ip, 1236, flows.hub_ip, 443, 0x02);
    assert!(flows
        .prepare_forward_packet_test(&new_syn, &source, &tcp_forward, &backend, freed_at)
        .is_some());
    let reused_tuple_syn = packet(6, source.ip, rst_key_port, flows.hub_ip, 443, 0x02);
    assert!(flows
        .prepare_forward_packet_test(&reused_tuple_syn, &source, &tcp_forward, &backend, freed_at)
        .is_some());
    let udp = packet(17, source.ip, 9999, flows.hub_ip, 53, 0);
    assert!(flows
        .prepare_forward_packet_test(&udp, &source, &udp_forward, &backend, freed_at)
        .is_some());
}

#[test]
fn stale_active_reservations_cannot_resurrect_or_replace_a_new_generation() {
    let source = peer("source", "10.77.0.2");
    let backend = peer("backend", "10.77.0.3");
    let f = forward("udp", 53);
    let now = t();
    let packet = packet(17, source.ip, 1234, "10.77.0.1".parse().unwrap(), 53, 0);

    for invalidation in [0, 1, 2] {
        let mut flows = Flows::default();
        let (_, first) = flows
            .prepare_forward_packet_test(&packet, &source, &f, &backend, now)
            .unwrap();
        flows.complete(first, true, now);
        let (_, stale) = flows
            .prepare_forward_packet_test(
                &packet,
                &source,
                &f,
                &backend,
                now + Duration::from_secs(1),
            )
            .unwrap();
        match invalidation {
            0 => flows.expire(now + UDP_IDLE),
            1 => flows.clear(),
            _ => {
                let empty = RoutingConfig::with_hub(flows.hub_ip);
                flows.reconcile(&empty, &empty)
            }
        }
        flows.complete(stale, true, now + UDP_IDLE);
        assert!(
            flows.active_count == 0 && flows.by_reverse.is_empty() && flows.peer_counts.is_empty()
        );
    }

    let mut flows = Flows::default();
    let (_, first) = flows
        .prepare_forward_packet_test(&packet, &source, &f, &backend, now)
        .unwrap();
    flows.complete(first, true, now);
    let (_, stale) = flows
        .prepare_forward_packet_test(&packet, &source, &f, &backend, now + Duration::from_secs(1))
        .unwrap();
    let old_generation = stale.generation;
    let old_snat = flows.active_flow().unwrap().reply.dport;
    flows.expire(now + UDP_IDLE);
    let (_, fresh) = flows
        .prepare_forward_packet_test(&packet, &source, &f, &backend, now + UDP_IDLE)
        .unwrap();
    let fresh_generation = fresh.generation;
    let fresh_snat = flows.pending.values().next().unwrap().reply.dport;
    assert_ne!(old_generation, fresh_generation);
    assert_ne!(old_snat, fresh_snat);
    flows.complete(fresh, true, now + UDP_IDLE);
    let count = flows.peer_counts.get(&source.id).copied();
    flows.complete(stale, true, now + UDP_IDLE + Duration::from_secs(1));
    let expected_key = FlowKey {
        peer: source.id.clone(),
        proto: 17,
        src: source.ip,
        sport: 1234,
        dst: flows.hub_ip,
        dport: 53,
    };
    let active_slot = flows.by_forward[&expected_key];
    assert_eq!(
        flows.entries[active_slot as usize]
            .as_ref()
            .unwrap()
            .generation,
        fresh_generation
    );
    assert_eq!(flows.by_reverse.len(), 1);
    assert_eq!(flows.active_flow().unwrap().reply.dport, fresh_snat);
    assert_eq!(flows.peer_counts.get(&source.id).copied(), count);
}

#[test]
fn timer_skips_early_sweeps_and_rechecks_after_refresh() {
    let mut flows = Flows::default();
    let now = t();
    let source = peer("source", "10.77.0.2");
    let target = peer("target", "10.77.0.3");
    let packet = packet(17, source.ip, 1000, target.ip, 9000, 0);
    let refresh = Duration::from_secs(10);
    for at in [now, now + refresh] {
        let (_, reservation) = flows
            .prepare_direct(packet.meta(), &source, &target, at)
            .unwrap();
        flows.complete(reservation, true, at);
        flows.expire(at);
    }
    assert_eq!(flows.expiry_scans, 0);
    flows.expire(now + UDP_IDLE);
    assert_eq!(flows.test_index_counts(), (1, 0, 1));
    let scans = flows.expiry_scans;
    flows.expire(now + UDP_IDLE + Duration::from_secs(1));
    assert_eq!(flows.expiry_scans, scans);
    flows.expire(now + UDP_IDLE + refresh);
    assert_eq!(flows.test_index_counts(), (0, 0, 0));
    assert_eq!(flows.test_state_counts(), (0, 0));
}
