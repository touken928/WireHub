//! SQLite transactions, configuration revisions and database lifecycle.
mod error;
mod forwards;
mod groups;
mod identity;
mod instance_lock;
mod peers;
mod schema;
mod settings;
mod snapshot;
#[cfg(test)]
mod tests;

pub use error::{WriteError, WriteResult};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use std::sync::Mutex;

pub struct Store {
    db: Mutex<Connection>,
    _instance_lock: Option<instance_lock::InstanceLock>,
}

#[cfg(test)]
use tests::after_begin_immediate;
#[cfg(not(test))]
fn after_begin_immediate() {}

impl Store {
    fn lock(&self) -> rusqlite::Result<std::sync::MutexGuard<'_, Connection>> {
        self.db.lock().map_err(|_| rusqlite::Error::InvalidQuery)
    }

    /// Open the service database while holding its process-wide instance lock.
    pub fn open_service(path: &std::path::Path) -> std::io::Result<Self> {
        let (normalized, lock) = instance_lock::InstanceLock::acquire(path)?;
        schema::open(&normalized, Some(lock)).map_err(io_db)
    }

    #[cfg(test)]
    pub fn open(path: &str) -> rusqlite::Result<Self> {
        schema::open(std::path::Path::new(path), None)
    }

    fn delete_rows(
        &self,
        sql: &str,
        values: impl rusqlite::Params,
    ) -> rusqlite::Result<(usize, i64)> {
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let removed = tx.execute(sql, values)?;
        commit_rows(tx, removed)
    }
}

// Idempotent cleanup still needs a revision to confirm a prior deletion.
fn commit_rows(tx: Transaction<'_>, rows: usize) -> rusqlite::Result<(usize, i64)> {
    let revision = if rows == 0 {
        read_revision(&tx)?
    } else {
        advance_revision(&tx)?
    };
    tx.commit()?;
    Ok((rows, revision))
}

fn read_revision(db: &Connection) -> rusqlite::Result<i64> {
    db.prepare_cached("SELECT revision FROM config_state WHERE id=1")?
        .query_row([], |r| r.get(0))
}

fn check_revision(tx: &Transaction<'_>, expected: i64) -> Result<(), WriteError> {
    let revision = read_revision(tx)?;
    if revision != expected {
        return Err(WriteError::Conflict { revision });
    }
    Ok(())
}

fn advance_revision(tx: &Transaction<'_>) -> rusqlite::Result<i64> {
    tx.query_row(
        "UPDATE config_state SET revision=revision+1 WHERE id=1 RETURNING revision",
        [],
        |r| r.get(0),
    )
}

fn commit_change(tx: Transaction<'_>) -> rusqlite::Result<i64> {
    let revision = advance_revision(&tx)?;
    tx.commit()?;
    Ok(revision)
}

fn validate_group_refs<S: AsRef<str>>(tx: &Transaction<'_>, refs: &[S]) -> WriteResult<()> {
    let mut query = tx.prepare_cached("SELECT EXISTS(SELECT 1 FROM groups WHERE id=?1)")?;
    for id in refs {
        let exists: bool = query.query_row([id.as_ref()], |r| r.get(0))?;
        if !exists {
            return Err(WriteError::InvalidGroup);
        }
    }
    Ok(())
}

fn ensure_setup(tx: &Transaction<'_>) -> WriteResult<()> {
    let _: String = tx
        .query_row("SELECT subnet FROM network_settings WHERE id=1", [], |r| {
            r.get(0)
        })
        .optional()?
        .ok_or(WriteError::SetupRequired)?;
    Ok(())
}

fn normalized_name(name: &str) -> WriteResult<String> {
    let value = name.trim();
    if value.is_empty() {
        return Err(WriteError::EmptyName);
    }
    Ok(value.into())
}

fn sql_error(message: impl Into<String>) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        message.into(),
    )))
}

fn io_db(e: rusqlite::Error) -> std::io::Error {
    std::io::Error::other(e.to_string())
}
