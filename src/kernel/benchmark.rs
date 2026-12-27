//! Repeatable, opt-in release-mode routing baseline. No sockets or production state.
use super::{
    dataplane::DataPlane,
    test_support::{
        icmp_echo_packet, model_forward, model_group, model_peer, tcp_seq_ack_packet,
        transport_packet,
    },
    CompiledSnapshot, EgressOutcome,
};
use crate::model::{NetworkSettings, NetworkSnapshot};
use std::{hint::black_box, net::Ipv4Addr, time::Instant};

fn plane(peers: usize, forwards: usize) -> DataPlane {
    let raw = NetworkSnapshot {
        psks: Default::default(),
        revision: 0,
        settings: Some(NetworkSettings {
            subnet: "10.77.0.0/24".into(),
            endpoint: "localhost:51820".into(),
            persistent_keepalive: 25,
        }),
        groups: vec![model_group("g", &["g"])],
        peers: (0..peers)
            .map(|i| {
                let mut key = [0u8; 32];
                key[..8].copy_from_slice(&(i as u64 + 1).to_le_bytes());
                model_peer(&format!("p{i}"), &format!("10.77.0.{}", i + 2), "g", key)
            })
            .collect(),
        forwards: (0..forwards)
            .map(|i| {
                let port = (10_000 + i) as u16;
                model_forward(
                    &format!("f{i}"),
                    if i % 2 == 0 { "udp" } else { "tcp" },
                    &format!("p{}", peers - 1),
                    port,
                    port,
                    &["g"],
                )
            })
            .collect(),
    };
    let c = CompiledSnapshot::try_from(raw).unwrap();
    let mut dp = DataPlane::default();
    dp.reconcile(c.routing);
    dp
}

fn packet(
    protocol: u8,
    size: usize,
    source: Ipv4Addr,
    target: Ipv4Addr,
    sport: u16,
    dport: u16,
) -> Vec<u8> {
    match protocol {
        1 => icmp_echo_packet(source.octets(), target.octets(), sport, size),
        6 => tcp_seq_ack_packet(
            source.octets(),
            target.octets(),
            sport,
            dport,
            1,
            0,
            2,
            &vec![0u8; size - 40],
        ),
        _ => transport_packet(
            protocol,
            source.octets(),
            target.octets(),
            sport,
            dport,
            0,
            &vec![0u8; size - 28],
        ),
    }
}

#[test]
#[ignore = "performance baseline; run cargo test --release -- --ignored kernel::benchmark::baseline --nocapture"]
fn baseline() {
    assert!(
        !black_box(cfg!(debug_assertions)),
        "Performance results require --release"
    );
    let iterations = 50_000;
    for peers in [1, 32, 128, 253] {
        for size in [64, 512, 1280, 1420] {
            for (name, protocol) in [("icmp", 1), ("tcp", 6), ("udp", 17)] {
                for mode in ["direct", "forward"] {
                    if mode == "forward" && protocol == 1 {
                        continue;
                    }
                    let forwards = if mode == "forward" { 1024 } else { 0 };
                    let mut dp = plane(peers, forwards);
                    let source = dp.authenticated_peer("p0").unwrap();
                    let target = if mode == "forward" {
                        Ipv4Addr::new(10, 77, 0, 1)
                    } else {
                        Ipv4Addr::new(10, 77, 0, (peers + 1) as u8)
                    };
                    let port = if mode == "forward" {
                        if protocol == 6 {
                            11023
                        } else {
                            11022
                        }
                    } else {
                        8080
                    };
                    let p = packet(
                        protocol,
                        size,
                        Ipv4Addr::new(10, 77, 0, 2),
                        target,
                        1234,
                        port,
                    );
                    let mut buf = vec![0u8; size];
                    let now = Instant::now();
                    // Warm all paths and commit a flow before measuring repeated traffic.
                    for _ in 0..1000 {
                        buf.copy_from_slice(&p);
                        let delivery = dp.route_in_place(&source, &mut buf, now).unwrap();
                        assert!(dp.finish(delivery, EgressOutcome::Delivered, now).is_some());
                    }
                    let mut latency = Vec::with_capacity(iterations);
                    let start = Instant::now();
                    for _ in 0..iterations {
                        let sample = Instant::now();
                        buf.copy_from_slice(black_box(&p));
                        let delivery = dp
                            .route_in_place(black_box(&source), &mut buf, now)
                            .unwrap();
                        black_box(dp.finish(delivery, EgressOutcome::Delivered, now).unwrap());
                        latency.push(sample.elapsed().as_nanos() as u64);
                    }
                    let elapsed = start.elapsed().as_secs_f64();
                    latency.sort_unstable();
                    println!(
                        "BENCH {}",
                        serde_json::json!({"kind":"routing","peers":peers,"protocol":name,"packet_bytes":size,"mode":mode,"forwards":forwards,"iterations":iterations,"packets_per_second":iterations as f64/elapsed,"inner_mbit_per_second":iterations as f64*size as f64*8.0/elapsed/1e6,"p50_ns":latency[iterations/2],"p95_ns":latency[iterations*95/100],"p99_ns":latency[iterations*99/100]})
                    );
                }
            }
        }
    }
    // Hit both the 256-per-peer and 16,384-global flow boundaries with unique UDP tuples.
    for peers in [1, 32, 128, 253] {
        let mut dp = plane(peers, 0);
        let now = Instant::now();
        let start = Instant::now();
        let mut accepted = 0;
        let mut rejected = 0;
        for i in 0..peers {
            let source = dp.authenticated_peer(&format!("p{i}")).unwrap();
            for port in 1..=257 {
                let mut p = packet(
                    17,
                    64,
                    Ipv4Addr::new(10, 77, 0, (i + 2) as u8),
                    Ipv4Addr::new(10, 77, 0, 2),
                    port,
                    8080,
                );
                if let Some(delivery) = dp.route_in_place(&source, &mut p, now) {
                    if dp.finish(delivery, EgressOutcome::Delivered, now).is_some() {
                        accepted += 1;
                    } else {
                        rejected += 1;
                    }
                } else {
                    rejected += 1;
                }
            }
        }
        assert_eq!(accepted, (peers * 256).min(16384));
        assert_eq!(accepted + rejected, peers * 257);
        println!(
            "BENCH {}",
            serde_json::json!({"kind":"capacity","peers":peers,"accepted":accepted,"rejected":rejected,"elapsed_ms":start.elapsed().as_secs_f64()*1000.0})
        );
    }
}
