use super::*;

#[test]
fn bootstrap_serializes_two_connections_before_running_key_closures() {
    use std::{sync::mpsc, thread, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bootstrap.db");
    let first = std::sync::Arc::new(Store::open(path.to_str().unwrap()).unwrap());
    let second = std::sync::Arc::new(Store::open(path.to_str().unwrap()).unwrap());
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let key = [41u8; 32];
    let first_store = first.clone();
    let first_thread = thread::spawn(move || {
        first_store.bootstrap_hub_identity(
            || {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(key)
            },
            |_| panic!("unbound bootstrap used bound closure"),
            |k| Ok(*k),
        )
    });
    entered_rx.recv().unwrap();
    let (closure_tx, closure_rx) = mpsc::channel();
    let second_store = second.clone();
    let (busy_tx, busy_rx) = mpsc::channel();
    let (busy_release_tx, busy_release_rx) = mpsc::channel();
    let second_thread = thread::spawn(move || {
        BUSY_TEST_HOOK.with(|h| *h.borrow_mut() = Some((busy_tx, busy_release_rx)));
        second_store
            .db
            .lock()
            .unwrap()
            .busy_handler(Some(test_busy_handler))
            .unwrap();
        second_store.bootstrap_hub_identity(
            || {
                closure_tx.send("create").unwrap();
                Ok([99; 32])
            },
            |_| {
                closure_tx.send("load").unwrap();
                Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "alternate key file missing",
                ))
            },
            |k| Ok(*k),
        )
    });
    busy_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("second bootstrap encountered SQLite lock");
    assert!(closure_rx.try_recv().is_err());
    release_tx.send(()).unwrap();
    assert_eq!(first_thread.join().unwrap().unwrap(), key);
    busy_release_tx.send(()).unwrap();
    assert_eq!(
        closure_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        "load"
    );
    assert!(second_thread.join().unwrap().is_err());
    assert_eq!(
        second.hub_identity().unwrap(),
        Some(
            *boringtun::x25519::PublicKey::from(&boringtun::x25519::StaticSecret::from(key))
                .as_bytes()
        )
    );
}

#[test]
fn references_serialize_with_group_delete_for_all_operations_and_orders() {
    use std::{
        sync::{mpsc, Arc},
        thread,
        time::Duration,
    };
    for (write_op, delete_first) in [
        ("set_acl", true),
        ("set_acl", false),
        ("create_forward", true),
        ("create_forward", false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join(format!("refs-{write_op}-{delete_first}.db"));
        let seed = Store::open(path.to_str().unwrap()).unwrap();
        seed.bind_test_identity();
        seed.setup("10.77.0.0/24", "hub.example:51820", 25).unwrap();
        for id in ["victim", "source", "survivor"] {
            seed.add_group(&group(id)).unwrap();
        }
        seed.set_acl("source", &["survivor".into()]).unwrap();
        let mut peer = peer("peer");
        peer.group_id = "survivor".into();
        seed.create_peer_allocated(&mut peer).unwrap();
        drop(seed);
        let winner = Arc::new(Store::open(path.to_str().unwrap()).unwrap());
        let loser = Arc::new(Store::open(path.to_str().unwrap()).unwrap());
        let (acquired_tx, acquired_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (winner_done_tx, winner_done_rx) = mpsc::channel();
        let winner_store = winner.clone();
        let op = write_op.to_string();
        let winner_thread = thread::spawn(move || {
            TX_TEST_HOOK.with(|h| *h.borrow_mut() = Some((acquired_tx, release_rx)));
            let result = if delete_first {
                winner_store.remove_group("victim").map(|_| ())
            } else if op == "set_acl" {
                winner_store
                    .set_acl("source", &["victim".into(), "survivor".into()])
                    .map(|_| ())
            } else {
                let mut f = Forward {
                    id: "forward".into(),
                    name: "forward".into(),
                    protocol: "tcp".into(),
                    target_peer_id: "peer".into(),
                    listen_port: 8100,
                    target_port: 8100,
                    allowed_group_ids: ForwardAccess::Groups(vec![
                        "victim".into(),
                        "survivor".into(),
                    ]),
                };
                winner_store.create_forward(&mut f).map(|_| ())
            };
            let _ = winner_done_tx.send(result);
        });
        acquired_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("winner acquired BEGIN IMMEDIATE");
        let (busy_tx, busy_rx) = mpsc::channel();
        let (busy_release_tx, busy_release_rx) = mpsc::channel();
        let (loser_done_tx, loser_done_rx) = mpsc::channel();
        let loser_store = loser.clone();
        let loser_op = write_op.to_string();
        let loser_thread = thread::spawn(move || {
            BUSY_TEST_HOOK.with(|h| *h.borrow_mut() = Some((busy_tx, busy_release_rx)));
            loser_store
                .db
                .lock()
                .unwrap()
                .busy_handler(Some(test_busy_handler))
                .unwrap();
            let result = if delete_first {
                if loser_op == "set_acl" {
                    loser_store
                        .set_acl("source", &["victim".into()])
                        .map(|_| ())
                } else {
                    let mut f = Forward {
                        id: "loser".into(),
                        name: "loser".into(),
                        protocol: "udp".into(),
                        target_peer_id: "peer".into(),
                        listen_port: 8101,
                        target_port: 8101,
                        allowed_group_ids: ForwardAccess::Groups(vec!["victim".into()]),
                    };
                    loser_store.create_forward(&mut f).map(|_| ())
                }
            } else {
                loser_store.remove_group("victim").map(|_| ())
            };
            let _ = loser_done_tx.send(result);
        });
        busy_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("loser reached SQLite busy handler");
        assert!(winner_done_rx.try_recv().is_err());
        assert!(loser_done_rx.try_recv().is_err());
        assert!(acquired_rx.try_recv().is_err());
        release_tx.send(()).unwrap();
        assert!(winner_done_rx
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .is_ok());
        busy_release_tx.send(()).unwrap();
        let loser_result = loser_done_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        winner_thread.join().unwrap();
        loser_thread.join().unwrap();
        let db = Connection::open(&path).unwrap();
        let victim: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM groups WHERE id='victim')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let source: String = db
            .query_row("SELECT allowed FROM groups WHERE id='source'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let refs: Vec<String> = serde_json::from_str(&source).unwrap();
        let forwards: i64 = db
            .query_row("SELECT COUNT(*) FROM forwards", [], |r| r.get(0))
            .unwrap();
        if delete_first {
            assert!(!victim);
            assert!(loser_result
                .unwrap_err()
                .to_string()
                .contains("invalid group reference"));
            assert_eq!(refs, vec!["survivor"]);
            assert_eq!(forwards, 0);
        } else {
            assert!(loser_result.is_ok());
            assert!(!victim);
            assert_eq!(refs, vec!["survivor"]);
            assert_eq!(forwards, if write_op == "create_forward" { 1 } else { 0 });
            if write_op == "create_forward" {
                let stored: String = db
                    .query_row("SELECT allowed FROM forwards", [], |r| r.get(0))
                    .unwrap();
                assert_eq!(
                    serde_json::from_str::<Vec<String>>(&stored).unwrap(),
                    vec!["survivor"]
                );
            }
        }
        drop(db);
        drop(winner);
        drop(loser);
        let reopened = Store::open(path.to_str().unwrap()).unwrap();
        assert!(reopened.groups().unwrap().iter().all(|g| g.id != "victim"));
        assert!(reopened.group("source").unwrap().is_some());
    }
}

#[test]
fn open_serializes_behind_immediate_writer() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("locked");
    let path = p.clone();
    let (ready, wait) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        let db = Connection::open(path).unwrap();
        let tx = db.unchecked_transaction().unwrap();
        tx.execute_batch("CREATE TABLE sentinel(value INTEGER)")
            .unwrap();
        ready.send(()).unwrap();
        release_rx.recv().unwrap();
        tx.commit().unwrap();
    });
    wait.recv().unwrap();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        release_tx.send(()).unwrap();
    });
    assert!(Store::open(p.to_str().unwrap()).is_err());
    writer.join().unwrap();
    releaser.join().unwrap();
    let db = Connection::open(&p).unwrap();
    let exists: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='sentinel')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(exists);
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn policy_revision_serializes_competing_connections() {
    use std::{
        sync::{Arc, Barrier},
        thread,
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("race.db");
    let s = Store::open(path.to_str().unwrap()).unwrap();
    s.bind_test_identity();
    s.setup("10.1.0.0/24", "hub.example:51820", 25).unwrap();
    for id in ["a", "b", "c"] {
        s.add_group(&group(id)).unwrap();
    }
    let revision = s.revision().unwrap();
    drop(s);
    let barrier = Arc::new(Barrier::new(2));
    let threads: Vec<_> = ["b", "c"]
        .into_iter()
        .map(|target| {
            let path = path.clone();
            let barrier = barrier.clone();
            thread::spawn(move || {
                let s = Store::open(path.to_str().unwrap()).unwrap();
                barrier.wait();
                s.set_policy(
                    revision,
                    &[PolicyChange {
                        group_id: "a".into(),
                        allowed_groups: vec![target.into()],
                    }],
                )
            })
        })
        .collect();
    let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, Err(WriteError::Conflict { .. })))
            .count(),
        1
    );
    assert_eq!(
        Store::open(path.to_str().unwrap())
            .unwrap()
            .revision()
            .unwrap(),
        revision + 1
    );
}
