use super::{
    after_begin_immediate, check_revision, commit_change, ensure_setup, normalized_name,
    validate_group_refs, Store, WriteError, WriteResult,
};
use crate::model::Forward;
use rusqlite::{params, Connection, Transaction, TransactionBehavior};

impl Store {
    pub fn forwards(&self) -> rusqlite::Result<Vec<Forward>> {
        let db = self.lock()?;
        read_forwards(&db)
    }

    pub fn create_forward(&self, f: &mut Forward) -> WriteResult<i64> {
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        after_begin_immediate();
        ensure_setup(&tx)?;

        let sql =
            "INSERT INTO forwards(id,name,protocol,target_peer_id,target_port,allowed,listen_port)
                   VALUES(?1,?2,?3,?4,?5,?6,?7)";
        write_forward(tx, f, sql)
    }

    pub fn update_forward(&self, f: &mut Forward, expected: i64) -> Result<i64, WriteError> {
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        check_revision(&tx, expected)?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM forwards WHERE id=?1)",
            [&f.id],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(WriteError::MissingForward);
        }
        let sql = "UPDATE forwards SET name=?2,protocol=?3,target_peer_id=?4,
                   target_port=?5,allowed=?6,listen_port=?7 WHERE id=?1";
        write_forward(tx, f, sql)
    }

    pub fn remove_forward(&self, id: &str) -> WriteResult<(usize, i64)> {
        Ok(self.delete_rows("DELETE FROM forwards WHERE id=?1", [id])?)
    }
}

pub(super) fn read_forwards(db: &Connection) -> rusqlite::Result<Vec<Forward>> {
    let mut q=db.prepare_cached("SELECT id,trim(name),protocol,target_peer_id,target_port,allowed,listen_port FROM forwards ORDER BY id")?;
    let rows = q.query_map([], |r| {
        let raw: String = r.get(5)?;
        Ok(Forward {
            id: r.get(0)?,
            name: r.get(1)?,
            protocol: r.get(2)?,
            target_peer_id: r.get(3)?,
            listen_port: r.get(6)?,
            target_port: r.get(4)?,
            allowed_group_ids: serde_json::from_str(&raw)
                .map_err(|_| rusqlite::Error::InvalidQuery)?,
        })
    })?;
    rows.collect()
}

fn write_forward(tx: Transaction<'_>, f: &mut Forward, sql: &str) -> WriteResult<i64> {
    let name = normalized_name(&f.name)?;
    validate_group_refs(&tx, f.allowed_group_ids.group_ids())?;
    if !super::peers::visible_peer_exists(&tx, &f.target_peer_id)? {
        return Err(WriteError::InvalidTarget);
    }
    let access = f.allowed_group_ids.clone().normalized();
    let allowed = serde_json::to_string(&access).map_err(|_| rusqlite::Error::InvalidQuery)?;
    tx.execute(
        sql,
        params![
            f.id,
            name,
            f.protocol,
            f.target_peer_id,
            f.target_port,
            allowed,
            f.listen_port
        ],
    )?;
    let revision = commit_change(tx)?;
    f.name = name;
    f.allowed_group_ids = access;
    Ok(revision)
}
