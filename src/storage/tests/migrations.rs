use super::*;

#[test]
fn canonical_v3_migrates_without_changing_existing_configuration_or_identity() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v3.db");
    let s = Store::open(path.to_str().unwrap()).unwrap();
    s.bind_test_identity();
    s.setup("10.77.0.0/24", "hub.example:51820", 25).unwrap();
    s.add_group(&group("group")).unwrap();
    let mut p = peer("existing");
    s.create_peer_allocated(&mut p).unwrap();
    let identity = s.hub_identity().unwrap();
    drop(s);
    let db = Connection::open(&path).unwrap();
    legacy_forwards(&db);
    db.execute_batch(
        "DROP TABLE config_state; DROP TABLE pending_provisions; PRAGMA user_version=3;",
    )
    .unwrap();
    drop(db);
    let s = Store::open(path.to_str().unwrap()).unwrap();
    assert_eq!(s.hub_identity().unwrap(), identity);
    assert_eq!(s.peers().unwrap()[0].id, "existing");
    assert_eq!(s.peers().unwrap()[0].ipv4, "10.77.0.2");
    assert_eq!(
        s.network_settings().unwrap().unwrap().endpoint,
        "hub.example:51820"
    );
    assert_eq!(
        s.db.lock()
            .unwrap()
            .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        SCHEMA_VERSION
    );
    assert_eq!(s.recover_pending_provisions().unwrap(), 0);
}

#[test]
fn drifted_v3_is_rejected_without_migration() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("drift.db");
    drop(Store::open(path.to_str().unwrap()).unwrap());
    let db = Connection::open(&path).unwrap();
    legacy_forwards(&db);
    db.execute_batch("DROP TABLE config_state; DROP TABLE pending_provisions; CREATE INDEX drift ON peers(group_id); PRAGMA user_version=3;").unwrap();
    drop(db);
    assert!(Store::open(path.to_str().unwrap()).is_err());
    let db = Connection::open(&path).unwrap();
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        3
    );
    let count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_schema WHERE name='pending_provisions'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn canonical_v4_migrates_without_identity_or_inventory_loss() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v4.db");
    let s = Store::open(path.to_str().unwrap()).unwrap();
    s.bind_test_identity();
    s.setup("10.1.0.0/24", "hub.example:51820", 25).unwrap();
    s.add_group(&group("a")).unwrap();
    let identity = s.hub_identity().unwrap();
    drop(s);
    let db = Connection::open(&path).unwrap();
    legacy_forwards(&db);
    db.execute_batch("DROP TABLE config_state; PRAGMA user_version=4;")
        .unwrap();
    drop(db);
    let s = Store::open(path.to_str().unwrap()).unwrap();
    assert_eq!(s.revision().unwrap(), 0);
    assert_eq!(s.hub_identity().unwrap(), identity);
    assert_eq!(s.groups().unwrap()[0].id, "a");
    assert_eq!(
        s.db.lock()
            .unwrap()
            .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        SCHEMA_VERSION
    );
}

#[test]
fn drifted_v4_and_missing_revision_are_rejected_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad-v4.db");
    drop(Store::open(path.to_str().unwrap()).unwrap());
    let db = Connection::open(&path).unwrap();
    legacy_forwards(&db);
    db.execute_batch(
        "DROP TABLE config_state; CREATE INDEX drift ON groups(name); PRAGMA user_version=4;",
    )
    .unwrap();
    drop(db);
    let before = std::fs::read(&path).unwrap();
    assert!(Store::open(path.to_str().unwrap()).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let path = dir.path().join("missing-revision.db");
    drop(Store::open(path.to_str().unwrap()).unwrap());
    let db = Connection::open(&path).unwrap();
    db.execute("DELETE FROM config_state", []).unwrap();
    drop(db);
    let before = std::fs::read(&path).unwrap();
    assert!(Store::open(path.to_str().unwrap()).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn canonical_v5_backfills_listen_ports_and_preserves_revision_and_identity() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let store = Store::open(path.to_str().unwrap()).unwrap();
    store.bind_test_identity();
    store
        .setup("10.77.0.0/24", "hub.example:51820", 25)
        .unwrap();
    store.add_group(&group("group")).unwrap();
    store.create_peer_allocated(&mut peer("peer")).unwrap();
    for protocol in ["tcp", "udp"] {
        let mut f = forward(protocol);
        f.protocol = protocol.into();
        store.create_forward(&mut f).unwrap();
    }
    let revision = store.revision().unwrap();
    let identity = store.hub_identity().unwrap();
    let forwards = serde_json::to_value(store.forwards().unwrap()).unwrap();
    drop(store);
    let db = Connection::open(&path).unwrap();
    legacy_forwards(&db);
    db.pragma_update(None, "user_version", 5).unwrap();
    drop(db);
    let store = Store::open(path.to_str().unwrap()).unwrap();
    assert_eq!(store.revision().unwrap(), revision);
    assert_eq!(store.hub_identity().unwrap(), identity);
    assert_eq!(
        serde_json::to_value(store.forwards().unwrap()).unwrap(),
        forwards
    );
    drop(store);
    assert!(
        Store::open(path.to_str().unwrap()).is_ok(),
        "Migrated schema must match a fresh canonical schema"
    );
}

#[test]
fn invalid_listen_ports_and_drifted_v5_are_rejected_without_mutation() {
    for port in ["0", "65536", "-1", "'not-a-port'", "80.5"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let s = Store::open(path.to_str().unwrap()).unwrap();
        s.bind_test_identity();
        s.setup("10.77.0.0/24", "hub.example:51820", 25).unwrap();
        s.add_group(&group("group")).unwrap();
        s.create_peer_allocated(&mut peer("peer")).unwrap();
        s.create_forward(&mut forward("f")).unwrap();
        s.db.lock()
            .unwrap()
            .execute_batch(&format!("UPDATE forwards SET listen_port={port}"))
            .unwrap();
        drop(s);
        assert_current_rejected_unchanged(&path);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("drifted-v5");
    drop(Store::open(path.to_str().unwrap()).unwrap());
    let db = Connection::open(&path).unwrap();
    legacy_forwards(&db);
    db.execute_batch("CREATE INDEX drift ON forwards(name); PRAGMA user_version=5;")
        .unwrap();
    drop(db);
    let before = std::fs::read(&path).unwrap();
    assert!(Store::open(path.to_str().unwrap()).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn canonical_v6_migrates_with_peers_enabled_and_preserves_revision() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v6.db");
    let s = Store::open(path.to_str().unwrap()).unwrap();
    s.bind_test_identity();
    s.setup("10.77.0.0/24", "hub.example:51820", 25).unwrap();
    s.add_group(&group("group")).unwrap();
    s.create_peer_allocated(&mut peer("peer")).unwrap();
    let revision = s.revision().unwrap();
    drop(s);
    let db = Connection::open(&path).unwrap();
    db.execute_batch("DROP TABLE peer_psks; DROP TABLE disabled_peers; PRAGMA user_version=6;")
        .unwrap();
    drop(db);
    let s = Store::open(path.to_str().unwrap()).unwrap();
    assert!(s.peers().unwrap()[0].enabled);
    assert_eq!(s.revision().unwrap(), revision);
    s.update_peer("peer", None, Some(false), None).unwrap();
    drop(s);
    assert!(
        !Store::open(path.to_str().unwrap())
            .unwrap()
            .peers()
            .unwrap()[0]
            .enabled
    );
}

#[test]
fn v7_upgrade_preserves_legacy_peers_and_new_psks_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v7.db");
    let open = || Store::open(path.to_str().unwrap()).unwrap();
    let s = open();
    s.bind_test_identity();
    s.setup("10.77.0.0/24", "hub.example:51820", 25).unwrap();
    s.add_group(&group("group")).unwrap();
    s.create_peer_allocated(&mut peer("old")).unwrap();
    drop(s);
    Connection::open(&path)
        .unwrap()
        .execute_batch("DROP TABLE peer_psks; PRAGMA user_version=7;")
        .unwrap();
    let s = open();
    assert!(s.runtime_snapshot().unwrap().psks.is_empty());
    assert!(s
        .begin_peer_provision(&mut peer("new"), &[42; 32])
        .unwrap()
        .is_some());
    s.finish_peer_provision("new").unwrap();
    drop(s);
    let s = open();
    let snapshot = s.runtime_snapshot().unwrap();
    assert_eq!(snapshot.peers.len(), 2);
    assert_eq!(snapshot.psks.len(), 1);
    assert_eq!(snapshot.psks["new"].0, [42; 32]);
    s.remove_peer("new").unwrap();
    assert!(s.runtime_snapshot().unwrap().psks.is_empty());
}
