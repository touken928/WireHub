use super::{new_id, Error, Management, WriteError};
use crate::{kernel::ChangeError, model::Peer};
use boringtun::x25519::{PublicKey, StaticSecret};
use rand::{rngs::OsRng, RngCore};

fn render_config(
    private_key: &str,
    psk: &[u8; 32],
    peer: &Peer,
    hub_public: &str,
    settings: &crate::model::NetworkSettings,
) -> String {
    let psk = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, psk);
    format!(
        "[Interface]\nPrivateKey = {private_key}\nAddress = {}/32\nMTU = 1420\n\n[Peer]\nPublicKey = {}\nPresharedKey = {psk}\nEndpoint = {}\nAllowedIPs = {}\nPersistentKeepalive = {}\n",
        peer.ipv4, hub_public, settings.endpoint, settings.subnet, settings.persistent_keepalive,
    )
}

async fn cleanup_failed_provision(
    state: &Management,
    peer_id: &str,
) -> Result<(), ChangeError<WriteError>> {
    state
        .kernel
        .apply_change(|| state.store.remove_peer(peer_id))
        .await
        .map(|_| ())
}

async fn cleanup_failed_provision_until_done(state: &Management, peer_id: &str) {
    let mut delay = std::time::Duration::from_millis(25);
    loop {
        match cleanup_failed_provision(state, peer_id).await {
            Ok(()) => return,
            Err(error) if error.is_stopped() => return,
            Err(_) => {}
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(std::time::Duration::from_secs(1));
    }
}

struct ProvisionGuard {
    state: Management,
    peer_id: String,
    armed: bool,
}

impl ProvisionGuard {
    async fn cleanup(&mut self) -> bool {
        let cleaned = cleanup_failed_provision(&self.state, &self.peer_id)
            .await
            .is_ok();
        if cleaned {
            self.armed = false;
        }
        cleaned
    }
}

impl Drop for ProvisionGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let state = self.state.clone();
        let peer_id = self.peer_id.clone();
        // Cancellation cannot await cleanup. Keep it alive independently of
        // the HTTP connection; the durable journal covers process termination.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                cleanup_failed_provision_until_done(&state, &peer_id).await;
            });
        }
    }
}

impl Management {
    pub async fn provision(&self, name: String, group_id: String) -> Result<(Peer, String), Error> {
        // Fetch settings before allocating a record: a failed read cannot strand
        // a peer whose private configuration has not been returned.
        let settings = self
            .settings()?
            .ok_or(Error::Write(WriteError::SetupRequired))?;
        let mut private = [0u8; 32];
        OsRng.fill_bytes(&mut private);
        let secret = StaticSecret::from(private);
        let public = PublicKey::from(&secret);
        let private_key = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            secret.to_bytes(),
        );
        let public_key = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            public.as_bytes(),
        );
        let mut peer = Peer {
            id: new_id(),
            name,
            public_key,
            ipv4: String::new(),
            group_id,
            enabled: true,
            received_bytes: 0,
            sent_bytes: 0,
            last_handshake_unix: None,
        };
        let mut psk = [0u8; 32];
        OsRng.fill_bytes(&mut psk);
        let mut guard = ProvisionGuard {
            state: self.clone(),
            peer_id: peer.id.clone(),
            armed: false,
        };
        let activation = self
            .kernel
            .apply_change(|| {
                let revision = self
                    .store
                    .begin_peer_provision(&mut peer, &psk)
                    .map_err(|error| Error::resource(error, super::Resource::Peer))?
                    .ok_or(Error::Exhausted)?;
                guard.armed = true;
                Ok(((), revision))
            })
            .await;
        match activation {
            Ok(_) => {}
            Err(ChangeError::Unavailable(_)) => return Err(Error::Unavailable),
            Err(ChangeError::Write(error)) => return Err(error),
            Err(ChangeError::Unconfirmed { .. }) => {
                return Err(Error::ProvisionFailed {
                    cleaned: guard.cleanup().await,
                })
            }
        }
        let config = render_config(&private_key, &psk, &peer, &self.hub_public, &settings);
        match self.store.finish_peer_provision(&peer.id) {
            Ok(1) => guard.armed = false,
            _ => {
                guard.cleanup().await;
                return Err(Error::FinalizationFailed);
            }
        }
        Ok((peer, config))
    }
}

#[cfg(test)]
mod tests {
    use super::cleanup_failed_provision_until_done;
    use crate::{
        kernel::test_harness,
        management::Management,
        model::{Group, Peer},
        storage::Store,
    };
    use std::{sync::Arc, time::Duration};

    #[tokio::test]
    async fn cancelled_cleanup_exits_when_kernel_is_stopped_and_leaves_journal_entry() {
        let store = Arc::new(Store::open(":memory:").unwrap());
        store.bind_test_identity();
        store
            .setup("10.88.0.0/24", "hub.example:51820", 25)
            .unwrap();
        store
            .add_group(&Group {
                id: "g".into(),
                name: "g".into(),
                allowed_groups: vec![],
            })
            .unwrap();
        let mut peer = Peer {
            id: "pending-on-stop".into(),
            name: "pending-on-stop".into(),
            public_key: "public-key".into(),
            ipv4: String::new(),
            group_id: "g".into(),
            enabled: true,
            received_bytes: 0,
            sent_bytes: 0,
            last_handshake_unix: None,
        };
        assert!(store
            .begin_peer_provision(&mut peer, &[1; 32])
            .unwrap()
            .is_some());

        let weak_store = Arc::downgrade(&store);
        let (kernel, receiver) = test_harness();
        let state = Management {
            store: store.clone(),
            hub_public: String::new(),
            kernel,
        };
        drop(receiver);

        let cleanup_state = state.clone();
        let peer_id = peer.id.clone();
        let cleanup = tokio::spawn(async move {
            cleanup_failed_provision_until_done(&cleanup_state, &peer_id).await;
        });
        tokio::time::timeout(Duration::from_millis(250), cleanup)
            .await
            .expect("cleanup should stop promptly when the kernel receiver is closed")
            .unwrap();

        assert!(state.store.peers().unwrap().is_empty());
        assert_eq!(
            state.store.runtime_snapshot().unwrap().peers[0].id,
            peer.id,
            "unreserved pending peer remains in the startup snapshot"
        );
        assert_eq!(state.store.recover_pending_provisions().unwrap(), 1);
        assert!(state.store.runtime_snapshot().unwrap().peers.is_empty());

        drop(state);
        drop(store);
        assert!(
            weak_store.upgrade().is_none(),
            "cleanup must not retain Store"
        );
    }
}
