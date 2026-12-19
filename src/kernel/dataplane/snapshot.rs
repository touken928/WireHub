//! Validated, typed configuration used by the runtime. Persistent/API strings
//! are parsed before installation, never on packet delivery paths.
use crate::kernel::{packet::TransportProtocol, PeerIdentity, PeerRuntimeStats};
use crate::model::{network::Subnet24, Group, NetworkSnapshot};
use std::{collections::HashMap, net::Ipv4Addr, sync::Arc};

#[derive(Clone, Debug)]
pub(super) struct PeerConfig {
    pub(super) id: String,
    pub(super) key: [u8; 32],
    pub(super) psk: Option<crate::model::PresharedKey>,
    pub(super) ip: Ipv4Addr,
    pub(super) group: Arc<Group>,
}
pub(super) trait PeerConfigView {
    fn id(&self) -> &str;
    fn key_identity(&self) -> PeerKey;
    fn ip(&self) -> Ipv4Addr;
}
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) enum PeerKey {
    Compiled([u8; 32]),
    #[cfg(test)]
    Invalid(String),
}
impl PeerConfigView for PeerConfig {
    fn id(&self) -> &str {
        &self.id
    }
    fn key_identity(&self) -> PeerKey {
        PeerKey::Compiled(self.key)
    }
    fn ip(&self) -> Ipv4Addr {
        self.ip
    }
}
#[cfg(test)]
impl PeerConfigView for crate::model::Peer {
    fn id(&self) -> &str {
        &self.id
    }
    fn key_identity(&self) -> PeerKey {
        decode_public_key(&self.public_key)
            .map(PeerKey::Compiled)
            .unwrap_or_else(|_| PeerKey::Invalid(self.public_key.clone()))
    }
    fn ip(&self) -> Ipv4Addr {
        self.ipv4.parse().unwrap_or(Ipv4Addr::UNSPECIFIED)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ForwardConfig {
    pub(super) id: String,
    pub(super) protocol: TransportProtocol,
    pub(super) target_peer_id: String,
    pub(super) listen_port: u16,
    pub(super) target_port: u16,
    pub(super) allowed_group_ids: crate::model::ForwardAccess,
}
impl ForwardConfig {
    fn compile(value: crate::model::Forward) -> Result<Self, ()> {
        if value.listen_port == 0 || value.target_port == 0 {
            return Err(());
        }
        Ok(Self {
            id: value.id,
            protocol: TransportProtocol::parse(&value.protocol).ok_or(())?,
            target_peer_id: value.target_peer_id,
            listen_port: value.listen_port,
            target_port: value.target_port,
            allowed_group_ids: value.allowed_group_ids,
        })
    }
}
#[cfg(test)]
impl From<crate::model::Forward> for ForwardConfig {
    fn from(value: crate::model::Forward) -> Self {
        Self::compile(value).expect("valid test forward")
    }
}
/// Rules and both lookup paths are built together and cannot drift apart.
#[derive(Clone, Debug, Default)]
pub(super) struct ForwardTable {
    rules: Vec<ForwardConfig>,
    by_service: HashMap<(u8, u16), Vec<usize>>,
    by_id: HashMap<String, usize>,
}
impl From<Vec<ForwardConfig>> for ForwardTable {
    fn from(rules: Vec<ForwardConfig>) -> Self {
        let mut by_service: HashMap<_, Vec<_>> = HashMap::with_capacity(rules.len());
        let mut by_id = HashMap::with_capacity(rules.len());
        for (position, rule) in rules.iter().enumerate() {
            by_service
                .entry((rule.protocol.number(), rule.listen_port))
                .or_default()
                .push(position);
            by_id.insert(rule.id.clone(), position);
        }
        Self {
            rules,
            by_service,
            by_id,
        }
    }
}
impl ForwardTable {
    pub(super) fn get(&self, id: &str) -> Option<&ForwardConfig> {
        self.by_id.get(id).map(|&i| &self.rules[i])
    }
    pub(super) fn candidates(
        &self,
        protocol: u8,
        port: u16,
    ) -> impl Iterator<Item = &ForwardConfig> {
        self.by_service
            .get(&(protocol, port))
            .into_iter()
            .flatten()
            .map(|&i| &self.rules[i])
    }
    pub(super) fn services(&self) -> impl Iterator<Item = (u8, u16)> + '_ {
        self.by_service.keys().copied()
    }
    #[cfg(test)]
    pub(super) fn edit(&mut self, position: usize, change: impl FnOnce(&mut ForwardConfig)) {
        let mut rules = std::mem::take(&mut self.rules);
        change(&mut rules[position]);
        *self = rules.into();
    }
}

#[derive(Clone, Debug, Default)]
pub(in crate::kernel) struct RoutingConfig {
    pub(super) peers: HashMap<String, PeerConfig>,
    pub(super) forwards: ForwardTable,
    pub(super) hub_ip: Option<Ipv4Addr>,
    pub(super) by_ip: HashMap<Ipv4Addr, String>,
}
#[derive(Clone, Debug)]
pub struct CompiledSnapshot {
    pub(in crate::kernel) revision: i64,
    pub(in crate::kernel) routing: RoutingConfig,
    pub(in crate::kernel) initial_stats: HashMap<String, PeerRuntimeStats>,
}
impl RoutingConfig {
    pub(in crate::kernel) fn contains_peer(&self, id: &str) -> bool {
        self.peers.contains_key(id)
    }
    pub(in crate::kernel) fn identities(&self) -> Vec<PeerIdentity> {
        self.peers
            .values()
            .map(|p| PeerIdentity {
                id: p.id.clone(),
                key: p.key,
                ip: p.ip,
                psk: p.psk,
            })
            .collect()
    }
}

impl TryFrom<NetworkSnapshot> for CompiledSnapshot {
    type Error = ();
    fn try_from(raw: NetworkSnapshot) -> Result<Self, Self::Error> {
        if !(0..=9_007_199_254_740_991).contains(&raw.revision) {
            return Err(());
        }
        let subnet = raw
            .settings
            .as_ref()
            .map(|s| Subnet24::parse(&s.subnet).map_err(|_| ()))
            .transpose()?;
        if (!raw.peers.is_empty() || !raw.forwards.is_empty()) && subnet.is_none() {
            return Err(());
        }
        let groups: HashMap<_, _> = raw
            .groups
            .into_iter()
            .map(|g| (g.id.clone(), Arc::new(g)))
            .collect();
        let count = raw.peers.len();
        let mut peers = HashMap::with_capacity(count);
        let mut by_ip = HashMap::with_capacity(count);
        let mut initial_stats = HashMap::with_capacity(count);
        let mut seen_keys = std::collections::HashSet::with_capacity(count);
        let mut seen_ips = std::collections::HashSet::with_capacity(count);
        for peer in raw.peers {
            let key = decode_public_key(&peer.public_key)?;
            let ip: Ipv4Addr = peer.ipv4.parse().map_err(|_| ())?;
            if subnet.is_some_and(|s| s.peer_ip(ip.octets()[3]) != Some(ip)) {
                return Err(());
            }
            let group = groups.get(&peer.group_id).ok_or(())?;
            if !seen_keys.insert(key) || !seen_ips.insert(ip) {
                return Err(());
            }
            // Disabled peers still reserve identities and retain counters.
            initial_stats.insert(
                peer.id.clone(),
                PeerRuntimeStats {
                    rx_bytes: peer.received_bytes,
                    tx_bytes: peer.sent_bytes,
                    last_handshake_unix: peer.last_handshake_unix,
                    last_data_unix: None,
                },
            );
            if !peer.enabled {
                continue;
            }
            by_ip.insert(ip, peer.id.clone());
            peers.insert(
                peer.id.clone(),
                PeerConfig {
                    psk: raw.psks.get(&peer.id).copied(),
                    id: peer.id,
                    key,
                    ip,
                    group: Arc::clone(group),
                },
            );
        }
        let forwards = raw
            .forwards
            .into_iter()
            .map(ForwardConfig::compile)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            revision: raw.revision,
            initial_stats,
            routing: RoutingConfig {
                peers,
                by_ip,
                hub_ip: subnet.map(Subnet24::hub_ip),
                forwards: forwards.into(),
            },
        })
    }
}
pub(super) fn decode_public_key(encoded: &str) -> Result<[u8; 32], ()> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| ())?
        .try_into()
        .map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Forward, Group, NetworkSettings, Peer};
    fn fixture() -> NetworkSnapshot {
        use base64::Engine;
        let key = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        NetworkSnapshot {
            psks: Default::default(),
            revision: 0,
            settings: Some(NetworkSettings {
                subnet: "10.1.2.0/24".into(),
                endpoint: "hub.example:51820".into(),
                persistent_keepalive: 25,
            }),
            groups: vec![Group {
                id: "g".into(),
                name: "g".into(),
                allowed_groups: vec![],
            }],
            peers: vec![Peer {
                id: "p".into(),
                name: "p".into(),
                public_key: key,
                ipv4: "10.1.2.2".into(),
                group_id: "g".into(),
                enabled: true,
                received_bytes: 0,
                sent_bytes: 0,
                last_handshake_unix: None,
            }],
            forwards: vec![Forward {
                id: "f".into(),
                name: "f".into(),
                protocol: "udp".into(),
                target_peer_id: "p".into(),
                listen_port: 53,
                target_port: 53,
                allowed_group_ids: Default::default(),
            }],
        }
    }

    #[test]
    fn compiled_peers_share_acl_and_unknown_groups_are_rejected() {
        use base64::Engine;
        let mut snapshot = fixture();
        let mut second = snapshot.peers[0].clone();
        second.id = "q".into();
        second.ipv4 = "10.1.2.3".into();
        second.public_key = base64::engine::general_purpose::STANDARD.encode([8u8; 32]);
        snapshot.peers.push(second);
        let compiled = CompiledSnapshot::try_from(snapshot.clone())
            .unwrap()
            .routing;
        assert!(Arc::ptr_eq(
            &compiled.peers["p"].group,
            &compiled.peers["q"].group
        ));
        snapshot.peers[1].group_id = "unknown".into();
        assert!(CompiledSnapshot::try_from(snapshot.clone()).is_err());
        snapshot.peers[1].enabled = false;
        assert!(CompiledSnapshot::try_from(snapshot).is_err());
    }

    #[test]
    fn compiles_peer_identity_ip_and_forward_protocol_indexes() {
        let compiled = CompiledSnapshot::try_from(fixture()).unwrap().routing;
        assert_eq!(compiled.hub_ip, Some(Ipv4Addr::new(10, 1, 2, 1)));
        assert_eq!(
            compiled
                .by_ip
                .get(&Ipv4Addr::new(10, 1, 2, 2))
                .map(String::as_str),
            Some("p")
        );
        assert_eq!(
            compiled.forwards.get("f").unwrap().protocol,
            TransportProtocol::Udp
        );
    }
}
