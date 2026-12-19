use super::{commit_change, Store, WriteError, WriteResult};
use crate::model::{network, NetworkSettings};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

impl Store {
    #[cfg(test)]
    pub fn setup(
        &self,
        subnet: &str,
        endpoint: &str,
        keepalive: u32,
    ) -> WriteResult<NetworkSettings> {
        self.setup_versioned(subnet, endpoint, keepalive)
            .map(|(settings, _)| settings)
    }

    #[cfg(test)]
    pub fn update_settings(&self, endpoint: &str, keepalive: u32) -> WriteResult<NetworkSettings> {
        self.update_settings_versioned(endpoint, keepalive)
            .map(|(settings, _)| settings)
    }

    pub fn setup_versioned(
        &self,
        subnet: &str,
        endpoint: &str,
        keepalive: u32,
    ) -> WriteResult<(NetworkSettings, i64)> {
        let settings = network::validate_settings(subnet, endpoint, keepalive)
            .map_err(|_| WriteError::InvalidSettings)?;
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let identity: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM hub_identity WHERE id=1)",
            [],
            |r| r.get(0),
        )?;
        if !identity {
            return Err(WriteError::IdentityRequired);
        }
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM network_settings", [], |r| r.get(0))?;
        if count != 0 {
            return Err(WriteError::AlreadyConfigured);
        }
        tx.execute("INSERT INTO network_settings(id,subnet,endpoint,persistent_keepalive) VALUES(1,?1,?2,?3)",params![settings.subnet,settings.endpoint,settings.persistent_keepalive])?;
        let revision = commit_change(tx)?;
        Ok((settings, revision))
    }

    pub fn update_settings_versioned(
        &self,
        endpoint: &str,
        keepalive: u32,
    ) -> WriteResult<(NetworkSettings, i64)> {
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = read_network_settings(&tx)?.ok_or(WriteError::SetupRequired)?;
        let settings = network::validate_settings(&current.subnet, endpoint, keepalive)
            .map_err(|_| WriteError::InvalidSettings)?;
        let count = tx.execute(
            "UPDATE network_settings SET endpoint=?1,persistent_keepalive=?2 WHERE id=1",
            params![settings.endpoint, settings.persistent_keepalive],
        )?;
        if count != 1 {
            return Err(WriteError::SetupRequired);
        }
        let revision = commit_change(tx)?;
        Ok((settings, revision))
    }

    pub fn network_settings(&self) -> rusqlite::Result<Option<NetworkSettings>> {
        let db = self.lock()?;
        read_network_settings(&db)
    }
}

pub(super) fn read_network_settings(db: &Connection) -> rusqlite::Result<Option<NetworkSettings>> {
    db.query_row(
        "SELECT subnet,endpoint,persistent_keepalive FROM network_settings WHERE id=1",
        [],
        |r| {
            Ok(NetworkSettings {
                subnet: r.get(0)?,
                endpoint: r.get(1)?,
                persistent_keepalive: r.get::<_, u16>(2)?,
            })
        },
    )
    .optional()
}
