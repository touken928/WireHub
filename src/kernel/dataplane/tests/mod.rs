mod delivery;
mod forwarding;
mod pending_queue;
mod snapshot;

use super::snapshot::{ForwardConfig, GroupMask, PeerConfig};
use super::*;
use crate::kernel::test_support::{
    icmp_echo_packet, icmp_error_packet, model_group, tcp_seq_ack_packet, transport_packet,
    udp_packet_with_flags,
};
use crate::model::Group;
use std::sync::Arc;

fn peer(id: &str, ip: [u8; 4], key: u8) -> PeerConfig {
    PeerConfig {
        psk: None,
        id: id.into(),
        key: [key; 32],
        ip: Ipv4Addr::from(ip),
        group_idx: u16::MAX,
        group: Arc::new(model_group("g", &["g"])),
        allowed_mask: GroupMask::Empty,
    }
}

fn plane() -> DataPlane {
    let a = peer("a", [10, 77, 0, 2], 1);
    let b = peer("b", [10, 77, 0, 3], 2);
    let mut config = RoutingConfig::default();
    config.insert_peer(b);
    config.insert_peer(a);
    DataPlane {
        config,
        ..DataPlane::default()
    }
}

fn request() -> Vec<u8> {
    udp_packet_with_flags([10, 77, 0, 2], [10, 77, 0, 3], false, false)
}

fn route_a(dp: &mut DataPlane, raw: &[u8], now: Instant) -> Option<PreparedDelivery<'static>> {
    let auth = dp.authenticated_peer("a").unwrap();
    dp.route_slice(&auth, raw, now)
}
