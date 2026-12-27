use super::{
    commit_change, normalized_name, sql_error, validate_group_refs, Store, WriteError, WriteResult,
};
use crate::model::{network::Subnet24, Peer};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

impl Store {
    pub fn peers(&self) -> rusqlite::Result<Vec<Peer>> {
        let db = self.lock()?;
        read_visible_peers(&db)
    }

    #[cfg(test)]
    pub fn add_peer(&self, p: &Peer) -> WriteResult<()> {
        let name = normalized_name(&p.name)?;
        self.lock()?.execute(
            "INSERT INTO peers(id,name,public_key,ipv4,group_id) VALUES(?1,?2,?3,?4,?5)",
            params![p.id, name, p.public_key, p.ipv4, p.group_id],
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub fn create_peer_allocated(&self, p: &mut Peer) -> WriteResult<bool> {
        self.allocate_peer(p, None)
            .map(|revision| revision.is_some())
    }

    pub fn begin_peer_provision(&self, p: &mut Peer, psk: &[u8; 32]) -> WriteResult<Option<i64>> {
        self.allocate_peer(p, Some(psk))
    }

    fn allocate_peer(&self, p: &mut Peer, psk: Option<&[u8; 32]>) -> WriteResult<Option<i64>> {
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let subnet = settings_subnet(&tx)?;
        validate_group_refs(&tx, std::slice::from_ref(&p.group_id))?;
        let name = normalized_name(&p.name)?;
        let Some(ip) = find_free_peer_ip(&tx, subnet)? else {
            return Ok(None);
        };
        tx.execute(
            "INSERT INTO peers(id,name,public_key,ipv4,group_id) VALUES(?1,?2,?3,?4,?5)",
            params![p.id, name, p.public_key, ip, p.group_id],
        )?;
        if let Some(psk) = psk {
            tx.execute(
                "INSERT INTO peer_psks(peer_id,psk) VALUES(?1,?2)",
                params![p.id, psk],
            )?;
            tx.execute(
                "INSERT INTO pending_provisions(peer_id) VALUES(?1)",
                [&p.id],
            )?;
        }
        let revision = commit_change(tx)?;
        p.ipv4 = ip;
        p.name = name;
        Ok(Some(revision))
    }

    pub fn finish_peer_provision(&self, id: &str) -> rusqlite::Result<usize> {
        self.lock()?
            .execute("DELETE FROM pending_provisions WHERE peer_id=?1", [id])
    }

    /// Startup recovery removes public-only records whose private configuration
    /// was never handed to the HTTP response. The journal never contains secrets.
    pub fn recover_pending_provisions(&self) -> rusqlite::Result<usize> {
        self.delete_rows(
            "DELETE FROM peers WHERE id IN (SELECT peer_id FROM pending_provisions)",
            [],
        )
        .map(|(rows, _)| rows)
    }

    pub fn move_peer(&self, id: &str, g: &str) -> WriteResult<(Peer, i64)> {
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        validate_group_refs(&tx, &[g.to_string()])?;
        tx.execute("UPDATE peers SET group_id=?2 WHERE id=?1", params![id, g])?;
        commit_peer(tx, id)
    }

    pub fn remove_peer(&self, id: &str) -> WriteResult<(usize, i64)> {
        Ok(self.delete_rows("DELETE FROM peers WHERE id=?1", [id])?)
    }

    pub fn update_peer(
        &self,
        id: &str,
        name: Option<&str>,
        enabled: Option<bool>,
    ) -> WriteResult<(Peer, i64)> {
        let name = name.map(normalized_name).transpose()?;
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !visible_peer_exists(&tx, id)? {
            return Err(WriteError::Missing);
        }
        if let Some(name) = name {
            tx.execute("UPDATE peers SET name=?2 WHERE id=?1", params![id, name])?;
        }
        match enabled {
            Some(true) => {
                tx.execute("DELETE FROM disabled_peers WHERE peer_id=?1", [id])?;
            }
            Some(false) => {
                tx.execute(
                    "INSERT OR IGNORE INTO disabled_peers(peer_id) VALUES(?1)",
                    [id],
                )?;
            }
            None => {}
        }
        commit_peer(tx, id)
    }
}

pub(super) fn visible_peer_exists(tx: &Transaction<'_>, id: &str) -> rusqlite::Result<bool> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM peers WHERE id=?1
                  AND id NOT IN (SELECT peer_id FROM pending_provisions))",
        [id],
        |row| row.get(0),
    )
}

fn peer_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Peer> {
    Ok(Peer {
        id: r.get(0)?,
        name: r.get(1)?,
        public_key: r.get(2)?,
        ipv4: r.get(3)?,
        group_id: r.get(4)?,
        received_bytes: r.get(5)?,
        sent_bytes: r.get(6)?,
        last_handshake_unix: r.get(7)?,
        enabled: r.get(8)?,
    })
}

pub(super) fn read_peers(db: &Connection) -> rusqlite::Result<Vec<Peer>> {
    let mut q = db.prepare_cached("SELECT id,trim(name),public_key,ipv4,group_id,rx,tx,last_handshake,NOT EXISTS(SELECT 1 FROM disabled_peers WHERE peer_id=peers.id) FROM peers")?;
    let rows = q.query_map([], peer_from_row)?;
    rows.collect()
}

pub(super) fn read_visible_peers(db: &Connection) -> rusqlite::Result<Vec<Peer>> {
    let mut q = db.prepare_cached("SELECT id,trim(name),public_key,ipv4,group_id,rx,tx,last_handshake,NOT EXISTS(SELECT 1 FROM disabled_peers WHERE peer_id=peers.id) FROM peers WHERE id NOT IN (SELECT peer_id FROM pending_provisions)")?;
    let rows = q.query_map([], peer_from_row)?;
    rows.collect()
}

fn find_free_peer_ip(tx: &Transaction<'_>, subnet: Subnet24) -> rusqlite::Result<Option<String>> {
    let mut used = [false; 256];
    let mut query = tx.prepare("SELECT ipv4 FROM peers")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let raw: &str = row
            .get_ref(0)?
            .as_str()
            .map_err(|_| rusqlite::Error::InvalidQuery)?;
        if let Ok(ip) = raw.parse::<std::net::Ipv4Addr>() {
            let host = ip.octets()[3];
            if subnet.peer_ip(host) == Some(ip) {
                used[host as usize] = true;
            }
        }
    }
    Ok((2..=254)
        .find(|&host| !used[host as usize])
        .and_then(|host| subnet.peer_ip(host))
        .map(|ip| ip.to_string()))
}

fn settings_subnet(tx: &Transaction<'_>) -> WriteResult<Subnet24> {
    let raw: Option<String> = tx
        .query_row("SELECT subnet FROM network_settings WHERE id=1", [], |r| {
            r.get(0)
        })
        .optional()?;
    Subnet24::parse(&raw.ok_or(WriteError::SetupRequired)?).map_err(|error| sql_error(error).into())
}

// Read the response before commit so a later write cannot change this result.
fn commit_peer(tx: Transaction<'_>, id: &str) -> WriteResult<(Peer, i64)> {
    let peer=        tx.query_row(
            "SELECT id,trim(name),public_key,ipv4,group_id,rx,tx,last_handshake,NOT EXISTS(SELECT 1 FROM disabled_peers WHERE peer_id=peers.id) FROM peers WHERE id=?1 AND id NOT IN (SELECT peer_id FROM pending_provisions)",
            [id],
            peer_from_row,
        )
        .optional()?.ok_or(WriteError::Missing)?;
    Ok((peer, commit_change(tx)?))
}
