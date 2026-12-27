use super::*;

#[test]
fn tcp_handshake_completion_and_idle_boundaries_for_direct_and_forward_flows() {
    let a = peer("a", "10.77.0.2");
    let b = peer("b", "10.77.0.3");
    let now = t();
    for forwarded in [false, true] {
        let mut flows = Flows::default();
        let f = forward("tcp", 443);
        let frontend = if forwarded { flows.hub_ip } else { b.ip };
        let syn = tcp_numbers(packet(6, a.ip, 1234, frontend, 443, 2), u32::MAX, 0);
        let (wire, r) = if forwarded {
            flows.prepare_forward_packet_test(&syn, &a, &f, &b, now)
        } else {
            flows.prepare_direct_test(&syn, &a, &b, now)
        }
        .unwrap();
        flows.complete(r, true, now);
        let return_ip = if forwarded { flows.hub_ip } else { a.ip };
        let return_port = u16::from_be_bytes([wire[20], wire[21]]);
        let syn_ack = tcp_numbers(packet(6, b.ip, 443, return_ip, return_port, 0x12), 200, 0);
        let ack = tcp_numbers(packet(6, a.ip, 1234, frontend, 443, 0x10), 0, 201);
        let prepare = |flows: &mut Flows, packet: &Packet<'_>, at| {
            if forwarded {
                flows.prepare_forward_packet_test(packet, &a, &f, &b, at)
            } else {
                flows.prepare_direct_test(packet, &a, &b, at)
            }
        };
        // A stray ACK before SYN/ACK cannot establish the connection.
        let (_, r) = prepare(&mut flows, &ack, now).unwrap();
        flows.complete(r, true, now);
        assert!(matches!(
            flows.active_flow().unwrap().state.tcp_state(),
            Some(TcpState::SynSent { .. })
        ));
        let (_, _, r) = flows.lookup_reply_test(&syn_ack, &b, now).unwrap();
        flows.complete(r.expect("connection reply reservation"), false, now);
        assert!(matches!(
            flows.active_flow().unwrap().state.tcp_state(),
            Some(TcpState::SynSent { .. })
        ));
        let (_, _, r) = flows.lookup_reply_test(&syn_ack, &b, now).unwrap();
        flows.complete(r.expect("connection reply reservation"), true, now);
        assert!(matches!(
            flows.active_flow().unwrap().state.tcp_state(),
            Some(TcpState::SynReceived { .. })
        ));
        assert_eq!(
            flows.active_flow().unwrap().deadline(),
            now + TCP_HANDSHAKE_IDLE
        );
        let wrong_ack = tcp_numbers(ack.clone_owned(), 0, 202);
        let (_, r) = prepare(&mut flows, &wrong_ack, now).unwrap();
        flows.complete(r, true, now);
        assert!(matches!(
            flows.active_flow().unwrap().state.tcp_state(),
            Some(TcpState::SynReceived { .. })
        ));
        let (_, r) = prepare(&mut flows, &ack, now).unwrap();
        flows.complete(r, false, now);
        assert!(matches!(
            flows.active_flow().unwrap().state.tcp_state(),
            Some(TcpState::SynReceived { .. })
        ));
        let (_, r) = prepare(&mut flows, &ack, now).unwrap();
        flows.complete(r, true, now);
        assert_eq!(
            flows.active_flow().unwrap().state.tcp_state(),
            Some(TcpState::Established)
        );
        assert!(prepare(&mut flows, &ack, now + Duration::from_secs(301)).is_some());
        assert!(prepare(
            &mut flows,
            &ack,
            now + TCP_ESTABLISHED_IDLE - Duration::from_secs(1)
        )
        .is_some());
        assert!(prepare(&mut flows, &ack, now + TCP_ESTABLISHED_IDLE).is_none());
        assert!(flows.by_reverse.is_empty());
        assert!(flows.peer_counts.is_empty());
    }
}

#[test]
fn tcp_tfo_responder_data_extends_syn_received_window_for_direct_and_forward() {
    let a = peer("a", "10.77.0.2");
    let b = peer("b", "10.77.0.3");
    let now = t();
    for forwarded in [false, true] {
        for responder_next in [201u32, u32::MAX - 49] {
            let mut flows = Flows::default();
            let f = forward("tcp", 443);
            let frontend = if forwarded { flows.hub_ip } else { b.ip };
            let syn = tcp_numbers(
                tcp_payload(packet(6, a.ip, 1234, frontend, 443, 2), 9),
                100,
                0,
            );
            let (wire, reservation) = if forwarded {
                flows.prepare_forward_packet_test(&syn, &a, &f, &b, now)
            } else {
                flows.prepare_direct_test(&syn, &a, &b, now)
            }
            .unwrap();
            flows.complete(reservation, true, now);
            let return_ip = if forwarded { flows.hub_ip } else { a.ip };
            let return_port = u16::from_be_bytes([wire[20], wire[21]]);
            let syn_ack = tcp_numbers(
                packet(6, b.ip, 443, return_ip, return_port, 0x12),
                responder_next.wrapping_sub(1),
                110,
            );
            let (_, _, reservation) = flows.lookup_reply_test(&syn_ack, &b, now).unwrap();
            flows.complete(reservation.unwrap(), true, now);

            let responder_data = tcp_numbers(
                tcp_payload(packet(6, b.ip, 443, return_ip, return_port, 0x18), 100),
                responder_next,
                110,
            );
            let responder_end = responder_next.wrapping_add(100);
            let final_ack = tcp_numbers(
                packet(6, a.ip, 1234, frontend, 443, 0x10),
                110,
                responder_end,
            );
            let reservation = if forwarded {
                flows.prepare_forward_packet_test(&final_ack, &a, &f, &b, now)
            } else {
                flows.prepare_direct_test(&final_ack, &a, &b, now)
            }
            .unwrap()
            .1;
            flows.complete(reservation, true, now);
            assert!(
                matches!(flows.active_flow().unwrap().state.tcp_state(), Some(TcpState::SynReceived { responder_end: end, .. }) if end == responder_next)
            );

            let (_, _, reservation) = flows.lookup_reply_test(&responder_data, &b, now).unwrap();
            flows.complete(reservation.unwrap(), false, now);
            let reservation = if forwarded {
                flows.prepare_forward_packet_test(&final_ack, &a, &f, &b, now)
            } else {
                flows.prepare_direct_test(&final_ack, &a, &b, now)
            }
            .unwrap()
            .1;
            flows.complete(reservation, true, now);
            assert!(
                matches!(flows.active_flow().unwrap().state.tcp_state(), Some(TcpState::SynReceived { responder_end: end, .. }) if end == responder_next)
            );

            let (_, _, reservation) = flows.lookup_reply_test(&responder_data, &b, now).unwrap();
            flows.complete(reservation.unwrap(), true, now);
            assert!(
                matches!(flows.active_flow().unwrap().state.tcp_state(), Some(TcpState::SynReceived { responder_next: base, responder_end: end, .. }) if base == responder_next && end == responder_end)
            );

            let oversized_ack =
                tcp_numbers(final_ack.clone_owned(), 110, responder_end.wrapping_add(1));
            let reservation = if forwarded {
                flows.prepare_forward_packet_test(&oversized_ack, &a, &f, &b, now)
            } else {
                flows.prepare_direct_test(&oversized_ack, &a, &b, now)
            }
            .unwrap()
            .1;
            flows.complete(reservation, true, now);
            assert!(matches!(
                flows.active_flow().unwrap().state.tcp_state(),
                Some(TcpState::SynReceived { .. })
            ));

            let reservation = if forwarded {
                flows.prepare_forward_packet_test(&final_ack, &a, &f, &b, now)
            } else {
                flows.prepare_direct_test(&final_ack, &a, &b, now)
            }
            .unwrap()
            .1;
            flows.complete(reservation, true, now);
            assert_eq!(
                flows.active_flow().unwrap().state.tcp_state(),
                Some(TcpState::Established)
            );
            flows.expire(now + Duration::from_secs(301));
            assert_eq!(flows.active_count, 1);
        }
    }
}

#[test]
fn incomplete_tcp_expires_at_sixty_seconds_and_successful_activity_refreshes_it() {
    let a = peer("a", "10.77.0.2");
    let b = peer("b", "10.77.0.3");
    let now = t();
    for syn_ack_seen in [false, true] {
        let mut flows = Flows::default();
        let syn = packet(6, a.ip, 1234, b.ip, 443, 2);
        let (_, r) = flows.prepare_direct_test(&syn, &a, &b, now).unwrap();
        flows.complete(r, true, now);
        if syn_ack_seen {
            let syn_ack = tcp_numbers(packet(6, b.ip, 443, a.ip, 1234, 0x12), 200, 1);
            let (_, _, r) = flows.lookup_reply_test(&syn_ack, &b, now).unwrap();
            flows.complete(r.expect("connection reply reservation"), true, now);
        }
        flows.expire(now + TCP_HANDSHAKE_IDLE - Duration::from_secs(1));
        assert_eq!(flows.active_count, 1);
        flows.expire(now + TCP_HANDSHAKE_IDLE);
        assert_eq!(flows.active_count, 0);
        assert!(flows.peer_counts.is_empty());
    }
    let mut flows = Flows::default();
    let syn = packet(6, a.ip, 1234, b.ip, 443, 2);
    let (_, r) = flows.prepare_direct_test(&syn, &a, &b, now).unwrap();
    flows.complete(r, true, now);
    let (_, r) = flows
        .prepare_direct_test(&syn, &a, &b, now + Duration::from_secs(59))
        .unwrap();
    flows.complete(r, true, now + Duration::from_secs(59));
    flows.expire(now + Duration::from_secs(60));
    assert_eq!(flows.active_count, 1);
    flows.expire(now + Duration::from_secs(119));
    assert_eq!(flows.active_count, 0);
}

#[test]
fn tcp_syn_payload_can_be_accepted_or_declined_without_losing_establishment() {
    let a = peer("a", "10.77.0.2");
    let b = peer("b", "10.77.0.3");
    let now = t();
    for accepted in [false, true] {
        let syn = tcp_numbers(packet(6, a.ip, 1234, b.ip, 443, 2), 100, 0);
        let mut bytes = syn.bytes().to_vec();
        bytes.extend_from_slice(b"fast open");
        let len = bytes.len() as u16;
        bytes[2..4].copy_from_slice(&len.to_be_bytes());
        bytes[10..12].fill(0);
        bytes[36..38].fill(0);
        let sum = checksum(&bytes[..20]);
        bytes[10..12].copy_from_slice(&sum.to_be_bytes());
        let sum = ipv4::transport_checksum(syn.meta().src, syn.meta().dst, 6, &bytes[20..]);
        bytes[36..38].copy_from_slice(&sum.to_be_bytes());
        let syn = Packet::validate_forwarded(&bytes).unwrap();
        let mut flows = Flows::default();
        let (_, r) = flows.prepare_direct_test(&syn, &a, &b, now).unwrap();
        flows.complete(r, true, now);
        let client_next = if accepted { 110 } else { 101 };
        let syn_ack = tcp_numbers(packet(6, b.ip, 443, a.ip, 1234, 0x12), 200, client_next);
        let (_, _, r) = flows.lookup_reply_test(&syn_ack, &b, now).unwrap();
        flows.complete(r.expect("connection reply reservation"), true, now);
        let ack = tcp_numbers(packet(6, a.ip, 1234, b.ip, 443, 0x10), client_next, 201);
        let (_, r) = flows.prepare_direct_test(&ack, &a, &b, now).unwrap();
        flows.complete(r, true, now);
        assert_eq!(
            flows.active_flow().unwrap().state.tcp_state(),
            Some(TcpState::Established)
        );
        flows.expire(now + Duration::from_secs(301));
        assert_eq!(flows.active_count, 1);
    }
}

mod tfo_tests {
    use super::*;

    fn state(base: u32, end: u32) -> TcpFlowState {
        TcpFlowState {
            handshake: TcpState::SynReceived {
                initiator_next: 110,
                responder_next: base,
                responder_end: end,
            },
            fin_directions: 0,
            closed_until: None,
        }
    }

    fn deliver_data(state: &mut TcpFlowState, seq: u32, len: u32) {
        state.on_delivered(
            TcpSegment {
                flags: 0x18,
                seq,
                ack: 110,
                payload_len: len,
            },
            false,
            std::time::Instant::now(),
        );
    }

    fn responder_end(state: TcpFlowState) -> u32 {
        match state.handshake {
            TcpState::SynReceived { responder_end, .. } => responder_end,
            other => panic!("expected SynReceived, got {other:?}"),
        }
    }

    #[test]
    fn tcp_tfo_responder_data_extends_only_contiguous_acknowledged_range() {
        let mut state = state(201, 201);
        deliver_data(&mut state, 201, 100);
        assert_eq!(responder_end(state), 301);
        deliver_data(&mut state, 201, 100);
        assert_eq!(responder_end(state), 301);
        deliver_data(&mut state, 251, 100);
        assert_eq!(responder_end(state), 351);
        deliver_data(&mut state, 361, 10);
        assert_eq!(responder_end(state), 351);

        state.on_delivered(
            TcpSegment {
                flags: 0x10,
                seq: 110,
                ack: 371,
                payload_len: 0,
            },
            true,
            std::time::Instant::now(),
        );
        assert!(matches!(state.handshake, TcpState::SynReceived { .. }));
        deliver_data(&mut state, 351, 10);
        assert_eq!(responder_end(state), 361);
        state.on_delivered(
            TcpSegment {
                flags: 0x10,
                seq: 110,
                ack: 371,
                payload_len: 0,
            },
            true,
            std::time::Instant::now(),
        );
        assert!(matches!(state.handshake, TcpState::SynReceived { .. }));
        deliver_data(&mut state, 361, 10);
        assert_eq!(responder_end(state), 371);
        state.on_delivered(
            TcpSegment {
                flags: 0x10,
                seq: 110,
                ack: 371,
                payload_len: 0,
            },
            true,
            std::time::Instant::now(),
        );
        assert_eq!(state.handshake, TcpState::Established);
    }

    #[test]
    fn tcp_tfo_responder_data_sequence_wrap_and_half_space_are_bounded() {
        let base = u32::MAX - 49;
        let mut wrapped = state(base, base);
        deliver_data(&mut wrapped, base, 100);
        assert_eq!(responder_end(wrapped), 50);
        wrapped.on_delivered(
            TcpSegment {
                flags: 0x10,
                seq: 110,
                ack: 51,
                payload_len: 0,
            },
            true,
            std::time::Instant::now(),
        );
        assert!(matches!(wrapped.handshake, TcpState::SynReceived { .. }));
        wrapped.on_delivered(
            TcpSegment {
                flags: 0x10,
                seq: 110,
                ack: 50,
                payload_len: 0,
            },
            true,
            std::time::Instant::now(),
        );
        assert_eq!(wrapped.handshake, TcpState::Established);

        let base = 500u32;
        let end = base.wrapping_add((1 << 31) - 1);
        let mut half_space = state(base, end);
        deliver_data(&mut half_space, end, 1);
        assert_eq!(responder_end(half_space), end);

        let end = base.wrapping_add(1 << 31);
        let mut half_space = state(base, end);
        deliver_data(&mut half_space, base, 1);
        assert_eq!(responder_end(half_space), end);
    }

    #[test]
    fn tcp_tfo_ack_syn_fin_rst_and_half_space_data_do_not_extend_range() {
        for (flags, payload_len) in [(0x10, 0), (0x12, 100), (0x11, 100), (0x14, 100)] {
            let mut state = state(201, 201);
            state.on_delivered(
                TcpSegment {
                    flags,
                    seq: 201,
                    ack: 110,
                    payload_len,
                },
                false,
                std::time::Instant::now(),
            );
            assert_eq!(responder_end(state), 201);
        }
        let mut state = state(201, 201);
        deliver_data(&mut state, 201, 0);
        assert_eq!(responder_end(state), 201);
    }
}
