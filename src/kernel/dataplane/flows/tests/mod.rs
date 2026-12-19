mod capacity;
mod expiry;
mod handshake;
mod tracking;

use super::{
    state::UDP_IDLE,
    tcp::{TcpState, TCP_CLOSED_GRACE, TCP_ESTABLISHED_IDLE, TCP_HANDSHAKE_IDLE},
};
use crate::kernel::packet as ipv4;
use std::time::Duration;

use super::*;
use crate::kernel::packet::checksum;
use crate::model::{Forward, Group};

fn peer(id: &str, ip: &str) -> PeerConfig {
    PeerConfig {
        id: id.into(),
        key: [0; 32],
        psk: None,
        ip: ip.parse().unwrap(),
        group: std::sync::Arc::new(Group {
            id: String::new(),
            name: String::new(),
            allowed_groups: Vec::new(),
        }),
    }
}
fn forward(proto: &str, port: u16) -> Forward {
    Forward {
        id: "f".into(),
        name: "service".into(),
        protocol: proto.into(),
        target_peer_id: "backend".into(),
        listen_port: port,
        target_port: port,
        allowed_group_ids: Default::default(),
    }
}
fn packet(
    proto: u8,
    src: Ipv4Addr,
    sport: u16,
    dst: Ipv4Addr,
    dport: u16,
    flags: u8,
) -> ValidatedPacket {
    let transport_len = if proto == 6 { 20 } else { 8 };
    let mut bytes = vec![0; 20 + transport_len];
    bytes[0] = 0x45;
    let total_len = bytes.len() as u16;
    bytes[2..4].copy_from_slice(&total_len.to_be_bytes());
    bytes[8] = 64;
    bytes[9] = proto;
    bytes[12..16].copy_from_slice(&src.octets());
    bytes[16..20].copy_from_slice(&dst.octets());
    bytes[20..22].copy_from_slice(&sport.to_be_bytes());
    bytes[22..24].copy_from_slice(&dport.to_be_bytes());
    if proto == 6 {
        bytes[32] = 0x50;
        bytes[33] = flags;
    } else {
        bytes[24..26].copy_from_slice(&8u16.to_be_bytes());
    }
    if proto == 6 {
        let c = ipv4::transport_checksum(src, dst, 6, &bytes[20..]);
        bytes[36..38].copy_from_slice(&c.to_be_bytes());
    }
    let checksum = checksum(&bytes[..20]);
    bytes[10..12].copy_from_slice(&checksum.to_be_bytes());
    ipv4::validate_forwarded(&bytes).unwrap()
}
fn t() -> Instant {
    Instant::now()
}

fn tcp_numbers(packet: ValidatedPacket, seq: u32, ack: u32) -> ValidatedPacket {
    let mut raw = packet.bytes().to_vec();
    raw[24..28].copy_from_slice(&seq.to_be_bytes());
    raw[28..32].copy_from_slice(&ack.to_be_bytes());
    raw[36..38].fill(0);
    let sum = ipv4::transport_checksum(packet.src(), packet.dst(), 6, &raw[20..]);
    raw[36..38].copy_from_slice(&sum.to_be_bytes());
    ipv4::validate_forwarded(&raw).unwrap()
}

fn tcp_payload(packet: ValidatedPacket, len: usize) -> ValidatedPacket {
    let mut raw = packet.bytes().to_vec();
    raw.resize(raw.len() + len, 0x5a);
    let total_len = raw.len() as u16;
    raw[2..4].copy_from_slice(&total_len.to_be_bytes());
    raw[10..12].fill(0);
    let ip_sum = checksum(&raw[..20]);
    raw[10..12].copy_from_slice(&ip_sum.to_be_bytes());
    raw[36..38].fill(0);
    let tcp_sum = ipv4::transport_checksum(packet.src(), packet.dst(), 6, &raw[20..]);
    raw[36..38].copy_from_slice(&tcp_sum.to_be_bytes());
    ipv4::validate_forwarded(&raw).unwrap()
}
