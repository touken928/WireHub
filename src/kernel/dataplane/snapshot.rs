//! Validated, compiled routing snapshot. Persistent strings and ACLs are compiled
//! into compact indexes and bitmasks before installation, never on packet hot paths.
use crate::kernel::{packet::TransportProtocol, FastMap, PeerIdentity, PeerRuntimeStats};
use crate::model::{network::Subnet24, ForwardAccess, Group, NetworkSnapshot};
use std::{collections::HashMap, net::Ipv4Addr, sync::Arc};

/// Compiled group membership bitmask (single-instruction lookup for up to 64 groups).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum GroupMask {
    #[default]
    Empty,
    All,
    Small(u64),
    Large(Vec<u64>),
}

impl GroupMask {
    fn from_indices(indices: impl IntoIterator<Item = u16>) -> Self {
        let mut small = 0u64;
        let mut large: Option<Vec<u64>> = None;
        for idx in indices {
            if let Some(words) = &mut large {
                let word = (idx / 64) as usize;
                if word >= words.len() {
                    words.resize(word + 1, 0);
                }
                words[word] |= 1u64 << (idx % 64);
            } else if idx < 64 {
                small |= 1u64 << idx;
            } else {
                let word = (idx / 64) as usize;
                let mut words = vec![0u64; word + 1];
                words[0] = small;
                words[word] |= 1u64 << (idx % 64);
                large = Some(words);
            }
        }
        match large {
            Some(words) => Self::Large(words),
            None if small == 0 => Self::Empty,
            None => Self::Small(small),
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
    pub(super) group: Arc<Group>,
    pub(super) allowed_mask: GroupMask,
}

impl PeerConfig {
    /// Directed, default-deny group policy. Uses O(1) bitmask when compiled.
    #[inline]
    pub(super) fn allows_direct(&self, destination: &PeerConfig) -> bool {
        if self.group_idx != u16::MAX && destination.group_idx != u16::MAX {
            self.allowed_mask.allows(destination.group_idx)
        } else {
            group_allows(&self.group, &destination.group)
        }
    }
}

/// Directed, default-deny group policy. Same-group traffic is denied unless explicitly allowed.
#[inline]
pub(super) fn group_allows(source: &Group, destination: &Group) -> bool {
    source.allowed_groups.iter().any(|id| id == &destination.id)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ForwardConfig {
    pub(super) id: Arc<str>,
    pub(super) protocol: TransportProtocol,
    pub(super) target_peer_id: Arc<str>,
    pub(super) target_idx: Option<usize>,
    pub(super) listen_port: u16,
    pub(super) target_port: u16,
    pub(super) allowed_group_ids: ForwardAccess,
    pub(super) allowed_mask: Option<GroupMask>,
}

impl ForwardConfig {
    fn compile(
        value: crate::model::Forward,
        group_index: &HashMap<String, u16>,
        peer_index: &FastMap<Arc<str>, usize>,
    ) -> Result<Self, ()> {
        if value.listen_port == 0 || value.target_port == 0 {
            return Err(());
        }
        let target_peer_id: Arc<str> = Arc::from(value.target_peer_id);
        let target_idx = peer_index.get(&target_peer_id).copied();
        let allowed_mask = match &value.allowed_group_ids {
            ForwardAccess::AllPeers => GroupMask::All,
            ForwardAccess::Groups(ids) => {
                GroupMask::from_indices(ids.iter().filter_map(|id| group_index.get(id).copied()))
            }
        };
        Ok(Self {
            id: Arc::from(value.id),
            protocol: TransportProtocol::parse(&value.protocol).ok_or(())?,
            target_peer_id,
            target_idx,
            listen_port: value.listen_port,
            target_port: value.target_port,
            allowed_group_ids: value.allowed_group_ids,
            allowed_mask: Some(allowed_mask),
        })
    }

    #[inline]
    pub(super) fn allows_source(&self, source: &PeerConfig) -> bool {
        if let Some(mask) = &self.allowed_mask {
            if source.group_idx != u16::MAX {
                return mask.allows(source.group_idx);
            }
        }
        self.allowed_group_ids.allows(&source.group.id)
    }
}

#[cfg(test)]
impl From<crate::model::Forward> for ForwardConfig {
    fn from(value: crate::model::Forward) -> Self {
        Self {
            id: Arc::from(value.id),
            protocol: TransportProtocol::parse(&value.protocol).expect("valid test forward"),
            target_peer_id: Arc::from(value.target_peer_id),
            target_idx: None,
            listen_port: value.listen_port,
            target_port: value.target_port,
            allowed_group_ids: value.allowed_group_ids,
            allowed_mask: None,
        }
    }
}

/// Rules and both lookup paths are built together and cannot drift apart.
#[derive(Clone, Debug, Default)]
pub(super) struct ForwardTable {
    rules: Vec<ForwardConfig>,
    by_service: FastMap<(u8, u16), Vec<usize>>,
    by_id: FastMap<Arc<str>, usize>,
}

impl From<Vec<ForwardConfig>> for ForwardTable {
    fn from(rules: Vec<ForwardConfig>) -> Self {
        let mut by_service: FastMap<_, Vec<_>> =
            FastMap::with_capacity_and_hasher(rules.len(), Default::default());
        let mut by_id = FastMap::with_capacity_and_hasher(rules.len(), Default::default());
        for (position, rule) in rules.iter().enumerate() {
            by_service
                .entry((rule.protocol.number(), rule.listen_port))
                .or_default()
                .push(position);
            by_id.insert(Arc::clone(&rule.id), position);
        }
        Self {
            rules,
            by_service,
            by_id,
        }
    }
}

impl ForwardTable {
    #[inline]
    pub(super) fn get(&self, id: &str) -> Option<&ForwardConfig> {
        self.by_id.get(id).map(|&i| &self.rules[i])
    }
    #[inline]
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
        rules[position].allowed_mask = None;
        rules[position].target_idx = None;
        *self = rules.into();
    }
}

#[derive(Clone, Debug)]
pub(in crate::kernel) struct RoutingConfig {
    peers: Vec<PeerConfig>,
    by_id: FastMap<Arc<str>, usize>,
    subnet_prefix: Option<u32>,
    by_host: [Option<u16>; 256],
    by_ip_fallback: FastMap<Ipv4Addr, usize>,
    pub(super) forwards: ForwardTable,
    pub(super) hub_ip: Option<Ipv4Addr>,
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self {
            peers: Vec::new(),
            by_id: FastMap::default(),
            subnet_prefix: None,
            by_host: [None; 256],
            by_ip_fallback: FastMap::default(),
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

    #[inline]
    pub(super) fn peer_at(&self, idx: usize) -> Option<&PeerConfig> {
        self.peers.get(idx)
    }

    /// O(1) array lookup for `/24` subnet peers; falls back to hash lookup only outside the subnet.
    #[inline]
    pub(super) fn peer_by_ip(&self, ip: Ipv4Addr) -> Option<&PeerConfig> {
        if let Some(prefix) = self.subnet_prefix {
            if u32::from(ip) & 0xffff_ff00 == prefix {
                return self.by_host[ip.octets()[3] as usize].map(|idx| &self.peers[idx as usize]);
            }
        }
        self.by_ip_fallback.get(&ip).map(|&idx| &self.peers[idx])
    }

    #[inline]
    pub(super) fn forward_target(&self, rule: &ForwardConfig) -> Option<&PeerConfig> {
        rule.target_idx
            .and_then(|idx| self.peer_at(idx))
            .or_else(|| self.peer(&rule.target_peer_id))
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
            subnet_prefix: Some(u32::from(hub_ip) & 0xffff_ff00),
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
        if let Some(prefix) = self.subnet_prefix {
            if u32::from(ip) & 0xffff_ff00 == prefix && idx <= u16::MAX as usize {
                self.by_host[ip.octets()[3] as usize] = Some(idx as u16);
                return;
            }
        }
        self.by_ip_fallback.insert(ip, idx);
    }

    #[cfg(test)]
    fn unindex_ip(&mut self, ip: Ipv4Addr) {
        if let Some(prefix) = self.subnet_prefix {
            if u32::from(ip) & 0xffff_ff00 == prefix {
                self.by_host[ip.octets()[3] as usize] = None;
                return;
            }
        }
        self.by_ip_fallback.remove(&ip);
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
        let group_index: HashMap<String, u16> = raw
            .groups
            .iter()
            .enumerate()
            .map(|(i, g)| (g.id.clone(), i as u16))
            .collect();
        let groups: HashMap<String, (u16, Arc<Group>, GroupMask)> = raw
            .groups
            .into_iter()
            .enumerate()
            .map(|(i, g)| {
                let mask = GroupMask::from_indices(
                    g.allowed_groups
                        .iter()
                        .filter_map(|id| group_index.get(id).copied()),
                );
                (g.id.clone(), (i as u16, Arc::new(g), mask))
            })
            .collect();

        let count = raw.peers.len();
        let hub_ip = subnet.map(Subnet24::hub_ip);
        let subnet_prefix = hub_ip.map(|ip| u32::from(ip) & 0xffff_ff00);
        let mut routing = RoutingConfig {
            peers: Vec::with_capacity(count),
            by_id: FastMap::with_capacity_and_hasher(count, Default::default()),
            subnet_prefix,
            by_host: [None; 256],
            by_ip_fallback: FastMap::default(),
            forwards: ForwardTable::default(),
            hub_ip,
        };
        let mut initial_stats = HashMap::with_capacity(count);
        let mut seen_keys = std::collections::HashSet::with_capacity(count);
        let mut seen_ips = std::collections::HashSet::with_capacity(count);

        for peer in raw.peers {
            let key = decode_public_key(&peer.public_key)?;
            let ip: Ipv4Addr = peer.ipv4.parse().map_err(|_| ())?;
            if subnet.is_some_and(|s| s.peer_ip(ip.octets()[3]) != Some(ip)) {
                return Err(());
            }
            let (group_idx, group, allowed_mask) = groups.get(&peer.group_id).ok_or(())?;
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
            let peer_id: Arc<str> = Arc::from(peer.id);
            let idx = routing.peers.len();
            routing.by_id.insert(Arc::clone(&peer_id), idx);
            routing.index_ip(ip, idx);
            routing.peers.push(PeerConfig {
                psk: raw.psks.get(peer_id.as_ref()).copied(),
                id: peer_id,
                key,
                ip,
                group_idx: *group_idx,
                group: Arc::clone(group),
                allowed_mask: allowed_mask.clone(),
            });
        }

        let forwards = raw
            .forwards
            .into_iter()
            .map(|f| ForwardConfig::compile(f, &group_index, &routing.by_id))
            .collect::<Result<Vec<_>, _>>()?;
        routing.forwards = forwards.into();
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
