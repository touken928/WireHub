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
    assert!(Arc::ptr_eq(
        &compiled.peer("p").unwrap().group,
        &compiled.peer("q").unwrap().group
    ));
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
