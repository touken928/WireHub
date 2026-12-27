//! Shared packet, model, and store builders for `src/kernel` unit and benchmark tests.

use crate::{
    kernel::packet::{checksum, transport_checksum},
    model::{Forward, Group, NetworkSnapshot, Peer},
    storage::Store,
};
use base64::Engine;
use std::{net::Ipv4Addr, sync::Arc};

/// Recompute the IPv4 header checksum in place for any valid header length (`ihl * 4`).
pub(crate) fn fix_ipv4_checksum(packet: &mut [u8]) {
    packet[10] = 0;
    packet[11] = 0;
    let ihl = (packet[0] & 0x0f) as usize * 4;
    let sum = checksum(&packet[..ihl]);
    packet[10..12].copy_from_slice(&sum.to_be_bytes());
}

/// Build a minimal 28-byte IPv4/UDP packet (ports 1234 -> 5678, UDP checksum disabled),
/// optionally setting malformed version/IHL or MF fragment bits for negative validation tests.
pub(crate) fn udp_packet_with_flags(
    src: [u8; 4],
    dst: [u8; 4],
    malformed: bool,
    fragment: bool,
) -> Vec<u8> {
    let mut packet = vec![0; 28];
    packet[0] = 0x45;
    packet[2..4].copy_from_slice(&28u16.to_be_bytes());
    packet[8] = 64;
    packet[9] = 17;
    packet[12..16].copy_from_slice(&src);
    packet[16..20].copy_from_slice(&dst);
    packet[20..22].copy_from_slice(&1234u16.to_be_bytes());
    packet[22..24].copy_from_slice(&5678u16.to_be_bytes());
    packet[24..26].copy_from_slice(&8u16.to_be_bytes());
    if malformed {
        packet[0] = 0x44;
    }
    if fragment {
        packet[6] = 0x20;
    }
    let c = checksum(&packet[..20]);
    packet[10..12].copy_from_slice(&c.to_be_bytes());
    packet
}

/// Build a minimal 28-byte IPv4/UDP packet with a custom IPv4 identification field.
pub(crate) fn udp_packet_with_id(src: [u8; 4], dst: [u8; 4], packet_id: u16) -> Vec<u8> {
    let mut packet = udp_packet_with_flags(src, dst, false, false);
    packet[4..6].copy_from_slice(&packet_id.to_be_bytes());
    fix_ipv4_checksum(&mut packet);
    packet
}

/// Build an IPv4 TCP (`proto == 6`) or UDP (`proto == 17`) packet with valid IPv4 and
/// transport checksums.
pub(crate) fn transport_packet(
    proto: u8,
    src: [u8; 4],
    dst: [u8; 4],
    sport: u16,
    dport: u16,
    flags: u8,
    payload: &[u8],
) -> Vec<u8> {
    let transport_len = (if proto == 6 { 20 } else { 8 }) + payload.len();
    let mut packet = vec![0u8; 20 + transport_len];
    let total_len = packet.len() as u16;
    packet[0] = 0x45;
    packet[2..4].copy_from_slice(&total_len.to_be_bytes());
    packet[8] = 64;
    packet[9] = proto;
    packet[12..16].copy_from_slice(&src);
    packet[16..20].copy_from_slice(&dst);
    packet[20..22].copy_from_slice(&sport.to_be_bytes());
    packet[22..24].copy_from_slice(&dport.to_be_bytes());
    if proto == 6 {
        packet[32] = 0x50;
        packet[33] = flags;
        packet[40..].copy_from_slice(payload);
    } else {
        packet[24..26].copy_from_slice(&(transport_len as u16).to_be_bytes());
        packet[28..].copy_from_slice(payload);
    }
    let sum = transport_checksum(
        Ipv4Addr::from(src),
        Ipv4Addr::from(dst),
        proto,
        &packet[20..],
    );
    let at = if proto == 6 { 36 } else { 26 };
    packet[at..at + 2].copy_from_slice(&sum.to_be_bytes());
    fix_ipv4_checksum(&mut packet);
    packet
}

/// Build an IPv4 TCP packet with explicit sequence/acknowledgement numbers and flags.
#[allow(clippy::too_many_arguments)]
pub(crate) fn tcp_seq_ack_packet(
    src: [u8; 4],
    dst: [u8; 4],
    sport: u16,
    dport: u16,
    seq: u32,
    ack: u32,
    flags: u8,
    payload: &[u8],
) -> Vec<u8> {
    let mut packet = transport_packet(6, src, dst, sport, dport, flags, payload);
    packet[24..28].copy_from_slice(&seq.to_be_bytes());
    packet[28..32].copy_from_slice(&ack.to_be_bytes());
    packet[36..38].fill(0);
    let sum = transport_checksum(Ipv4Addr::from(src), Ipv4Addr::from(dst), 6, &packet[20..]);
    packet[36..38].copy_from_slice(&sum.to_be_bytes());
    packet
}

/// Build an IPv4 ICMP Echo Request packet of total length `size` (must be >= 28).
pub(crate) fn icmp_echo_packet(src: [u8; 4], dst: [u8; 4], id: u16, size: usize) -> Vec<u8> {
    let mut packet = vec![0u8; size];
    packet[0] = 0x45;
    packet[2..4].copy_from_slice(&(size as u16).to_be_bytes());
    packet[8] = 64;
    packet[9] = 1;
    packet[12..16].copy_from_slice(&src);
    packet[16..20].copy_from_slice(&dst);
    packet[20] = 8;
    packet[24..26].copy_from_slice(&id.to_be_bytes());
    let sum = checksum(&packet[20..]);
    packet[22..24].copy_from_slice(&sum.to_be_bytes());
    fix_ipv4_checksum(&mut packet);
    packet
}

/// Build an IPv4 ICMP error packet quoting `quote` bytes.
pub(crate) fn icmp_error_packet(
    src: Ipv4Addr,
    dst: Ipv4Addr,
    kind: u8,
    code: u8,
    quote: &[u8],
) -> Vec<u8> {
    let mut raw = vec![0; 28 + quote.len()];
    raw[0] = 0x45;
    let len = raw.len() as u16;
    raw[2..4].copy_from_slice(&len.to_be_bytes());
    raw[8] = 64;
    raw[9] = 1;
    raw[12..16].copy_from_slice(&src.octets());
    raw[16..20].copy_from_slice(&dst.octets());
    raw[20] = kind;
    raw[21] = code;
    raw[28..].copy_from_slice(quote);
    if kind == 3 && code == 4 {
        raw[26..28].copy_from_slice(&1280u16.to_be_bytes());
    }
    let sum = checksum(&raw[20..]);
    raw[22..24].copy_from_slice(&sum.to_be_bytes());
    fix_ipv4_checksum(&mut raw);
    raw
}

/// Assert that both IPv4 header checksum and (when applicable) TCP/UDP transport checksum verify.
pub(crate) fn assert_packet_checksums(packet: &[u8]) {
    assert_eq!(checksum(&packet[..20]), 0, "IPv4 checksum");
    let proto = packet[9];
    let stored = if proto == 6 {
        u16::from_be_bytes([packet[36], packet[37]])
    } else {
        u16::from_be_bytes([packet[26], packet[27]])
    };
    if proto == 6 || stored != 0 {
        assert_eq!(
            transport_checksum(
                Ipv4Addr::from(<[u8; 4]>::try_from(&packet[12..16]).unwrap()),
                Ipv4Addr::from(<[u8; 4]>::try_from(&packet[16..20]).unwrap()),
                proto,
                &packet[20..],
            ),
            0,
            "TCP/UDP checksum"
        );
    }
}

pub(crate) fn encode_key(key: &[u8; 32]) -> String {
    base64::engine::general_purpose::STANDARD.encode(key)
}

pub(crate) fn model_group(id: &str, allowed: &[&str]) -> Group {
    Group {
        id: id.into(),
        name: id.into(),
        allowed_groups: allowed.iter().map(|&g| g.into()).collect(),
    }
}

pub(crate) fn model_peer(id: &str, ipv4: &str, group_id: &str, public_key: [u8; 32]) -> Peer {
    Peer {
        id: id.into(),
        name: id.into(),
        public_key: encode_key(&public_key),
        ipv4: ipv4.into(),
        group_id: group_id.into(),
        enabled: true,
        received_bytes: 0,
        sent_bytes: 0,
        last_handshake_unix: None,
    }
}

pub(crate) fn model_forward(
    id: &str,
    protocol: &str,
    target_peer_id: &str,
    listen_port: u16,
    target_port: u16,
    allowed: &[&str],
) -> Forward {
    Forward {
        id: id.into(),
        name: id.into(),
        protocol: protocol.into(),
        target_peer_id: target_peer_id.into(),
        listen_port,
        target_port,
        allowed_group_ids: allowed.iter().map(|&g| g.into()).collect::<Vec<_>>().into(),
    }
}

pub(crate) fn empty_snapshot() -> NetworkSnapshot {
    NetworkSnapshot {
        psks: Default::default(),
        revision: 0,
        settings: None,
        groups: vec![],
        peers: vec![],
        forwards: vec![],
    }
}

pub(crate) fn open_test_store(path: &str, subnet: &str) -> Arc<Store> {
    let store = Arc::new(Store::open(path).unwrap());
    store.bind_test_identity();
    store.setup(subnet, "hub.example:51820", 25).unwrap();
    store
}
