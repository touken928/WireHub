use super::*;

#[test]
fn fresh_database_initializes_current_schema() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("fresh");
    let s = Store::open(p.to_str().unwrap()).unwrap();
    assert_eq!(s.network_settings().unwrap(), None);
    drop(s);
    let db = Connection::open(&p).unwrap();
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        SCHEMA_VERSION
    );
    for table in ["groups", "peers", "forwards", "network_settings"] {
        let exists: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                [table],
                |r| r.get(0),
            )
            .unwrap();
        assert!(exists);
    }
}

#[test]
fn rejects_v1_unchanged_including_empty_database() {
    for populated in [false, true] {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("v1");
        let db = Connection::open(&p).unwrap();
        if populated {
            db.execute_batch("CREATE TABLE old(value TEXT); INSERT INTO old VALUES('keep')")
                .unwrap();
        }
        db.pragma_update(None, "user_version", 1).unwrap();
        drop(db);
        let before = std::fs::read(&p).unwrap();
        let error = Store::open(p.to_str().unwrap()).err().unwrap();
        assert!(error.to_string().contains("including v1"));
        assert_eq!(std::fs::read(&p).unwrap(), before);
    }
}
fn assert_v0_rejected_unchanged(path: &std::path::Path) {
    let before = std::fs::read(path).unwrap();
    let err = Store::open(path.to_str().unwrap()).err().unwrap();
    assert!(err.to_string().contains("unversioned database"));
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[test]
fn empty_legacy_rejected_unchanged() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("legacy");
    let db = Connection::open(&p).unwrap();
    db.execute_batch("CREATE TABLE groups(id TEXT PRIMARY KEY,name TEXT NOT NULL)")
        .unwrap();
    drop(db);
    assert_v0_rejected_unchanged(&p);
}

#[test]
fn populated_legacy_rejected_unchanged() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("legacy");
    let db = Connection::open(&p).unwrap();
    db.execute_batch("CREATE TABLE groups(id TEXT PRIMARY KEY,name TEXT NOT NULL);INSERT INTO groups VALUES('g','legacy')").unwrap();
    drop(db);
    assert_v0_rejected_unchanged(&p);
}

#[test]
fn version_zero_saved_settings_rejected_unchanged() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("settings");
    let db = Connection::open(&p).unwrap();
    db.execute_batch("CREATE TABLE network_settings(id INTEGER PRIMARY KEY,subnet TEXT,endpoint TEXT,persistent_keepalive INTEGER);INSERT INTO network_settings VALUES(1,'10.0.0.0/24','hub.example:51820',25)").unwrap();
    drop(db);
    assert_v0_rejected_unchanged(&p);
}

#[test]
fn version_zero_unrelated_objects_rejected_unchanged() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("unrelated");
    let db = Connection::open(&p).unwrap();
    db.execute_batch("CREATE TABLE unrelated(value TEXT)")
        .unwrap();
    drop(db);
    assert_v0_rejected_unchanged(&p);
}

#[test]
fn version_zero_sqlite_like_prefix_object_rejected_unchanged() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("sqlite-prefix");
    let db = Connection::open(&p).unwrap();
    db.execute_batch(
        "CREATE TABLE sqliteXlegacy(value TEXT); INSERT INTO sqliteXlegacy VALUES('preserve me')",
    )
    .unwrap();
    drop(db);
    assert_v0_rejected_unchanged(&p);
    let db = Connection::open(&p).unwrap();
    assert_eq!(
        db.query_row("SELECT value FROM sqliteXlegacy", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "preserve me"
    );
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn rejects_partial_peer_and_group_unique_name_indexes_unchanged() {
    for (table, index) in [
        ("peers", "peers_name_unique"),
        ("groups", "groups_name_unique"),
    ] {
        let change = format!(
            "DROP INDEX {index}; CREATE UNIQUE INDEX {index} ON {table}(name) WHERE name <> ''; "
        );
        let (_d, p) = current_db_with_index(&change);
        assert_current_rejected_unchanged(&p);
    }
}

#[test]
fn rejects_nocase_name_index_unchanged() {
    let (_d,p)=current_db_with_index("DROP INDEX groups_name_unique; CREATE UNIQUE INDEX groups_name_unique ON groups(name COLLATE NOCASE)");
    assert_current_rejected_unchanged(&p);
}

#[test]
fn rejects_partial_forward_unique_index_unchanged() {
    let (_d,p)=current_db_with_index("DROP TABLE forwards; CREATE TABLE forwards(id TEXT PRIMARY KEY,name TEXT NOT NULL,protocol TEXT NOT NULL,target_peer_id TEXT NOT NULL REFERENCES peers(id) ON DELETE CASCADE,listen_port INTEGER NOT NULL,target_port INTEGER NOT NULL,allowed TEXT NOT NULL); CREATE UNIQUE INDEX forwards_partial_unique ON forwards(protocol,listen_port) WHERE listen_port > 0");
    assert_current_rejected_unchanged(&p);
}

#[test]
fn rejects_adversarial_forward_column_shape_unchanged() {
    let (_d,p)=current_db_with_index("DROP TABLE forwards; CREATE TABLE forwards(id TEXT PRIMARY KEY,name TEXT NOT NULL,protocol TEXT NOT NULL,target_peer_id TEXT NOT NULL REFERENCES peers(id) ON DELETE CASCADE,listen_port INTEGER NOT NULL,target_port INTEGER NOT NULL,allowed TEXT NOT NULL,extra TEXT); CREATE UNIQUE INDEX forwards_unique ON forwards(protocol,listen_port)");
    assert_current_rejected_unchanged(&p);
}

#[test]
fn rejects_non_binary_forward_unique_index_unchanged() {
    let (_d,p)=current_db_with_index("DROP TABLE forwards; CREATE TABLE forwards(id TEXT PRIMARY KEY,name TEXT NOT NULL,protocol TEXT NOT NULL,target_peer_id TEXT NOT NULL REFERENCES peers(id) ON DELETE CASCADE,listen_port INTEGER NOT NULL,target_port INTEGER NOT NULL,allowed TEXT NOT NULL); CREATE UNIQUE INDEX forwards_unique ON forwards(protocol COLLATE NOCASE,listen_port)");
    assert_current_rejected_unchanged(&p);
}

#[test]
fn rejects_expression_key_indexes_unchanged_and_raw_database_allows_duplicate_names() {
    for change in [
        "DROP INDEX groups_name_unique; CREATE UNIQUE INDEX groups_name_unique ON groups(name,length(id))",
        "DROP INDEX peers_name_unique; CREATE UNIQUE INDEX peers_name_unique ON peers(name,length(id))",
        "DROP TABLE forwards; CREATE TABLE forwards(id TEXT PRIMARY KEY,name TEXT NOT NULL,protocol TEXT NOT NULL,target_peer_id TEXT NOT NULL REFERENCES peers(id) ON DELETE CASCADE,listen_port INTEGER NOT NULL,target_port INTEGER NOT NULL,allowed TEXT NOT NULL); CREATE UNIQUE INDEX forwards_expected_unique ON forwards(protocol,listen_port,length(id))",
    ] { let (_d,p)=current_db_with_index(change); assert_current_rejected_unchanged(&p); }

    let (_d,p)=current_db_with_index("DROP INDEX groups_name_unique; CREATE UNIQUE INDEX groups_name_unique ON groups(name,length(id)); DROP INDEX peers_name_unique; CREATE UNIQUE INDEX peers_name_unique ON peers(name,length(id))");
    let db = Connection::open(&p).unwrap();
    db.execute_batch("INSERT INTO groups(id,name) VALUES('g1','duplicate'),('group2','duplicate'); INSERT INTO peers(id,name,public_key,ipv4,group_id) VALUES('p1','duplicate','key1','10.0.0.2','g1'),('peer22','duplicate','key2','10.0.0.3','g1')").unwrap();
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM groups WHERE name='duplicate'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM peers WHERE name='duplicate'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
}

#[test]
fn future_version_rejected_unchanged() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("future");
    let db = Connection::open(&p).unwrap();
    db.execute_batch("CREATE TABLE existing(value TEXT)")
        .unwrap();
    db.pragma_update(None, "user_version", 99).unwrap();
    drop(db);
    let before = std::fs::read(&p).unwrap();
    assert!(Store::open(p.to_str().unwrap()).is_err());
    assert_eq!(std::fs::read(&p).unwrap(), before);
}

#[test]
fn exact_schema_rejects_unrelated_trigger_unchanged() {
    let (_d, p) =
        current_db_with_index("CREATE TRIGGER extra AFTER INSERT ON groups BEGIN SELECT 1; END;");
    assert_current_rejected_unchanged(&p);
}

#[test]
fn malformed_and_dangling_persisted_group_refs_reject_database_unchanged() {
    for (payload, expected) in [
        ("not-json", "malformed group references"),
        ("[\"missing\"]", "unknown group references"),
    ] {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("bad-data");
        let db = Connection::open(&p).unwrap();
        schema::create_schema(&db).unwrap();
        db.execute(
            "INSERT INTO hub_identity(id,public_key) VALUES(1,zeroblob(32))",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO groups(id,name,allowed) VALUES('g','group',?1)",
            [payload],
        )
        .unwrap();
        db.pragma_update(None, "user_version", SCHEMA_VERSION)
            .unwrap();
        drop(db);
        let error = match Store::open(p.to_str().unwrap()) {
            Ok(_) => panic!("invalid references unexpectedly accepted"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains(expected), "expected {expected}, got {error}");
        assert_current_rejected_unchanged(&p);
    }
}

#[test]
fn hub_identity_requires_single_strict_32_byte_blob() {
    let s = Store::open(":memory:").unwrap();
    assert!(s.bind_hub_identity(&[1; 32]).is_ok());
    assert_eq!(s.hub_identity().unwrap(), Some([1; 32]));
    let db = Connection::open_in_memory().unwrap();
    schema::create_schema(&db).unwrap();
    assert!(db
        .execute(
            "INSERT INTO hub_identity(id,public_key) VALUES(1,'text')",
            []
        )
        .is_err());
    assert!(db
        .execute(
            "INSERT INTO hub_identity(id,public_key) VALUES(1,zeroblob(31))",
            []
        )
        .is_err());
}

#[test]
fn malformed_identity_rows_reject_open_even_when_checks_are_ignored() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("malformed");
    let db = Connection::open(&p).unwrap();
    schema::create_schema(&db).unwrap();
    db.pragma_update(None, "ignore_check_constraints", true)
        .unwrap();
    legacy_forwards(&db);
    db.execute_batch(
        "INSERT INTO hub_identity(id,public_key) VALUES(1,'wrong-type'); DROP TABLE config_state; DROP TABLE pending_provisions; PRAGMA user_version=3;",
    )
    .unwrap();
    drop(db);
    assert!(Store::open(p.to_str().unwrap()).is_err());
}

#[test]
fn unbound_database_with_inventory_is_rejected() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("inventory");
    let db = Connection::open(&p).unwrap();
    schema::create_schema(&db).unwrap();
    db.execute("INSERT INTO groups(id,name) VALUES('g','g')", [])
        .unwrap();
    db.pragma_update(None, "user_version", SCHEMA_VERSION)
        .unwrap();
    drop(db);
    assert!(Store::open(p.to_str().unwrap()).is_err());
}

#[test]
fn configured_database_without_identity_and_wrong_bound_key_fail_without_mutation() {
    let s = Store::open(":memory:").unwrap();
    s.bind_test_identity();
    s.setup("10.77.0.0/24", "hub.example:51820", 25).unwrap();
    let db = s.db.lock().unwrap();
    db.execute("DELETE FROM hub_identity", []).unwrap();
    drop(db);
    assert!(s.hub_identity().is_err());
    let s = Store::open(":memory:").unwrap();
    s.bind_test_identity();
    let before = s.hub_identity().unwrap();
    assert!(s.bind_hub_identity(&[8; 32]).is_err());
    assert_eq!(s.hub_identity().unwrap(), before);
}
