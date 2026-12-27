use super::{
    advance_revision, after_begin_immediate, check_revision, commit_change, ensure_setup,
    normalized_name, sql_error, Store, WriteError, WriteResult,
};
use crate::model::{Group, PolicyChange};
use rusqlite::{params, Connection, Transaction, TransactionBehavior};
use std::collections::HashSet;

impl Store {
    pub fn groups(&self) -> rusqlite::Result<Vec<Group>> {
        let db = self.lock()?;
        read_groups(&db)
    }

    pub fn set_policy(
        &self,
        expected: i64,
        changes: &[PolicyChange],
    ) -> WriteResult<(Vec<Group>, i64)> {
        if expected < 0 || changes.is_empty() {
            return Err(WriteError::Invalid(
                "expected revision and nonempty changes are required".into(),
            ));
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        after_begin_immediate();

        check_revision(&tx, expected)?;
        let ids = tx
            .prepare("SELECT id FROM groups")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        let mut seen = HashSet::new();
        for change in changes {
            if !seen.insert(&change.group_id) {
                return Err(WriteError::Invalid("duplicate source group".into()));
            }
            if !ids.contains(&change.group_id) {
                return Err(WriteError::MissingGroup);
            }
            if change.allowed_groups.iter().any(|id| !ids.contains(id)) {
                return Err(WriteError::Invalid("unknown group reference".into()));
            }
        }
        {
            let mut update = tx.prepare("UPDATE groups SET allowed=?2 WHERE id=?1")?;
            for change in changes {
                let mut allowed: Vec<_> = change.allowed_groups.iter().collect();
                allowed.sort_unstable();
                allowed.dedup();
                let encoded =
                    serde_json::to_string(&allowed).map_err(|_| rusqlite::Error::InvalidQuery)?;
                update.execute(params![change.group_id, encoded])?;
            }
        }
        let revision = advance_revision(&tx)?;
        let groups = read_groups(&tx)?;
        tx.commit()?;
        Ok((groups, revision))
    }

    #[cfg(test)]
    pub fn group(&self, id: &str) -> rusqlite::Result<Option<Group>> {
        Ok(self.groups()?.into_iter().find(|x| x.id == id))
    }

    pub fn add_group(&self, g: &Group) -> WriteResult<i64> {
        let name = normalized_name(&g.name)?;
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_setup(&tx)?;
        tx.execute(
            "INSERT INTO groups(id,name,allowed) VALUES(?1,?2,'[]')",
            params![g.id, name],
        )?;
        Ok(commit_change(tx)?)
    }

    pub fn remove_group(&self, id: &str) -> WriteResult<(usize, i64)> {
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        after_begin_immediate();
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM groups WHERE id=?1)",
            [id],
            |r| r.get(0),
        )?;
        if !exists {
            return Ok(super::commit_rows(tx, 0)?);
        }

        remove_group_references(&tx, id)?;
        let removed = tx.execute("DELETE FROM groups WHERE id=?1", [id])?;
        Ok(super::commit_rows(tx, removed)?)
    }

    #[cfg(test)]
    pub fn set_acl(&self, id: &str, allowed: &[String]) -> WriteResult<usize> {
        let encoded = serde_json::to_string(allowed).map_err(|_| rusqlite::Error::InvalidQuery)?;
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        after_begin_immediate();
        let source: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM groups WHERE id=?1)",
            [id],
            |r| r.get(0),
        )?;
        if !source {
            return Ok(0);
        }
        super::validate_group_refs(&tx, allowed)?;
        let n = tx.execute(
            "UPDATE groups SET allowed=?2 WHERE id=?1",
            params![id, encoded],
        )?;
        if n != 0 {
            advance_revision(&tx)?;
        }
        tx.commit()?;
        Ok(n)
    }
}

pub(super) fn read_groups(db: &Connection) -> rusqlite::Result<Vec<Group>> {
    let mut q = db.prepare_cached("SELECT id,name,allowed FROM groups")?;
    let rows = q.query_map([], |r| {
        let a: String = r.get(2)?;
        let allowed = serde_json::from_str(&a).map_err(|_| rusqlite::Error::InvalidQuery)?;
        Ok(Group {
            id: r.get(0)?,
            name: r.get(1)?,
            allowed_groups: allowed,
        })
    })?;
    rows.collect()
}

fn remove_group_references(tx: &Transaction<'_>, id: &str) -> rusqlite::Result<()> {
    let groups = changed_references(
        tx,
        "SELECT id,allowed FROM groups",
        |refs: &mut Vec<String>| {
            let before = refs.len();
            refs.retain(|reference| reference != id);
            refs.len() != before
        },
    )?;
    let forwards = changed_references(
        tx,
        "SELECT id,allowed FROM forwards",
        |access: &mut crate::model::ForwardAccess| access.remove_group(id),
    )?;
    for (sql, updates) in [
        ("UPDATE groups SET allowed=?2 WHERE id=?1", groups),
        ("UPDATE forwards SET allowed=?2 WHERE id=?1", forwards),
    ] {
        if updates.is_empty() {
            continue;
        }
        let mut statement = tx.prepare(sql)?;
        for (row_id, refs) in updates {
            statement.execute(params![row_id, refs])?;
        }
    }
    Ok(())
}

// Finish both scans before updating either table.
fn changed_references<T: serde::de::DeserializeOwned + serde::Serialize>(
    tx: &Transaction<'_>,
    sql: &str,
    remove: impl Fn(&mut T) -> bool,
) -> rusqlite::Result<Vec<(String, String)>> {
    let mut updates = Vec::new();
    let mut query = tx.prepare(sql)?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let raw: String = row.get(1)?;
        let mut refs =
            serde_json::from_str(&raw).map_err(|_| sql_error("malformed group references"))?;
        if remove(&mut refs) {
            let encoded =
                serde_json::to_string(&refs).map_err(|_| rusqlite::Error::InvalidQuery)?;
            updates.push((row.get(0)?, encoded));
        }
    }
    Ok(updates)
}
