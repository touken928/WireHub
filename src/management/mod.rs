//! Administrative use cases. No HTTP extractors, response codes or SQL here.
mod error;
mod provision;

use crate::{
    kernel::{Activation, ChangeError, KernelHandle},
    model::{Configuration, Forward, Group, NetworkSettings, NewForward, Peer, PolicyChange},
    storage::{Store, WriteError, WriteResult},
};
pub use error::{Error, Resource};
use rand::RngCore;
use std::sync::Arc;

#[derive(Clone)]
pub struct Management {
    store: Arc<Store>,
    kernel: KernelHandle,
    hub_public: String,
}

pub struct PeerSummary {
    pub peer: Peer,
    pub last_data_unix: Option<i64>,
}

pub struct Status {
    pub ready: bool,
    pub persisted_revision: i64,
    pub applied_revision: Option<i64>,
    pub activation_failed: bool,
}

fn new_id() -> String {
    let mut bytes = [0; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

impl Management {
    pub fn new(store: Arc<Store>, kernel: KernelHandle, hub_public: String) -> Self {
        Self {
            store,
            kernel,
            hub_public,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.kernel.is_ready()
    }

    pub fn status(&self) -> Result<Status, Error> {
        let status = self.kernel.status();
        Ok(Status {
            ready: status.is_ready(),
            persisted_revision: self.store.revision().map_err(|_| Error::Database)?,
            applied_revision: status.applied_revision,
            activation_failed: status.last_error.is_some(),
        })
    }

    pub fn configuration(&self) -> Result<Configuration, Error> {
        self.store.configuration().map_err(|_| Error::Database)
    }

    pub fn settings(&self) -> Result<Option<NetworkSettings>, Error> {
        self.store.network_settings().map_err(|_| Error::Database)
    }

    pub fn groups(&self) -> Result<Vec<Group>, Error> {
        self.store.groups().map_err(|_| Error::Database)
    }

    pub fn forwards(&self) -> Result<Vec<Forward>, Error> {
        self.store.forwards().map_err(|_| Error::Database)
    }

    pub async fn peers(&self) -> Result<Vec<PeerSummary>, Error> {
        let peers = self.store.peers().map_err(|_| Error::Database)?;
        let stats = self.kernel.stats().await;
        Ok(peers
            .into_iter()
            .map(|mut peer| {
                let last_data_unix = stats.get(&peer.id).and_then(|sample| {
                    peer.received_bytes = sample.rx_bytes;
                    peer.sent_bytes = sample.tx_bytes;
                    peer.last_handshake_unix = sample.last_handshake_unix;
                    sample.last_data_unix
                });
                PeerSummary {
                    peer,
                    last_data_unix,
                }
            })
            .collect())
    }

    async fn change<T, E: Into<Error>>(
        &self,
        write: impl FnOnce(&Store) -> Result<(T, i64), E>,
    ) -> Result<T, Error> {
        Ok(self.kernel.apply_change(|| write(&self.store)).await?.value)
    }

    pub async fn setup(
        &self,
        subnet: &str,
        endpoint: &str,
        keepalive: u32,
    ) -> Result<NetworkSettings, Error> {
        self.change(|store| store.setup(subnet, endpoint, keepalive))
            .await
    }

    pub async fn update_settings(
        &self,
        endpoint: &str,
        keepalive: u32,
    ) -> Result<NetworkSettings, Error> {
        self.change(|store| store.update_settings(endpoint, keepalive))
            .await
    }

    pub async fn apply_policy(
        &self,
        expected: i64,
        changes: &[PolicyChange],
    ) -> Result<Activation<Vec<Group>>, Error> {
        Ok(self
            .kernel
            .apply_change(|| {
                self.store
                    .set_policy(expected, changes)
                    .map_err(|error| Error::resource(error, Resource::Group))
            })
            .await?)
    }

    pub async fn set_acl(
        &self,
        id: String,
        expected: i64,
        allowed_groups: Vec<String>,
    ) -> Result<(Group, i64), Error> {
        let change = PolicyChange {
            group_id: id,
            allowed_groups,
        };
        let result = self
            .apply_policy(expected, std::slice::from_ref(&change))
            .await?;
        let group = result
            .value
            .into_iter()
            .find(|group| group.id == change.group_id)
            .ok_or(Error::Database)?;
        Ok((group, result.persisted_revision))
    }

    async fn edit<T>(
        &self,
        resource: Resource,
        write: impl FnOnce(&Store) -> WriteResult<(T, i64)>,
    ) -> Result<T, Error> {
        self.change(|store| write(store).map_err(|error| Error::resource(error, resource)))
            .await
    }

    pub async fn create_group(&self, name: &str) -> Result<Group, Error> {
        self.edit(Resource::Group, |store| {
            let group = Group {
                id: new_id(),
                name: name.trim().to_owned(),
                allowed_groups: vec![],
            };
            let revision = store.add_group(&group)?;
            Ok((group, revision))
        })
        .await
    }

    pub async fn save_forward(
        &self,
        input: NewForward,
        existing: Option<(String, i64)>,
    ) -> Result<Forward, Error> {
        let (id, expected) = match existing {
            Some((id, revision)) => (id, Some(revision)),
            None => (new_id(), None),
        };
        let mut forward = input.into_forward(id).ok_or(Error::InvalidForward)?;
        self.edit(Resource::Forward, |store| {
            let revision = match expected {
                Some(revision) => store.update_forward(&mut forward, revision)?,
                None => store.create_forward(&mut forward)?,
            };
            Ok((forward, revision))
        })
        .await
    }

    pub async fn move_peer(&self, id: &str, group: &str) -> Result<Peer, Error> {
        self.edit(Resource::Peer, |store| store.move_peer(id, group))
            .await
    }

    pub async fn update_peer(
        &self,
        id: &str,
        name: Option<&str>,
        enabled: Option<bool>,
    ) -> Result<Peer, Error> {
        if name.is_none() && enabled.is_none() {
            return Err(Error::EmptyUpdate);
        }
        self.edit(Resource::Peer, |store| store.update_peer(id, name, enabled))
            .await
    }

    pub async fn delete(&self, resource: Resource, id: &str) -> Result<(), Error> {
        self.change(|store| {
            let (count, revision) = match resource {
                Resource::Peer => store.remove_peer(id),
                Resource::Group => store.remove_group(id),
                Resource::Forward => store.remove_forward(id),
            }
            .map_err(|error| match error {
                WriteError::Constraint => Error::InUse,
                other => other.into(),
            })?;
            if count == 0 {
                return Err(Error::Missing(resource));
            }
            Ok(((), revision))
        })
        .await
    }
}

#[cfg(test)]
mod tests;
