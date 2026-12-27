//! Bounded bidirectional flow table backed by a contiguous slab.
//! Pending reservations never grant reply access.
use super::{
    snapshot::{ForwardConfig, PeerConfig, RoutingConfig},
    tcp,
};
use crate::kernel::{
    packet::{ConnectionEvent, FlowKind, PacketMeta, PacketTuple, RewritePlan},
    FastMap, FastSet,
};
use std::{
    hash::{Hash, Hasher},
    net::Ipv4Addr,
    sync::Arc,
    time::{Duration, Instant},
};

const CAPACITY: usize = 16_384;
/// Maximum active and pending flows initiated by one peer, across TCP and UDP.
const PEER_CAPACITY: usize = 256;
const SNAT_START: u16 = 40_000;
const SNAT_END: u16 = 60_999;
const UDP_IDLE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug)]
enum FlowState {
    Tcp(tcp::TcpFlowState),
    Udp,
}

impl FlowState {
    #[inline]
    fn start(event: ConnectionEvent) -> Option<Self> {
        match event {
            ConnectionEvent::Tcp(segment) if event.starts_new_tcp() => {
                Some(Self::Tcp(tcp::TcpFlowState::new(segment)))
            }
            ConnectionEvent::Udp => Some(Self::Udp),
            _ => None,
        }
    }

    #[inline]
    fn deadline(self, last: Instant) -> Instant {
        match self {
            Self::Tcp(state) => state.deadline(last),
            Self::Udp => last + UDP_IDLE,
        }
    }

    #[inline]
    fn on_delivered(&mut self, event: ConnectionEvent, from_initiator: bool, now: Instant) -> bool {
        match (self, event) {
            (Self::Tcp(state), ConnectionEvent::Tcp(segment)) => {
                state.on_delivered(segment, from_initiator, now);
                true
            }
            (Self::Udp, ConnectionEvent::Udp) => true,
            _ => false,
        }
    }

    #[inline]
    fn is_closing(self) -> bool {
        match self {
            Self::Tcp(state) => state.is_closing(),
            Self::Udp => false,
        }
    }

    #[cfg(test)]
    fn tcp_state(self) -> Option<tcp::TcpState> {
        match self {
            Self::Tcp(state) => Some(state.handshake),
            _ => None,
        }
    }

    #[cfg(test)]
    fn fin_directions(self) -> u8 {
        match self {
            Self::Tcp(state) => state.fin_directions,
            _ => 0,
        }
    }

    #[cfg(test)]
    fn closed_until(self) -> Option<Instant> {
        match self {
            Self::Tcp(state) => state.closed_until,
            _ => None,
        }
    }
}

/// Unified 6-tuple key for both forward (initiator) and reverse (responder) lookups.
#[derive(Clone, Debug, Eq, PartialEq)]
struct FlowKey {
    peer: Arc<str>,
    proto: u8,
    src: Ipv4Addr,
    sport: u16,
    dst: Ipv4Addr,
    dport: u16,
}

impl Hash for FlowKey {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        let ips = ((u32::from(self.src) as u64) << 32) | u32::from(self.dst) as u64;
        let ports_proto =
            ((self.proto as u64) << 32) | ((self.sport as u64) << 16) | self.dport as u64;
        state.write_u64(ips);
        state.write_u64(ports_proto);
        state.write(self.peer.as_bytes());
    }
}

#[derive(Clone)]
struct FlowEntry {
    forward: FlowKey,
    reply: FlowKey,
    initiator_key: [u8; 32],
    backend_key: [u8; 32],
    forward_id: Option<Arc<str>>,
    last: Instant,
    generation: u64,
    state: FlowState,
}

impl FlowEntry {
    #[inline]
    fn rewrite_plan(&self) -> RewritePlan {
        if self.forward_id.is_none() {
            return RewritePlan::Keep;
        }
        RewritePlan::Transport(PacketTuple {
            src: self.reply.dst,
            src_port: self.reply.dport,
            dst: self.reply.src,
            dst_port: self.reply.sport,
        })
    }

    #[inline]
    fn delivered(&mut self, event: ConnectionEvent, from_initiator: bool, now: Instant) -> Instant {
        if self.state.on_delivered(event, from_initiator, now) {
            self.last = self.last.max(now);
        }
        self.deadline()
    }

    #[inline]
    fn deadline(&self) -> Instant {
        self.state.deadline(self.last)
    }
}

enum ReservationTarget {
    Active { slot: u32, from_initiator: bool },
    Pending(FlowKey),
}

/// A delivery must call `complete` exactly once. Failed delivery releases a new
/// reservation; only successful delivery installs or refreshes active state.
#[must_use = "a reservation must be completed to commit or release flow state"]
pub(super) struct Reservation {
    target: ReservationTarget,
    generation: u64,
    event: ConnectionEvent,
}

pub(super) struct Flows {
    entries: Vec<Option<FlowEntry>>,
    free: Vec<u32>,
    active_count: usize,
    by_forward: FastMap<FlowKey, u32>,
    by_reverse: FastMap<FlowKey, u32>,
    pending: FastMap<FlowKey, FlowEntry>,
    pending_reverse: FastSet<FlowKey>,
    peer_counts: FastMap<Arc<str>, usize>,
    hub_ip: Ipv4Addr,
    service_ports: FastSet<(u8, u16)>,
    next_udp_snat: u16,
    next_tcp_snat: u16,
    earliest_expiry: Option<Instant>,
    next_generation: u64,
    #[cfg(test)]
    expiry_scans: usize,
}

impl Default for Flows {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            free: Vec::new(),
            active_count: 0,
            by_forward: FastMap::default(),
            by_reverse: FastMap::default(),
            pending: FastMap::default(),
            pending_reverse: FastSet::default(),
            peer_counts: FastMap::default(),
            hub_ip: Ipv4Addr::new(10, 77, 0, 1),
            service_ports: FastSet::default(),
            next_udp_snat: SNAT_START,
            next_tcp_snat: SNAT_START,
            earliest_expiry: None,
            next_generation: 1,
            #[cfg(test)]
            expiry_scans: 0,
        }
    }
}

impl Flows {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.free.clear();
        self.active_count = 0;
        self.by_forward.clear();
        self.by_reverse.clear();
        self.pending.clear();
        self.pending_reverse.clear();
        self.peer_counts.clear();
        self.earliest_expiry = None;
    }

    pub(super) fn reconcile(&mut self, old: &RoutingConfig, new: &RoutingConfig) {
        let service_ports: FastSet<_> = new.forwards.services().collect();
        for slot in 0..self.entries.len() {
            let keep = self.entries[slot].as_ref().is_some_and(|flow| {
                if old.hub_ip != new.hub_ip
                    || flow.forward_id.is_some()
                        && service_ports.contains(&(flow.reply.proto, flow.reply.dport))
                {
                    return false;
                }
                let Some(source) = new.peer(&flow.forward.peer) else {
                    return false;
                };
                let Some(target) = new.peer(&flow.reply.peer) else {
                    return false;
                };
                if source.key != flow.initiator_key
                    || target.key != flow.backend_key
                    || source.ip != flow.forward.src
                    || target.ip != flow.reply.src
                {
                    return false;
                }
                if let Some(id) = flow.forward_id.as_deref() {
                    let Some(before) = old.forwards.get(id) else {
                        return false;
                    };
                    let Some(after) = new.forwards.get(id) else {
                        return false;
                    };
                    if before.protocol != after.protocol
                        || before.target_peer_id != after.target_peer_id
                        || before.listen_port != after.listen_port
                        || before.target_port != after.target_port
                        || !after.allows_source(source)
                    {
                        return false;
                    }
                } else if !source.allows_direct(target) {
                    return false;
                }
                true
            });
            if !keep && self.entries[slot].is_some() {
                self.remove_slot(slot as u32);
            }
        }
        self.pending.clear();
        self.pending_reverse.clear();
        self.rebuild_peer_counts();
        self.recompute_earliest_expiry();
        self.service_ports = service_ports;
        self.hub_ip = new.hub_ip.unwrap_or(Ipv4Addr::UNSPECIFIED);
    }

    /// Reclaim expired records. Called at bounded sweep intervals and before capacity allocation.
    pub(super) fn expire(&mut self, now: Instant) {
        // Refreshes can leave an earlier bound, never a later one.
        if self.earliest_expiry.is_none_or(|deadline| deadline > now) {
            return;
        }
        #[cfg(test)]
        {
            self.expiry_scans += 1;
        }
        for slot in 0..self.entries.len() {
            if self.entries[slot]
                .as_ref()
                .is_some_and(|flow| flow.deadline() <= now)
            {
                self.remove_slot(slot as u32);
            }
        }
        self.pending.retain(|_, flow| {
            if flow.deadline() > now {
                return true;
            }
            self.pending_reverse.remove(&flow.reply);
            false
        });
        self.rebuild_peer_counts();
        self.recompute_earliest_expiry();
    }

    /// Direct and translated delivery share allocation, quotas and commit semantics.
    #[inline]
    pub(super) fn prepare_direct(
        &mut self,
        meta: PacketMeta,
        source: &PeerConfig,
        destination: &PeerConfig,
        now: Instant,
    ) -> Option<(RewritePlan, Reservation)> {
        if meta.dst != destination.ip {
            return None;
        }
        self.prepare(meta, source, destination, None, now)
    }

    #[inline]
    pub(super) fn prepare_forward_packet(
        &mut self,
        meta: PacketMeta,
        source: &PeerConfig,
        forward: &ForwardConfig,
        backend: &PeerConfig,
        now: Instant,
    ) -> Option<(RewritePlan, Reservation)> {
        if meta.protocol != forward.protocol.number()
            || meta.dst != self.hub_ip
            || meta.dst_port()? != forward.listen_port
        {
            return None;
        }
        self.prepare(meta, source, backend, Some(forward), now)
    }

    fn prepare(
        &mut self,
        meta: PacketMeta,
        source: &PeerConfig,
        destination: &PeerConfig,
        forward: Option<&ForwardConfig>,
        now: Instant,
    ) -> Option<(RewritePlan, Reservation)> {
        let FlowKind::Connection { tuple, event } = meta.flow else {
            return None;
        };
        let protocol = event.protocol().number();
        let key = FlowKey {
            peer: Arc::clone(&source.id),
            proto: protocol,
            src: tuple.src,
            sport: tuple.src_port,
            dst: tuple.dst,
            dport: tuple.dst_port,
        };
        // An expired tuple is a new flow and must satisfy its protocol's initiation rule.
        if let Some(&slot) = self.by_forward.get(&key) {
            let flow = self.entries[slot as usize].as_ref().unwrap();
            if flow.deadline() <= now {
                self.remove_slot(slot);
            } else {
                if flow.reply.peer != destination.id
                    || flow.reply.src != destination.ip
                    || flow.forward_id.as_deref() != forward.map(|f| f.id.as_ref())
                {
                    return None;
                }
                if event.starts_new_tcp() && flow.state.is_closing() {
                    return None;
                }
                return Some((
                    flow.rewrite_plan(),
                    Reservation {
                        target: ReservationTarget::Active {
                            slot,
                            from_initiator: true,
                        },
                        generation: flow.generation,
                        event,
                    },
                ));
            }
        }
        // A pending token has a single owner; failed delivery must not release
        // another packet's reservation for the same tuple.
        if self.pending.contains_key(&key) {
            return None;
        }
        let state = FlowState::start(event)?;
        self.reserve_capacity(&key.peer, now)?;
        let output = if let Some(forward) = forward {
            Some(PacketTuple {
                src: self.hub_ip,
                src_port: self.choose_snat(protocol, destination, forward.target_port)?,
                dst: destination.ip,
                dst_port: forward.target_port,
            })
        } else {
            None
        };
        let wire = output.unwrap_or(tuple);
        let reply = FlowKey {
            peer: Arc::clone(&destination.id),
            proto: protocol,
            src: wire.dst,
            sport: wire.dst_port,
            dst: wire.src,
            dport: wire.src_port,
        };
        let generation = self.next_generation;
        self.next_generation += 1;
        let flow = FlowEntry {
            forward: key.clone(),
            reply: reply.clone(),
            initiator_key: source.key,
            backend_key: destination.key,
            forward_id: forward.map(|f| Arc::clone(&f.id)),
            last: now,
            generation,
            state,
        };
        let deadline = flow.deadline();
        let plan = flow.rewrite_plan();
        self.pending_reverse.insert(reply);
        self.pending.insert(key.clone(), flow);
        self.note_expiry(deadline);
        Self::add_peer_count(&mut self.peer_counts, &key.peer);
        Some((
            plan,
            Reservation {
                target: ReservationTarget::Pending(key),
                generation,
                event,
            },
        ))
    }

    fn reserve_capacity(&mut self, peer: &str, now: Instant) -> Option<()> {
        // Sweep at the relevant boundary too: a peer can be full long before
        // the global table is, and expired records must not strand its quota.
        if (self.active_count + self.pending.len() >= CAPACITY
            || self.peer_counts.get(peer).copied().unwrap_or(0) >= PEER_CAPACITY)
            && self.earliest_expiry.is_some_and(|deadline| deadline <= now)
        {
            self.expire(now);
        }
        (self.active_count + self.pending.len() < CAPACITY
            && self.peer_counts.get(peer).copied().unwrap_or(0) < PEER_CAPACITY)
            .then_some(())
    }

    fn choose_snat(&mut self, proto: u8, backend: &PeerConfig, target_port: u16) -> Option<u16> {
        let slots = (SNAT_END - SNAT_START + 1) as usize;
        let counter = if proto == 6 {
            &mut self.next_tcp_snat
        } else {
            &mut self.next_udp_snat
        };
        let mut idx = FlowKey {
            peer: Arc::clone(&backend.id),
            proto,
            src: backend.ip,
            sport: target_port,
            dst: self.hub_ip,
            dport: 0,
        };
        for _ in 0..slots {
            let candidate = *counter;
            *counter = if candidate == SNAT_END {
                SNAT_START
            } else {
                candidate + 1
            };
            idx.dport = candidate;
            if !self.service_ports.contains(&(proto, candidate))
                && !self.by_reverse.contains_key(&idx)
                && !self.pending_reverse.contains(&idx)
            {
                return Some(candidate);
            }
        }
        None
    }

    /// Commit/refresh only after successful business-data delivery; failure only releases pending state.
    #[inline]
    pub(super) fn complete(&mut self, reservation: Reservation, delivered: bool, now: Instant) {
        let deadline = match reservation.target {
            ReservationTarget::Active {
                slot,
                from_initiator,
            } => {
                if !delivered {
                    return;
                }
                let Some(flow) = self
                    .entries
                    .get_mut(slot as usize)
                    .and_then(Option::as_mut)
                    .filter(|flow| flow.generation == reservation.generation)
                else {
                    return;
                };
                flow.delivered(reservation.event, from_initiator, now)
            }
            ReservationTarget::Pending(key) => {
                // Only the token that created this generation can release or commit it.
                let std::collections::hash_map::Entry::Occupied(entry) = self.pending.entry(key)
                else {
                    return;
                };
                if entry.get().generation != reservation.generation {
                    return;
                }
                let (key, mut flow) = entry.remove_entry();
                self.pending_reverse.remove(&flow.reply);
                if !delivered {
                    self.remove_peer_count(&key.peer);
                    return;
                }
                let deadline = flow.delivered(reservation.event, true, now);
                let reply = flow.reply.clone();
                let slot = self.alloc_slot(flow);
                self.by_forward.insert(key, slot);
                self.by_reverse.insert(reply, slot);
                deadline
            }
        };
        self.note_expiry(deadline);
    }

    fn alloc_slot(&mut self, flow: FlowEntry) -> u32 {
        self.active_count += 1;
        if let Some(slot) = self.free.pop() {
            self.entries[slot as usize] = Some(flow);
            slot
        } else {
            let slot = self.entries.len() as u32;
            self.entries.push(Some(flow));
            slot
        }
    }

    fn remove_slot(&mut self, slot: u32) {
        if let Some(flow) = self.entries[slot as usize].take() {
            self.active_count -= 1;
            self.by_forward.remove(&flow.forward);
            self.by_reverse.remove(&flow.reply);
            self.remove_peer_count(&flow.forward.peer);
            self.free.push(slot);
        }
    }

    fn add_peer_count(counts: &mut FastMap<Arc<str>, usize>, peer: &Arc<str>) {
        if let Some(count) = counts.get_mut(peer.as_ref()) {
            *count += 1;
        } else {
            counts.insert(Arc::clone(peer), 1);
        }
    }

    fn remove_peer_count(&mut self, peer: &str) {
        if let Some(count) = self.peer_counts.get_mut(peer) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.peer_counts.remove(peer);
            }
        }
    }

    fn rebuild_peer_counts(&mut self) {
        self.peer_counts.clear();
        for flow in self.entries.iter().flatten().chain(self.pending.values()) {
            Self::add_peer_count(&mut self.peer_counts, &flow.forward.peer);
        }
    }

    #[inline]
    fn note_expiry(&mut self, deadline: Instant) {
        self.earliest_expiry = Some(
            self.earliest_expiry
                .map_or(deadline, |current| current.min(deadline)),
        );
    }

    fn recompute_earliest_expiry(&mut self) {
        self.earliest_expiry = self
            .entries
            .iter()
            .flatten()
            .chain(self.pending.values())
            .map(FlowEntry::deadline)
            .min();
    }

    /// Resolve both transport replies and related ICMP errors through the same
    /// committed reverse index. Related errors never create or refresh state.
    #[inline]
    pub(super) fn lookup_reply(
        &mut self,
        meta: PacketMeta,
        peer: &PeerConfig,
        now: Instant,
    ) -> Option<(Arc<str>, RewritePlan, Option<Reservation>)> {
        let slot = self.reply_slot(meta, peer)?;
        let flow = self.entries[slot as usize].as_ref()?;
        if flow.deadline() <= now {
            self.remove_slot(slot);
            return None;
        }
        let key = &flow.forward;
        let target = Arc::clone(&key.peer);
        let generation = flow.generation;
        let (plan, reservation) = match meta.flow {
            FlowKind::Connection { event, .. } => (
                RewritePlan::Transport(PacketTuple {
                    src: key.dst,
                    src_port: key.dport,
                    dst: key.src,
                    dst_port: key.sport,
                }),
                Some(Reservation {
                    target: ReservationTarget::Active {
                        slot,
                        from_initiator: false,
                    },
                    generation,
                    event,
                }),
            ),
            FlowKind::Related { .. } => (
                RewritePlan::Related {
                    original: PacketTuple {
                        src: key.src,
                        src_port: key.sport,
                        dst: key.dst,
                        dst_port: key.dport,
                    },
                    sender: key.dst,
                    recipient: key.src,
                },
                None,
            ),
            FlowKind::Stateless => return None,
        };
        Some((target, plan, reservation))
    }

    #[inline]
    fn reply_slot(&self, meta: PacketMeta, peer: &PeerConfig) -> Option<u32> {
        if self.by_reverse.is_empty() {
            return None;
        }
        let (reverse, related) = match meta.flow {
            FlowKind::Connection { tuple, event } => {
                if event.starts_new_tcp() {
                    return None;
                }
                (
                    FlowKey {
                        peer: Arc::clone(&peer.id),
                        proto: event.protocol().number(),
                        src: tuple.src,
                        sport: tuple.src_port,
                        dst: tuple.dst,
                        dport: tuple.dst_port,
                    },
                    false,
                )
            }
            FlowKind::Related {
                protocol, quoted, ..
            } => {
                if meta.dst != quoted.src {
                    return None;
                }
                (
                    FlowKey {
                        peer: Arc::clone(&peer.id),
                        proto: protocol.number(),
                        src: quoted.dst,
                        sport: quoted.dst_port,
                        dst: quoted.src,
                        dport: quoted.src_port,
                    },
                    true,
                )
            }
            FlowKind::Stateless => return None,
        };
        let &slot = self.by_reverse.get(&reverse)?;
        let flow = self.entries[slot as usize].as_ref()?;
        if flow.backend_key != peer.key || (related && meta.src != peer.ip) {
            return None;
        }
        Some(slot)
    }

    pub(super) fn has_reply_mapping(
        &self,
        meta: PacketMeta,
        peer: &PeerConfig,
        now: Instant,
    ) -> bool {
        self.reply_slot(meta, peer)
            .and_then(|slot| self.entries[slot as usize].as_ref())
            .is_some_and(|flow| flow.deadline() > now)
    }

    #[cfg(test)]
    pub(crate) fn test_state_counts(&self) -> (usize, usize) {
        (self.active_count, self.pending.len())
    }

    #[cfg(test)]
    pub(crate) fn test_active_observation(&self) -> Option<(Instant, usize, usize, usize)> {
        self.entries.iter().flatten().next().map(|flow| {
            (
                flow.last,
                self.by_reverse.len(),
                self.pending_reverse.len(),
                self.peer_counts.values().sum(),
            )
        })
    }

    #[cfg(test)]
    pub(crate) fn test_index_counts(&self) -> (usize, usize, usize) {
        (
            self.by_reverse.len(),
            self.pending_reverse.len(),
            self.peer_counts.values().sum(),
        )
    }
}

#[cfg(test)]
#[path = "tests/flows.rs"]
mod tests;
