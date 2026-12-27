use super::*;
use crate::kernel::test_support::{
    encode_key, model_forward, model_group, model_peer, open_test_store,
};
use crate::model::{NetworkSettings, NetworkSnapshot};
use boringtun::x25519::{PublicKey, StaticSecret};

fn snapshot_fixture() -> NetworkSnapshot {
    NetworkSnapshot {
        psks: Default::default(),
        revision: 0,
        settings: Some(NetworkSettings {
            subnet: "10.1.2.0/24".into(),
            endpoint: "hub.example:51820".into(),
            persistent_keepalive: 25,
        }),
        groups: vec![model_group("g", &[])],
        peers: vec![model_peer("p", "10.1.2.2", "g", [7u8; 32])],
        forwards: vec![model_forward("f", "udp", "p", 53, 53, &[])],
    }
}

#[test]
fn compiled_peers_share_acl_and_unknown_groups_are_rejected() {
    let mut snapshot = snapshot_fixture();
    let mut second = snapshot.peers[0].clone();
    second.id = "q".into();
    second.ipv4 = "10.1.2.3".into();
    second.public_key = encode_key(&[8u8; 32]);
    snapshot.peers.push(second);
    let compiled = CompiledSnapshot::try_from(snapshot.clone())
        .unwrap()
        .routing;
    assert_eq!(
        compiled.peer("p").unwrap().group_idx,
        compiled.peer("q").unwrap().group_idx
    );
    snapshot.peers[1].group_id = "unknown".into();
    assert!(CompiledSnapshot::try_from(snapshot.clone()).is_err());
    snapshot.peers[1].enabled = false;
    assert!(CompiledSnapshot::try_from(snapshot).is_err());
}

#[test]
fn compiles_peer_identity_ip_and_forward_protocol_indexes() {
    let compiled = CompiledSnapshot::try_from(snapshot_fixture())
        .unwrap()
        .routing;
    assert_eq!(compiled.hub_ip, Some(Ipv4Addr::new(10, 1, 2, 1)));
    assert_eq!(
        compiled
            .peer_by_ip(Ipv4Addr::new(10, 1, 2, 2))
            .map(|p| p.id.as_ref()),
        Some("p")
    );
    assert_eq!(
        compiled.forwards.get("f").unwrap().protocol,
        TransportProtocol::Udp
    );
}

#[test]
fn persisted_peer_address_validation_accepts_last_peer_ip_and_rejects_reserved_addresses() {
    for (ip, expected) in [
        ("10.77.0.254", true),
        ("10.77.0.1", false),
        ("10.77.0.255", false),
    ] {
        let store = open_test_store(":memory:", "10.77.0.0/24");
        store.add_group(&model_group("g", &[])).unwrap();
        let pubkey = *PublicKey::from(&StaticSecret::from([211u8; 32])).as_bytes();
        store.add_peer(&model_peer("p", ip, "g", pubkey)).unwrap();
        let snapshot = store.runtime_snapshot().unwrap();
        assert_eq!(
            CompiledSnapshot::try_from(snapshot).is_ok(),
            expected,
            "{ip}"
        );
    }
}

#[test]
fn compiled_access_is_directed_and_independent_of_service_grants() {
    let mut raw = snapshot_fixture();
    for i in 1..=65 {
        raw.groups.push(model_group(&format!("g{i}"), &[]));
    }
    raw.groups[0].allowed_groups = vec!["g65".into(), "g1".into()];
    raw.peers.push(model_peer("q", "10.1.2.3", "g65", [8; 32]));
    raw.forwards[0].allowed_group_ids = vec!["g65".into()].into();
    let mut public = model_forward("public", "tcp", "p", 53, 53, &[]);
    public.allowed_group_ids = crate::model::ForwardAccess::AllPeers;
    raw.forwards.push(public);
    let routing = CompiledSnapshot::try_from(raw).unwrap().routing;
    let p = routing.peer("p").unwrap();
    let q = routing.peer("q").unwrap();
    assert!(p.allows_direct(q));
    assert!(p.allowed_mask.allows(1));
    assert!(!p.allowed_mask.allows(64));
    assert!(!p.allows_direct(p));
    assert!(!q.allows_direct(p));
    let udp = routing.forwards.service(17, 53).unwrap();
    assert!(udp.allows_source(q));
    assert!(!udp.allows_source(p));
    let tcp = routing.forwards.service(6, 53).unwrap();
    assert!(tcp.allows_source(p) && tcp.allows_source(q));
    assert!(routing.peer_by_ip(Ipv4Addr::new(10, 1, 3, 2)).is_none());
}

#[test]
fn ambiguous_routing_indexes_are_rejected() {
    let mut raw = snapshot_fixture();
    raw.forwards
        .push(model_forward("other", "udp", "p", 53, 99, &[]));
    assert!(CompiledSnapshot::try_from(raw.clone()).is_err());
    raw.forwards[1].listen_port = 54;
    raw.forwards[1].id = "f".into();
    assert!(CompiledSnapshot::try_from(raw.clone()).is_err());
    raw.forwards.pop();
    raw.peers.push(model_peer("p", "10.1.2.3", "g", [8; 32]));
    assert!(CompiledSnapshot::try_from(raw.clone()).is_err());
    raw.peers.pop();
    raw.groups.push(model_group("g", &[]));
    assert!(CompiledSnapshot::try_from(raw).is_err());
}
