mod concurrency;
mod inventory;
mod locking;
mod migrations;
mod policy;
mod validation;

use super::{schema::SCHEMA_VERSION, *};
use crate::model::{Forward, ForwardAccess, Group, Peer, PolicyChange};
use rusqlite::Connection;

impl Store {
    pub(crate) fn set_acl(&self, id: &str, allowed: &[String]) -> WriteResult<()> {
        let change = PolicyChange {
            group_id: id.into(),
            allowed_groups: allowed.to_vec(),
        };
        self.set_policy(self.revision()?, &[change]).map(|_| ())
    }
}

type Hook =
    std::cell::RefCell<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>;
thread_local! {
    static TX_TEST_HOOK: Hook = const { std::cell::RefCell::new(None) };
    static BUSY_TEST_HOOK: Hook = const { std::cell::RefCell::new(None) };
}

pub(super) fn after_begin_immediate() {
    TX_TEST_HOOK.with(|h| {
        if let Some((tx, rx)) = h.borrow().as_ref() {
            let _ = tx.send(());
            let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
        }
    });
}
fn test_busy_handler(_: i32) -> bool {
    BUSY_TEST_HOOK.with(|h| {
        h.borrow()
            .as_ref()
            .map(|(tx, rx)| {
                let _ = tx.send(());
                rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok()
            })
            .unwrap_or(false)
    })
}

fn legacy_forwards(db: &Connection) {
    db.execute_batch("DROP TABLE peer_psks; DROP TABLE disabled_peers;")
        .unwrap();
    db.execute_batch("ALTER TABLE forwards RENAME TO forwards_new; CREATE TABLE forwards(id TEXT PRIMARY KEY,name TEXT NOT NULL,protocol TEXT NOT NULL,target_peer_id TEXT NOT NULL REFERENCES peers(id) ON DELETE CASCADE,target_port INTEGER NOT NULL,allowed TEXT NOT NULL,UNIQUE(protocol,target_port)); INSERT INTO forwards(id,name,protocol,target_peer_id,target_port,allowed) SELECT id,name,protocol,target_peer_id,target_port,allowed FROM forwards_new; DROP TABLE forwards_new; ").unwrap();
}

fn group(id: &str) -> Group {
    Group {
        id: id.into(),
        name: id.into(),
        allowed_groups: vec![],
    }
}
fn peer(id: &str) -> Peer {
    Peer {
        id: id.into(),
        name: id.into(),
        public_key: format!("key-{id}"),
        ipv4: String::new(),
        group_id: "group".into(),
        enabled: true,
        received_bytes: 0,
        sent_bytes: 0,
        last_handshake_unix: None,
    }
}
fn forward(id: &str) -> Forward {
    Forward {
        id: id.into(),
        name: id.into(),
        protocol: "tcp".into(),
        target_peer_id: "peer".into(),
        listen_port: 9000,
        target_port: 9000,
        allowed_group_ids: ForwardAccess::Groups(vec!["group".into()]),
    }
}
fn store() -> Store {
    let s = Store::open(":memory:").unwrap();
    s.bind_test_identity();
    s.setup("10.77.0.0/24", "hub.example:51820", 25).unwrap();
    s
}

fn assert_current_rejected_unchanged(path: &std::path::Path) {
    let before = std::fs::read(path).unwrap();
    assert!(Store::open(path.to_str().unwrap()).is_err());
    assert_eq!(std::fs::read(path).unwrap(), before);
    let db = Connection::open(path).unwrap();
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        SCHEMA_VERSION
    );
}
fn current_db_with_index(index_change: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("current");
    let db = Connection::open(&p).unwrap();
    schema::create_schema(&db).unwrap();
    db.pragma_update(None, "user_version", SCHEMA_VERSION)
        .unwrap();
    db.execute_batch(index_change).unwrap();
    drop(db);
    (d, p)
}
