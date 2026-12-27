use super::{
    forwards::read_forwards,
    groups::read_groups,
    peers::{read_peers, read_visible_peers},
    read_revision,
    settings::read_network_settings,
    sql_error, Store,
};
use crate::model::{Configuration, NetworkSnapshot};

impl Store {
    pub fn runtime_snapshot(&self) -> rusqlite::Result<NetworkSnapshot> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let psks = tx
            .prepare_cached("SELECT peer_id,psk FROM peer_psks")?
            .query_map([], |row| {
                let key = row.get::<_, [u8; 32]>(1)?;
                if key == [0; 32] {
                    return Err(sql_error("invalid preshared key"));
                }
                Ok((row.get(0)?, crate::model::PresharedKey(key)))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let snapshot = NetworkSnapshot {
            psks,
            revision: read_revision(&tx)?,
            settings: read_network_settings(&tx)?,
            groups: read_groups(&tx)?,
            peers: read_peers(&tx)?,
            forwards: read_forwards(&tx)?,
        };
        tx.commit()?;
        Ok(snapshot)
    }

    pub fn revision(&self) -> rusqlite::Result<i64> {
        let db = self.lock()?;
        read_revision(&db)
    }

    pub fn configuration(&self) -> rusqlite::Result<Configuration> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let configuration = Configuration {
            revision: read_revision(&tx)?,
            settings: read_network_settings(&tx)?,
            groups: read_groups(&tx)?,
            peers: read_visible_peers(&tx)?,
            forwards: read_forwards(&tx)?,
        };
        tx.commit()?;
        Ok(configuration)
    }
}
