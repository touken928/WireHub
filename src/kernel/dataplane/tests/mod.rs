mod delivery;
mod forwarding;
mod pending_queue;

use super::snapshot::{ForwardConfig, PeerConfig};
use super::*;
use crate::{kernel::packet as ipv4, model::Group};
use std::sync::Arc;

fn peer(id: &str, ip: [u8; 4], key: u8) -> PeerConfig {
    PeerConfig {
        psk: None,
        id: id.into(),
        key: [key; 32],
        ip: Ipv4Addr::from(ip),
        group: Arc::new(Group {
            id: "g".into(),
            name: "g".into(),
            allowed_groups: vec!["g".into()],
        }),
    }
}
fn plane() -> DataPlane {
    let a = peer("a", [10, 77, 0, 2], 1);
    let b = peer("b", [10, 77, 0, 3], 2);
    let mut config = RoutingConfig::default();
    config.by_ip.insert(b.ip, "b".into());
    config.by_ip.insert(a.ip, "a".into());
    config.peers.insert("a".into(), a);
    config.peers.insert("b".into(), b);
    DataPlane {
        config,
        ..DataPlane::default()
    }
}
fn request() -> Vec<u8> {
    ipv4::test_packet([10, 77, 0, 2], [10, 77, 0, 3], false, false)
}
fn ingress(dp: &DataPlane, raw: &[u8]) -> IngressPacket {
    dp.ingress(&dp.authenticated_peer("a").unwrap(), raw)
        .unwrap()
}
