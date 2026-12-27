//! Validated, compiled routing snapshot. Persistent strings and ACLs are compiled
//! into compact indexes and bitmasks before installation, never on packet hot paths.
use crate::kernel::{packet::TransportProtocol, FastMap, PeerIdentity, PeerRuntimeStats};
use crate::model::{network::Subnet24, ForwardAccess, NetworkSnapshot};
use std::{collections::HashMap, net::Ipv4Addr, sync::Arc};

/// Compiled group membership bitmask (single-instruction lookup for up to 64 groups).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum GroupMask {
    #[default]
    Empty,
    All,
    Small(u64),
    Large(Arc<[u64]>),
}

impl GroupMask {
    fn compile(ids: &[String], groups: &HashMap<&str, u16>) -> Self {
        let mut small = 0u64;
        let mut words = Vec::new();
        for &idx in ids.iter().filter_map(|id| groups.get(id.as_str())) {
            let bit = 1u64 << (idx % 64);
            let word = usize::from(idx / 64);
            if word == 0 {
                small |= bit;
            } else {
                if words.len() <= word {
                    words.resize(word + 1, 0u64);
                }
                words[word] |= bit;
            }
        }
        if !words.is_empty() {
            words[0] = small;
            Self::Large(words.into())
        } else if small == 0 {
            Self::Empty
        } else {
            Self::Small(small)
        }
    }

    #[inline]
    pub(super) fn allows(&self, group_idx: u16) -> bool {
        match self {
            Self::Empty => false,
            Self::All => true,
            Self::Small(bits) => group_idx < 64 && (*bits & (1u64 << group_idx)) != 0,
            Self::Large(words) => words
                .get((group_idx / 64) as usize)
                .is_some_and(|w| (*w & (1u64 << (group_idx % 64))) != 0),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct PeerConfig {
    pub(super) id: Arc<str>,
    pub(super) key: [u8; 32],
    pub(super) psk: Option<crate::model::PresharedKey>,
    pub(super) ip: Ipv4Addr,
    pub(super) group_idx: u16,
    pub(super) allowed_mask: GroupMask,
}

impl PeerConfig {
    /// Directed, default-deny group policy. Uses O(1) bitmask when compiled.
    #[inline]
    pub(super) fn allows_direct(&self, destination: &PeerConfig) -> bool {
        self.allowed_mask.allows(destination.group_idx)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ForwardConfig {
    pub(super) id: Arc<str>,
    pub(super) protocol: TransportProtocol,
    pub(super) target_peer_id: Arc<str>,
    pub(super) target_idx: Option<usize>,
    pub(super) listen_port: u16,
    pub(super) target_port: u16,
    pub(super) allowed_mask: GroupMask,
}

impl ForwardConfig {
    pub(super) fn compile(
        value: crate::model::Forward,
        group_index: &HashMap<&str, u16>,
        peer_index: &FastMap<Arc<str>, usize>,
    ) -> Result<Self, ()> {
        if value.listen_port == 0 || value.target_port == 0 {
            return Err(());
        }
        let target_peer_id: Arc<str> = Arc::from(value.target_peer_id);
        let target_idx = peer_index.get(&target_peer_id).copied();
        let allowed_mask = match &value.allowed_group_ids {
            ForwardAccess::AllPeers => GroupMask::All,
            ForwardAccess::Groups(ids) => GroupMask::compile(ids, group_index),
        };
        Ok(Self {
            id: Arc::from(value.id),
            protocol: TransportProtocol::parse(&value.protocol).ok_or(())?,
            target_peer_id,
            target_idx,
            listen_port: value.listen_port,
            target_port: value.target_port,
            allowed_mask,
        })
    }

    #[inline]
    pub(super) fn allows_source(&self, source: &PeerConfig) -> bool {
        self.allowed_mask.allows(source.group_idx)
    }
}

/// Rules and both lookup paths are built together and cannot drift apart.
#[derive(Clone, Debug, Default)]
pub(super) struct ForwardTable {
    rules: Vec<ForwardConfig>,
    by_service: FastMap<(u8, u16), usize>,
    by_id: FastMap<Arc<str>, usize>,
}

impl TryFrom<Vec<ForwardConfig>> for ForwardTable {
    type Error = ();
    fn try_from(rules: Vec<ForwardConfig>) -> Result<Self, ()> {
        let mut by_service = FastMap::with_capacity_and_hasher(rules.len(), Default::default());
        let mut by_id = FastMap::with_capacity_and_hasher(rules.len(), Default::default());
        for (position, rule) in rules.iter().enumerate() {
            let service = (rule.protocol.number(), rule.listen_port);
            if by_service.insert(service, position).is_some()
                || by_id.insert(Arc::clone(&rule.id), position).is_some()
            {
                return Err(());
            }
        }
        Ok(Self {
            rules,
            by_service,
            by_id,
        })
    }
}

impl ForwardTable {
    #[inline]
    pub(super) fn get(&self, id: &str) -> Option<&ForwardConfig> {
        self.by_id.get(id).map(|&i| &self.rules[i])
    }
    #[inline]
    pub(super) fn service(&self, protocol: u8, port: u16) -> Option<&ForwardConfig> {
        self.by_service
            .get(&(protocol, port))
            .map(|&i| &self.rules[i])
    }
    pub(super) fn services(&self) -> impl Iterator<Item = (u8, u16)> + '_ {
        self.by_service.keys().copied()
    }
    #[cfg(test)]
    pub(super) fn edit(&mut self, position: usize, change: impl FnOnce(&mut ForwardConfig)) {
        let mut rules = std::mem::take(&mut self.rules);
        change(&mut rules[position]);
        *self = rules.try_into().unwrap();
    }
}

#[derive(Clone, Debug)]
pub(in crate::kernel) struct RoutingConfig {
    peers: Vec<PeerConfig>,
    by_id: FastMap<Arc<str>, usize>,
    by_host: [Option<u8>; 256],
    pub(super) forwards: ForwardTable,
    pub(super) hub_ip: Option<Ipv4Addr>,
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self {
            peers: Vec::new(),
            by_id: FastMap::default(),
            by_host: [None; 256],
            forwards: ForwardTable::default(),
            hub_ip: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CompiledSnapshot {
    pub(in crate::kernel) revision: i64,
    pub(in crate::kernel) routing: RoutingConfig,
    pub(in crate::kernel) initial_stats: HashMap<String, PeerRuntimeStats>,
}

impl RoutingConfig {
    #[inline]
    pub(in crate::kernel) fn contains_peer(&self, id: &str) -> bool {
        self.by_id.contains_key(id)
    }

    #[inline]
    pub(super) fn peer(&self, id: &str) -> Option<&PeerConfig> {
        self.by_id.get(id).map(|&idx| &self.peers[idx])
    }

    /// A /24 has one slot per host. Check the full address before accepting a match.
    #[inline]
    pub(super) fn peer_by_ip(&self, ip: Ipv4Addr) -> Option<&PeerConfig> {
        let idx = self.by_host[ip.octets()[3] as usize]?;
        let peer = &self.peers[idx as usize];
        (peer.ip == ip).then_some(peer)
    }

    #[inline]
    pub(super) fn forward_target(&self, rule: &ForwardConfig) -> Option<&PeerConfig> {
        self.peers.get(rule.target_idx?)
    }

    pub(in crate::kernel) fn identities(&self) -> Vec<PeerIdentity> {
        self.peers
            .iter()
            .map(|p| PeerIdentity {
                id: Arc::clone(&p.id),
                key: p.key,
                ip: p.ip,
                psk: p.psk,
            })
            .collect()
    }

    #[cfg(test)]
    pub(super) fn with_hub(hub_ip: Ipv4Addr) -> Self {
        Self {
            hub_ip: Some(hub_ip),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(super) fn insert_peer(&mut self, peer: PeerConfig) {
        if let Some(&idx) = self.by_id.get(&peer.id) {
            let old_ip = self.peers[idx].ip;
            self.unindex_ip(old_ip);
            self.index_ip(peer.ip, idx);
            self.peers[idx] = peer;
        } else {
            let idx = self.peers.len();
            self.by_id.insert(Arc::clone(&peer.id), idx);
            self.index_ip(peer.ip, idx);
            self.peers.push(peer);
        }
    }

    #[cfg(test)]
    pub(super) fn peer_mut(&mut self, id: &str) -> Option<&mut PeerConfig> {
        let &idx = self.by_id.get(id)?;
        Some(&mut self.peers[idx])
    }

    #[cfg(test)]
    pub(super) fn reindex_peer_ip(&mut self, id: &str, new_ip: Ipv4Addr) {
        if let Some(&idx) = self.by_id.get(id) {
            let old_ip = self.peers[idx].ip;
            self.unindex_ip(old_ip);
            self.peers[idx].ip = new_ip;
            self.index_ip(new_ip, idx);
        }
    }

    fn index_ip(&mut self, ip: Ipv4Addr, idx: usize) {
        self.by_host[ip.octets()[3] as usize] =
            Some(u8::try_from(idx).expect("validated /24 peer index"));
    }

    #[cfg(test)]
    fn unindex_ip(&mut self, ip: Ipv4Addr) {
        self.by_host[ip.octets()[3] as usize] = None;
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
        if raw.groups.len() >= u16::MAX as usize {
            return Err(());
        }
        let group_index: HashMap<&str, u16> = raw
            .groups
            .iter()
            .enumerate()
            .map(|(i, g)| (g.id.as_str(), i as u16))
            .collect();
        if group_index.len() != raw.groups.len() {
            return Err(());
        }
        let masks: Vec<_> = raw
            .groups
            .iter()
            .map(|group| GroupMask::compile(&group.allowed_groups, &group_index))
            .collect();

        let count = raw.peers.len();
        let hub_ip = subnet.map(Subnet24::hub_ip);
        let mut routing = RoutingConfig {
            peers: Vec::with_capacity(count),
            by_id: FastMap::with_capacity_and_hasher(count, Default::default()),
            hub_ip,
            ..RoutingConfig::default()
        };
        let mut initial_stats = HashMap::with_capacity(count);
        let mut seen_keys = std::collections::HashSet::with_capacity(count);
        // All peers, including disabled ones, belong to the same validated /24.
        let mut seen_hosts = [false; 256];

        for peer in raw.peers {
            let key = decode_public_key(&peer.public_key)?;
            let ip: Ipv4Addr = peer.ipv4.parse().map_err(|_| ())?;
            let host = ip.octets()[3];
            if subnet.and_then(|s| s.peer_ip(host)) != Some(ip) {
                return Err(());
            }
            let &group_idx = group_index.get(peer.group_id.as_str()).ok_or(())?;
            if initial_stats.contains_key(&peer.id)
                || !seen_keys.insert(key)
                || seen_hosts[host as usize]
            {
                return Err(());
            }
            seen_hosts[host as usize] = true;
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
            let peer_id: Arc<str> = Arc::from(peer.id);
            let idx = routing.peers.len();
            routing.by_id.insert(Arc::clone(&peer_id), idx);
            routing.index_ip(ip, idx);
            routing.peers.push(PeerConfig {
                psk: raw.psks.get(peer_id.as_ref()).copied(),
                id: peer_id,
                key,
                ip,
                group_idx,
                allowed_mask: masks[group_idx as usize].clone(),
            });
        }

        let forwards = raw
            .forwards
            .into_iter()
            .map(|f| ForwardConfig::compile(f, &group_index, &routing.by_id))
            .collect::<Result<Vec<_>, _>>()?;
        routing.forwards = forwards.try_into()?;
        Ok(Self {
            revision: raw.revision,
            initial_stats,
            routing,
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
