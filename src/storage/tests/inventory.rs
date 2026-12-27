use super::*;

#[test]
fn setup_once_persists_and_allocations_are_disjoint_transactional() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let s = Store::open(path.to_str().unwrap()).unwrap();
    s.bind_test_identity();
    assert!(s.create_peer_allocated(&mut peer("no-settings")).is_err());
    assert!(s.add_group(&group("no-setup")).is_err());
    assert_eq!(s.network_settings().unwrap(), None);
    let (settings, _) = s.setup("10.77.0.0/24", "hub.example:51820", 25).unwrap();
    assert_eq!(settings.subnet, "10.77.0.0/24");
    assert!(s.setup("10.77.0.0/24", "hub.example:51820", 25).is_err());
    drop(s);
    let s = Store::open(path.to_str().unwrap()).unwrap();
    assert_eq!(
        s.network_settings().unwrap().unwrap().endpoint,
        "hub.example:51820"
    );
    s.add_group(&group("group")).unwrap();
    let mut p = peer("peer");
    assert!(s.create_peer_allocated(&mut p).unwrap());
    assert_eq!(p.ipv4, "10.77.0.2");
    let mut f = forward("f");
    s.create_forward(&mut f).unwrap();
    assert_eq!(s.forwards().unwrap().len(), 1);
}

#[test]
fn runtime_snapshot_reads_all_inventory_and_fails_as_a_unit() {
    let s = store();
    s.add_group(&group("group")).unwrap();
    let mut p = peer("peer");
    assert!(s.create_peer_allocated(&mut p).unwrap());
    let mut f = forward("forward");
    s.create_forward(&mut f).unwrap();
    let snapshot = s.runtime_snapshot().unwrap();
    assert_eq!(snapshot.settings.unwrap().endpoint, "hub.example:51820");
    assert_eq!(snapshot.groups.len(), 1);
    assert_eq!(snapshot.groups[0].id, "group");
    assert_eq!(snapshot.peers.len(), 1);
    assert_eq!(snapshot.peers[0].id, "peer");
    assert_eq!(snapshot.forwards.len(), 1);
    assert_eq!(snapshot.forwards[0].id, "forward");

    s.db.lock()
        .unwrap()
        .execute("UPDATE groups SET allowed='not-json'", [])
        .unwrap();
    assert!(s.runtime_snapshot().is_err());
}

#[test]
fn peer_pool_allocates_all_addresses_then_exhausts_and_reuses_released_address() {
    let s = store();
    s.add_group(&group("group")).unwrap();
    for offset in 2..=254 {
        let id = format!("peer-{offset}");
        let mut p = peer(&id);
        assert!(s.create_peer_allocated(&mut p).unwrap());
        assert_eq!(p.ipv4, format!("10.77.0.{offset}"));
    }
    assert_eq!(s.peers().unwrap().len(), 253);
    let mut exhausted = peer("exhausted");
    assert!(!s.create_peer_allocated(&mut exhausted).unwrap());
    assert_eq!(exhausted.ipv4, "");
    s.remove_peer("peer-2").unwrap();
    let mut replacement = peer("replacement");
    assert!(s.create_peer_allocated(&mut replacement).unwrap());
    assert_eq!(replacement.ipv4, "10.77.0.2");
}

#[test]
fn settings_update_is_atomic_and_keeps_subnet_immutable() {
    let s = store();
    let before = s.network_settings().unwrap().unwrap();
    assert!(s.update_settings("bad:0", 25).is_err());
    assert_eq!(s.network_settings().unwrap().unwrap(), before);
    let (updated, _) = s.update_settings("vpn.example:443", 0).unwrap();
    assert_eq!(updated.subnet, before.subnet);
    assert_eq!(updated.endpoint, "vpn.example:443");
    assert_eq!(updated.persistent_keepalive, 0);
}

#[test]
fn names_are_trimmed_and_unique() {
    let s = store();
    s.add_group(&Group {
        name: " Team ".into(),
        ..group("g")
    })
    .unwrap();
    assert_eq!(s.group("g").unwrap().unwrap().name, "Team");
    assert!(s
        .add_group(&Group {
            name: "Team".into(),
            ..group("g2")
        })
        .is_err());
    assert!(s
        .add_group(&Group {
            name: "  ".into(),
            ..group("g3")
        })
        .is_err());
    s.add_group(&group("users")).unwrap();
    s.add_group(&group("group")).unwrap();
    let mut p = peer("p1");
    p.name = " Alice ".into();
    assert!(s.create_peer_allocated(&mut p).unwrap());
    assert_eq!(s.peers().unwrap()[0].name, "Alice");
    let mut duplicate = peer("p2");
    duplicate.name = "Alice".into();
    assert!(s.create_peer_allocated(&mut duplicate).is_err());
    let mut empty = peer("p3");
    empty.name = "   ".into();
    assert!(s.create_peer_allocated(&mut empty).is_err());
}

#[test]
fn forward_uniqueness_is_protocol_and_listen_port_and_has_no_pool_limit() {
    let s = store();
    s.add_group(&group("group")).unwrap();
    for id in ["peer", "peer2"] {
        let mut p = peer(id);
        s.create_peer_allocated(&mut p).unwrap();
    }
    let mut tcp = forward("one");
    tcp.target_peer_id = "peer".into();
    tcp.listen_port = 8443;
    tcp.target_port = 443;
    s.create_forward(&mut tcp).unwrap();
    let mut udp = Forward {
        protocol: "udp".into(),
        ..forward("udp")
    };
    udp.listen_port = 8443;
    udp.target_port = 443;
    s.create_forward(&mut udp).unwrap();
    let mut dup = Forward {
        id: "dup".into(),
        target_peer_id: "peer2".into(),
        ..forward("dup")
    };
    dup.listen_port = 8443;
    dup.target_port = 444;
    let error = s.create_forward(&mut dup).unwrap_err();
    assert!(matches!(error, WriteError::Constraint));
    for port in 1..=140 {
        let mut f = Forward {
            id: format!("f{port}"),
            protocol: "tcp".into(),
            target_peer_id: "peer".into(),
            listen_port: 1000 + port,
            target_port: 443,
            ..forward("many")
        };
        s.create_forward(&mut f).unwrap();
    }
    assert_eq!(s.forwards().unwrap().len(), 142);
}

#[test]
fn invalid_group_refs_are_rejected_and_group_delete_cleans_both_allowlists() {
    let s = store();
    s.add_group(&group("group")).unwrap();
    s.add_group(&group("other")).unwrap();
    assert!(s.set_acl("group", &["missing".into()]).is_err());
    let mut p = peer("peer");
    p.group_id = "other".into();
    s.create_peer_allocated(&mut p).unwrap();
    let mut f = forward("forward");
    assert!(s
        .create_forward(&mut Forward {
            allowed_group_ids: ForwardAccess::Groups(vec!["missing".into()]),
            ..f.clone()
        })
        .is_err());
    s.set_acl("other", &["group".into(), "other".into()])
        .unwrap();
    f.allowed_group_ids = ForwardAccess::Groups(vec!["group".into(), "other".into()]);
    s.create_forward(&mut f).unwrap();
    assert_eq!(s.remove_group("group").unwrap().0, 1);
    assert_eq!(
        s.group("other").unwrap().unwrap().allowed_groups,
        vec!["other"]
    );
    assert_eq!(
        s.forwards().unwrap()[0].allowed_group_ids,
        ForwardAccess::Groups(vec!["other".into()])
    );
}

#[test]
fn forward_all_peers_wildcard_survives_group_deletion_and_reopen() {
    let s = store();
    s.add_group(&group("group")).unwrap();
    s.add_group(&group("other")).unwrap();
    let mut p = peer("peer");
    p.group_id = "other".into();
    s.create_peer_allocated(&mut p).unwrap();
    // Wildcard token is rejected for group-to-group ACLs and cannot mix with group IDs.
    assert!(s
        .set_acl("other", &[ForwardAccess::ALL_PEERS_TOKEN.into()])
        .is_err());
    assert!(serde_json::from_str::<ForwardAccess>(r#"["*","group"]"#).is_err());

    let mut f = forward("forward");
    f.allowed_group_ids = ForwardAccess::AllPeers;
    s.create_forward(&mut f).unwrap();
    assert_eq!(f.allowed_group_ids, ForwardAccess::AllPeers);
    assert_eq!(
        s.forwards().unwrap()[0].allowed_group_ids,
        ForwardAccess::AllPeers
    );
    // Deleting groups must preserve AllPeers access.
    assert_eq!(s.remove_group("group").unwrap().0, 1);
    assert_eq!(
        s.forwards().unwrap()[0].allowed_group_ids,
        ForwardAccess::AllPeers
    );

    // Reopening a persisted database containing an AllPeers forward must succeed.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wildcard.sqlite3");
    {
        let persistent = Store::open(path.to_str().unwrap()).unwrap();
        persistent.bind_test_identity();
        persistent
            .setup("10.77.0.0/24", "hub.example:51820", 25)
            .unwrap();
        persistent.add_group(&group("group")).unwrap();
        let mut p = peer("peer");
        persistent.create_peer_allocated(&mut p).unwrap();
        let mut wf = forward("wild");
        wf.allowed_group_ids = ForwardAccess::AllPeers;
        persistent.create_forward(&mut wf).unwrap();
    }
    let reopened = Store::open(path.to_str().unwrap()).unwrap();
    assert_eq!(
        reopened.forwards().unwrap()[0].allowed_group_ids,
        ForwardAccess::AllPeers
    );
}

#[test]
fn group_cleanup_rolls_back_on_malformed_forward_json_and_missing_group_is_noop() {
    let s = store();
    s.add_group(&group("group")).unwrap();
    s.add_group(&group("other")).unwrap();
    s.set_acl("other", &["group".into()]).unwrap();
    let mut p = peer("peer");
    s.create_peer_allocated(&mut p).unwrap();
    s.db.lock().unwrap().execute("INSERT INTO forwards(id,name,protocol,target_peer_id,listen_port,target_port,allowed) VALUES('broken','broken','tcp','peer',9000,9000,'not-json')",[]).unwrap();
    assert!(s.remove_group("group").is_err());
    assert!(s.group("group").unwrap().is_some());
    assert_eq!(
        s.group("other").unwrap().unwrap().allowed_groups,
        vec!["group"]
    );
    assert_eq!(s.remove_group("missing").unwrap().0, 0);
    assert_eq!(s.group("group").unwrap().unwrap().id, "group");
}

#[test]
fn group_cleanup_rolls_back_when_peer_restricts_delete() {
    let s = store();
    s.add_group(&group("group")).unwrap();
    s.add_group(&group("other")).unwrap();
    s.set_acl("other", &["group".into()]).unwrap();
    let mut p = peer("peer");
    s.create_peer_allocated(&mut p).unwrap();
    let error = s.remove_group("group").unwrap_err();
    assert!(matches!(error, WriteError::Constraint));
    assert_eq!(
        s.group("other").unwrap().unwrap().allowed_groups,
        vec!["group"]
    );
    assert!(s.group("group").unwrap().is_some());
}

#[test]
fn unfinished_provisions_are_hidden_unreferencable_and_recovered_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recovery.db");
    let s = Store::open(path.to_str().unwrap()).unwrap();
    s.bind_test_identity();
    s.setup("10.77.0.0/24", "hub.example:51820", 25).unwrap();
    s.add_group(&group("group")).unwrap();
    let mut completed = peer("complete");
    s.begin_peer_provision(&mut completed, &[1; 32]).unwrap();
    s.finish_peer_provision(&completed.id).unwrap();
    let mut pending = peer("pending");
    s.begin_peer_provision(&mut pending, &[1; 32]).unwrap();
    assert_eq!(s.peers().unwrap().len(), 1);
    assert_eq!(s.runtime_snapshot().unwrap().peers.len(), 2);
    let mut f = forward("pending-target");
    f.target_peer_id = pending.id.clone();
    assert!(s.create_forward(&mut f).is_err());
    drop(s);
    let s = Store::open(path.to_str().unwrap()).unwrap();
    assert_eq!(s.recover_pending_provisions().unwrap(), 1);
    assert_eq!(s.peers().unwrap()[0].id, "complete");
    assert_eq!(s.runtime_snapshot().unwrap().peers.len(), 1);
    assert_eq!(s.recover_pending_provisions().unwrap(), 0);
    let mut retry = peer("pending");
    s.begin_peer_provision(&mut retry, &[1; 32]).unwrap();
    assert_eq!(retry.ipv4, pending.ipv4);
    s.finish_peer_provision(&retry.id).unwrap();
    assert_eq!(s.peers().unwrap().len(), 2);
}

#[test]
fn forward_update_is_atomic_versioned_and_preserves_identity() {
    let s = store();
    s.add_group(&group("group")).unwrap();
    for id in ["peer", "peer2"] {
        s.create_peer_allocated(&mut peer(id)).unwrap();
    }
    let mut f = forward("editable");
    s.create_forward(&mut f).unwrap();
    let mut other = forward("other");
    other.listen_port = 8000;
    other.target_port = 9000;
    s.create_forward(&mut other).unwrap();
    let revision = s.revision().unwrap();
    f.name = "  Updated web  ".into();
    f.allowed_group_ids = ForwardAccess::default();
    f.target_peer_id = "peer2".into();
    f.listen_port = 18080;
    f.target_port = 8080;
    f.protocol = "udp".into();
    assert_eq!(s.update_forward(&mut f, revision).unwrap(), revision + 1);
    assert_eq!(f.name, "Updated web");
    assert!(s.forwards().unwrap().iter().any(|stored| stored.id == f.id
        && stored.listen_port == 18080
        && stored.target_port == 8080
        && stored.allowed_group_ids == ForwardAccess::default()));
    assert!(matches!(
        s.update_forward(&mut f, revision),
        Err(WriteError::Conflict { .. })
    ));
    let unchanged = serde_json::to_value(s.forwards().unwrap()).unwrap();
    let revision = s.revision().unwrap();
    for (target, port, allowed) in [
        ("missing", 8080, vec![]),
        ("peer2", 8080, vec!["missing".into()]),
        ("peer2", 8000, vec![]),
    ] {
        f.protocol = "tcp".into();
        f.target_peer_id = target.into();
        f.listen_port = port;
        f.allowed_group_ids = allowed.into();
        assert!(s.update_forward(&mut f, revision).is_err());
        assert_eq!(s.revision().unwrap(), revision);
        assert_eq!(
            serde_json::to_value(s.forwards().unwrap()).unwrap(),
            unchanged
        );
    }
    f.id = "deleted".into();
    assert!(matches!(
        s.update_forward(&mut f, revision),
        Err(WriteError::Missing)
    ));
}

#[test]
fn peer_updates_are_atomic_persistent_and_preserve_identity_and_references() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("peer-updates.db");
    let s = Store::open(path.to_str().unwrap()).unwrap();
    s.bind_test_identity();
    s.setup("10.77.0.0/24", "hub.example:51820", 25).unwrap();
    s.add_group(&group("group")).unwrap();
    let mut original = peer("peer");
    s.create_peer_allocated(&mut original).unwrap();
    s.create_peer_allocated(&mut peer("other")).unwrap();
    s.create_forward(&mut forward("f")).unwrap();
    let revision = s.revision().unwrap();
    assert!(s
        .update_peer("peer", Some("other"), Some(false), None)
        .is_err());
    assert!(s.update_peer("peer", Some("   "), None, None).is_err());
    assert!(matches!(
        s.update_peer("missing", None, Some(false), None),
        Err(WriteError::Missing)
    ));
    assert_eq!(s.revision().unwrap(), revision);
    assert!(s.peers().unwrap().iter().all(|p| p.enabled));
    s.update_peer("peer", Some("  My laptop  "), Some(false), None)
        .unwrap();
    assert_eq!(s.revision().unwrap(), revision + 1);
    drop(s);
    let s = Store::open(path.to_str().unwrap()).unwrap();
    let saved = s
        .peers()
        .unwrap()
        .into_iter()
        .find(|p| p.id == "peer")
        .unwrap();
    assert_eq!(saved.name, "My laptop");
    assert!(!saved.enabled);
    assert_eq!(
        (saved.ipv4, saved.public_key, saved.group_id),
        (original.ipv4, original.public_key, original.group_id)
    );
    assert_eq!(s.forwards().unwrap().len(), 1);
    s.update_peer("peer", None, Some(true), None).unwrap();
    assert!(
        s.peers()
            .unwrap()
            .into_iter()
            .find(|p| p.id == "peer")
            .unwrap()
            .enabled
    );
    s.update_peer("peer", None, Some(false), None).unwrap();
    s.remove_peer("peer").unwrap();
    assert_eq!(
        s.db.lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM disabled_peers", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn failed_provision_keeps_candidate_and_address_pool_unchanged() {
    let store = store();
    store.add_group(&group("group")).unwrap();
    let revision = store.revision().unwrap();
    let mut candidate = peer("candidate");
    candidate.name = "  candidate  ".into();
    store
        .lock()
        .unwrap()
        .execute_batch(
            "CREATE TEMP TRIGGER reject_provision BEFORE INSERT ON pending_provisions
         BEGIN SELECT RAISE(ABORT, 'reject journal entry'); END;",
        )
        .unwrap();

    assert!(store
        .begin_peer_provision(&mut candidate, &[1; 32])
        .is_err());
    assert!(candidate.ipv4.is_empty());
    assert_eq!(candidate.name, "  candidate  ");
    assert_eq!(store.revision().unwrap(), revision);
    let snapshot = store.runtime_snapshot().unwrap();
    assert!(snapshot.peers.is_empty());
    assert!(snapshot.psks.is_empty());

    store
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_provision")
        .unwrap();
    assert!(store
        .begin_peer_provision(&mut candidate, &[1; 32])
        .unwrap()
        .is_some());
    assert_eq!(candidate.ipv4, "10.77.0.2");
    assert_eq!(candidate.name, "candidate");
}

#[test]
fn moving_a_pending_peer_rolls_back_and_does_not_advance_revision() {
    let store = store();
    store.add_group(&group("group")).unwrap();
    store.add_group(&group("other")).unwrap();
    let mut pending = peer("pending");
    let revision = store
        .begin_peer_provision(&mut pending, &[7; 32])
        .unwrap()
        .unwrap();
    assert!(matches!(
        store.update_peer("pending", None, None, Some("other")),
        Err(WriteError::Missing)
    ));
    let snapshot = store.runtime_snapshot().unwrap();
    assert_eq!(snapshot.revision, revision);
    assert_eq!(snapshot.peers[0].group_id, "group");
    assert!(store.configuration().unwrap().peers.is_empty());

    store.finish_peer_provision("pending").unwrap();
    let (moved, committed) = store
        .update_peer("pending", None, None, Some("other"))
        .unwrap();
    assert_eq!(committed, revision + 1);
    assert_eq!(moved.group_id, "other");
}
