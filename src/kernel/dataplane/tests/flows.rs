#[path = "flow_capacity.rs"]
mod capacity;
#[path = "flow_expiry.rs"]
mod expiry;
#[path = "flow_handshake.rs"]
mod handshake;
#[path = "flow_tracking.rs"]
mod tracking;

use super::tcp::{
    TcpFlowState, TcpState, TCP_CLOSED_GRACE, TCP_ESTABLISHED_IDLE, TCP_HANDSHAKE_IDLE,
};
use super::*;
use crate::kernel::dataplane::snapshot::GroupMask;
use crate::kernel::packet::{self as ipv4, checksum, Packet, TcpSegment};
use crate::kernel::test_support::{
    fix_ipv4_checksum, icmp_error_packet, model_forward, model_group, transport_packet,
};
use crate::model::Forward;
use std::time::Duration;

impl Flows {
    fn prepare_direct_test(
        &mut self,
        packet: &Packet<'_>,
        source: &PeerConfig,
        destination: &PeerConfig,
        now: Instant,
    ) -> Option<(Vec<u8>, Reservation)> {
        let (plan, reservation) = self.prepare_direct(packet.meta(), source, destination, now)?;
        match packet.clone_owned().rewrite(plan) {
            Some(bytes) => Some((bytes, reservation)),
            None => {
                self.complete(reservation, false, now);
                None
            }
        }
    }

    fn prepare_forward_packet_test<F: Clone + Into<ForwardConfig>>(
        &mut self,
        packet: &Packet<'_>,
        source: &PeerConfig,
        forward: &F,
        backend: &PeerConfig,
        now: Instant,
    ) -> Option<(Vec<u8>, Reservation)> {
        let forward = forward.clone().into();
        let (plan, reservation) =
            self.prepare_forward_packet(packet.meta(), source, &forward, backend, now)?;
        match packet.clone_owned().rewrite(plan) {
            Some(bytes) => Some((bytes, reservation)),
            None => {
                self.complete(reservation, false, now);
                None
            }
        }
    }

    fn lookup_reply_test(
        &mut self,
        packet: &Packet<'_>,
        peer: &PeerConfig,
        now: Instant,
    ) -> Option<(Arc<str>, Vec<u8>, Option<Reservation>)> {
        let (target, plan, reservation) = self.lookup_reply(packet.meta(), peer, now)?;
        match packet.clone_owned().rewrite(plan) {
            Some(bytes) => Some((target, bytes, reservation)),
            None => {
                if let Some(r) = reservation {
                    self.complete(r, false, now)
                }
                None
            }
        }
    }

    fn active_flow(&self) -> Option<&FlowEntry> {
        self.entries.iter().flatten().next()
    }
}

fn peer(id: &str, ip: &str) -> PeerConfig {
    PeerConfig {
        id: id.into(),
        key: [0; 32],
        psk: None,
        ip: ip.parse().unwrap(),
        group_idx: u16::MAX,
        group: Arc::new(model_group("", &[])),
        allowed_mask: GroupMask::Empty,
    }
}

fn forward(proto: &str, port: u16) -> Forward {
    model_forward("f", proto, "backend", port, port, &[])
}

fn packet(
    proto: u8,
    src: Ipv4Addr,
    sport: u16,
    dst: Ipv4Addr,
    dport: u16,
    flags: u8,
) -> Packet<'static> {
    let raw = transport_packet(proto, src.octets(), dst.octets(), sport, dport, flags, &[]);
    Packet::validate_forwarded(&raw).unwrap()
}

fn t() -> Instant {
    Instant::now()
}

fn tcp_numbers(packet: Packet<'static>, seq: u32, ack: u32) -> Packet<'static> {
    let mut raw = packet.bytes().to_vec();
    raw[24..28].copy_from_slice(&seq.to_be_bytes());
    raw[28..32].copy_from_slice(&ack.to_be_bytes());
    raw[36..38].fill(0);
    let sum = ipv4::transport_checksum(packet.meta().src, packet.meta().dst, 6, &raw[20..]);
    raw[36..38].copy_from_slice(&sum.to_be_bytes());
    Packet::validate_forwarded(&raw).unwrap()
}

fn tcp_payload(packet: Packet<'static>, len: usize) -> Packet<'static> {
    let mut raw = packet.bytes().to_vec();
    raw.resize(raw.len() + len, 0x5a);
    let total_len = raw.len() as u16;
    raw[2..4].copy_from_slice(&total_len.to_be_bytes());
    fix_ipv4_checksum(&mut raw);
    raw[36..38].fill(0);
    let tcp_sum = ipv4::transport_checksum(packet.meta().src, packet.meta().dst, 6, &raw[20..]);
    raw[36..38].copy_from_slice(&tcp_sum.to_be_bytes());
    Packet::validate_forwarded(&raw).unwrap()
}
