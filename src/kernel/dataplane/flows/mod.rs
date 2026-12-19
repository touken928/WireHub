//! Bounded bidirectional state. Pending reservations never grant reply access.
mod state;
mod tcp;

use state::FlowState;
use std::{
    collections::{HashMap, HashSet},
    net::Ipv4Addr,
    time::Instant,
};

use super::{
    policy,
    snapshot::{ForwardConfig, PeerConfigView, PeerKey, RoutingConfig},
};
use crate::kernel::packet::{
    ConnectionEvent, FlowAssociation, PacketTuple, RewritePlan, ValidatedPacket,
};
const CAPACITY: usize = 16_384;
/// Maximum active and pending flows initiated by one peer, across TCP and UDP.
const PEER_CAPACITY: usize = 256;
const SNAT_START: u16 = 40_000;
const SNAT_END: u16 = 60_999;

#[derive(Clone, Debug, Hash, Eq, PartialEq)]
struct Tuple {
    peer: String,
    ip: Ipv4Addr,
    port: u16,
    frontend_ip: Ipv4Addr,
    frontend_port: u16,
    protocol: u8,
}

#[derive(Clone, Debug, Hash, Eq, PartialEq)]
struct Reverse {
    peer: String,
    proto: u8,
    src: Ipv4Addr,
    sport: u16,
    dst: Ipv4Addr,
    dport: u16,
}

#[derive(Clone)]
struct Flow {
    reply: Reverse,
    initiator_key: PeerKey,
    backend_key: PeerKey,
    forward_id: Option<String>,
    last: Instant,
    generation: u64,
    state: FlowState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReservationKind {
    New,
    Initiator,
    Reply,
}

/// A delivery must call `complete` exactly once. Failed delivery releases a new
/// reservation; only successful delivery installs or refreshes active state.
#[must_use = "a reservation must be completed to commit or release flow state"]
pub(super) struct Reservation {
    key: Tuple,
    generation: u64,
    kind: ReservationKind,
    event: ConnectionEvent,
}

pub(super) struct Flows {
    flows: HashMap<Tuple, Flow>,
    reverse: HashMap<Reverse, Tuple>,
    pending: HashMap<Tuple, Flow>,
    pending_reverse: HashSet<Reverse>,
    peer_counts: HashMap<String, usize>,
    hub_ip: Ipv4Addr,
    service_ports: HashSet<(u8, u16)>,
    next_udp_snat: u16,
    next_tcp_snat: u16,
    earliest_expiry: Option<Instant>,
    next_generation: Option<u64>,
    #[cfg(test)]
    expiry_scans: usize,
}

impl Default for Flows {
    fn default() -> Self {
        Self {
            flows: HashMap::new(),
            reverse: HashMap::new(),
            pending: HashMap::new(),
            pending_reverse: HashSet::new(),
            peer_counts: HashMap::new(),
            hub_ip: Ipv4Addr::new(10, 77, 0, 1),
            service_ports: HashSet::new(),
            next_udp_snat: SNAT_START,
            next_tcp_snat: SNAT_START,
            earliest_expiry: None,
            next_generation: Some(1),
            #[cfg(test)]
            expiry_scans: 0,
        }
    }
}

impl Flows {
    pub(super) fn clear(&mut self) {
        self.flows.clear();
        self.reverse.clear();
        self.pending.clear();
        self.pending_reverse.clear();
        self.peer_counts.clear();
        self.earliest_expiry = None;
    }

    pub(super) fn reconcile(&mut self, old: &RoutingConfig, new: &RoutingConfig) {
        let service_ports: HashSet<_> = new.forwards.services().collect();
        self.flows.retain(|key, flow| {
            if old.hub_ip != new.hub_ip
                || flow.forward_id.is_some()
                    && service_ports.contains(&(flow.reply.proto, flow.reply.dport))
            {
                return false;
            }
            let Some(source) = new.peers.get(&key.peer) else {
                return false;
            };
            let Some(target) = new.peers.get(&flow.reply.peer) else {
                return false;
            };
            if source.key_identity() != flow.initiator_key
                || target.key_identity() != flow.backend_key
                || source.ip() != key.ip
                || target.ip() != flow.reply.src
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
                    || !policy::forward_allowed(after, &source.group.id)
                {
                    return false;
                }
            } else if !policy::allows(&source.group, &target.group) {
                return false;
            }
            true
        });
        self.reverse.retain(|_, key| self.flows.contains_key(key));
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
        self.flows.retain(|_, flow| {
            if flow.deadline() > now {
                return true;
            }
            self.reverse.remove(&flow.reply);
            false
        });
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
    pub(super) fn prepare_direct(
        &mut self,
        packet: &ValidatedPacket,
        source: &impl PeerConfigView,
        destination: &impl PeerConfigView,
        now: Instant,
    ) -> Option<(RewritePlan, Reservation)> {
        if packet.dst() != destination.ip() {
            return None;
        }
        self.prepare(packet, source, destination, None, now)
    }

    pub(super) fn prepare_forward_packet(
        &mut self,
        packet: &ValidatedPacket,
        source: &impl PeerConfigView,
        forward: &ForwardConfig,
        backend: &impl PeerConfigView,
        now: Instant,
    ) -> Option<(RewritePlan, Reservation)> {
        if packet.protocol() != forward.protocol.number()
            || packet.dst() != self.hub_ip
            || packet.dst_port()? != forward.listen_port
        {
            return None;
        }
        self.prepare(packet, source, backend, Some(forward), now)
    }

    fn prepare(
        &mut self,
        packet: &ValidatedPacket,
        source: &impl PeerConfigView,
        destination: &impl PeerConfigView,
        forward: Option<&ForwardConfig>,
        now: Instant,
    ) -> Option<(RewritePlan, Reservation)> {
        let FlowAssociation::Connection(connection) = packet.association() else {
            return None;
        };
        let protocol = connection.event.protocol().number();
        let tuple = connection.tuple;
        let event = connection.event;
        let key = Tuple {
            peer: source.id().to_owned(),
            ip: tuple.src,
            port: tuple.src_port,
            frontend_ip: tuple.dst,
            frontend_port: tuple.dst_port,
            protocol,
        };
        // An expired tuple is a new flow and must satisfy its protocol's initiation rule.
        let destination_ip = destination.ip();
        let active = match self.flows.get(&key) {
            Some(flow) if flow.deadline() <= now => {
                self.remove_active(&key);
                None
            }
            other => other,
        };
        if let Some(flow) = active {
            if flow.reply.peer != destination.id()
                || flow.reply.src != destination_ip
                || flow.forward_id.as_deref() != forward.map(|f| f.id.as_str())
            {
                return None;
            }
            if event.starts_new_tcp() && flow.state.is_closing() {
                return None;
            }
            let plan = flow.rewrite_plan();
            return Some((
                plan,
                Reservation {
                    key,
                    generation: flow.generation,
                    kind: ReservationKind::Initiator,
                    event,
                },
            ));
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
                dst: destination_ip,
                dst_port: forward.target_port,
            })
        } else {
            None
        };
        let wire = output.unwrap_or(tuple);
        let reply = Reverse {
            peer: destination.id().to_owned(),
            proto: protocol,
            src: wire.dst,
            sport: wire.dst_port,
            dst: wire.src,
            dport: wire.src_port,
        };
        let generation = self.allocate_generation()?;
        let flow = Flow {
            reply: reply.clone(),
            initiator_key: source.key_identity(),
            backend_key: destination.key_identity(),
            forward_id: forward.map(|f| f.id.clone()),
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
                key,
                generation,
                kind: ReservationKind::New,
                event,
            },
        ))
    }

    fn reserve_capacity(&mut self, peer: &str, now: Instant) -> Option<()> {
        // Sweep at the relevant boundary too: a peer can be full long before
        // the global table is, and expired records must not strand its quota.
        if (self.flows.len() + self.pending.len() >= CAPACITY
            || self.peer_counts.get(peer).copied().unwrap_or(0) >= PEER_CAPACITY)
            && self.earliest_expiry.is_some_and(|deadline| deadline <= now)
        {
            self.expire(now);
        }
        (self.flows.len() + self.pending.len() < CAPACITY
            && self.peer_counts.get(peer).copied().unwrap_or(0) < PEER_CAPACITY)
            .then_some(())
    }

    fn choose_snat(
        &mut self,
        proto: u8,
        backend: &impl PeerConfigView,
        target_port: u16,
    ) -> Option<u16> {
        let backend_ip = backend.ip();
        let slots = (SNAT_END - SNAT_START + 1) as usize;
        let counter = if proto == 6 {
            &mut self.next_tcp_snat
        } else {
            &mut self.next_udp_snat
        };
        let mut idx = Reverse {
            peer: backend.id().to_owned(),
            proto,
            src: backend_ip,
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
                && !self.reverse.contains_key(&idx)
                && !self.pending_reverse.contains(&idx)
            {
                return Some(candidate);
            }
        }
        None
    }

    /// Commit/refresh only after successful business-data delivery; failure only releases pending state.
    pub(super) fn complete(&mut self, reservation: Reservation, delivered: bool, now: Instant) {
        let key = reservation.key;
        let deadline = if reservation.kind == ReservationKind::New {
            // Only the token that created this generation can release or commit it.
            let std::collections::hash_map::Entry::Occupied(entry) = self.pending.entry(key) else {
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
            self.reverse.insert(flow.reply.clone(), key.clone());
            self.flows.insert(key, flow);
            deadline
        } else {
            if !delivered {
                return;
            }
            let Some(flow) = self
                .flows
                .get_mut(&key)
                .filter(|flow| flow.generation == reservation.generation)
            else {
                return;
            };
            flow.delivered(
                reservation.event,
                reservation.kind == ReservationKind::Initiator,
                now,
            )
        };
        self.note_expiry(deadline);
    }

    fn remove_active(&mut self, key: &Tuple) {
        if let Some(flow) = self.flows.remove(key) {
            self.reverse.remove(&flow.reply);
            self.remove_peer_count(&key.peer);
        }
    }

    fn add_peer_count(counts: &mut HashMap<String, usize>, peer: &str) {
        if let Some(count) = counts.get_mut(peer) {
            *count += 1;
        } else {
            counts.insert(peer.to_owned(), 1);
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
        for key in self.flows.keys().chain(self.pending.keys()) {
            Self::add_peer_count(&mut self.peer_counts, &key.peer);
        }
    }

    fn note_expiry(&mut self, deadline: Instant) {
        self.earliest_expiry = Some(
            self.earliest_expiry
                .map_or(deadline, |current| current.min(deadline)),
        );
    }

    fn allocate_generation(&mut self) -> Option<u64> {
        let generation = self.next_generation?;
        self.next_generation = generation.checked_add(1);
        Some(generation)
    }

    fn recompute_earliest_expiry(&mut self) {
        self.earliest_expiry = self
            .flows
            .iter()
            .chain(self.pending.iter())
            .map(|(_, flow)| flow.deadline())
            .min();
    }

    /// Resolve both transport replies and related ICMP errors through the same
    /// committed reverse index. Related errors never create or refresh state.
    pub(super) fn lookup_reply(
        &mut self,
        packet: &ValidatedPacket,
        peer: &impl PeerConfigView,
        now: Instant,
    ) -> Option<(String, RewritePlan, Option<Reservation>)> {
        let (key, flow) = self.reply_mapping(packet, peer)?;
        let generation = flow.generation;
        if flow.deadline() <= now {
            let key = key.clone();
            self.remove_active(&key);
            return None;
        }
        let target = key.peer.clone();
        let (plan, reservation) = match packet.association() {
            FlowAssociation::Connection(connection) => (
                RewritePlan::Transport(PacketTuple {
                    src: key.frontend_ip,
                    src_port: key.frontend_port,
                    dst: key.ip,
                    dst_port: key.port,
                }),
                Some(Reservation {
                    key: key.clone(),
                    generation,
                    kind: ReservationKind::Reply,
                    event: connection.event,
                }),
            ),
            FlowAssociation::Related { .. } => (
                RewritePlan::Related {
                    original: PacketTuple {
                        src: key.ip,
                        src_port: key.port,
                        dst: key.frontend_ip,
                        dst_port: key.frontend_port,
                    },
                    sender: key.frontend_ip,
                    recipient: key.ip,
                },
                None,
            ),
            FlowAssociation::Stateless => return None,
        };
        Some((target, plan, reservation))
    }

    fn reply_mapping(
        &self,
        packet: &ValidatedPacket,
        peer: &impl PeerConfigView,
    ) -> Option<(&Tuple, &Flow)> {
        let (reverse, related) = match packet.association() {
            FlowAssociation::Connection(connection) => {
                if connection.event.starts_new_tcp() {
                    return None;
                }
                let tuple = connection.tuple;
                (
                    Reverse {
                        peer: peer.id().to_owned(),
                        proto: connection.event.protocol().number(),
                        src: tuple.src,
                        sport: tuple.src_port,
                        dst: tuple.dst,
                        dport: tuple.dst_port,
                    },
                    false,
                )
            }
            FlowAssociation::Related { protocol, quoted } => {
                if packet.dst() != quoted.src {
                    return None;
                }
                (
                    Reverse {
                        peer: peer.id().to_owned(),
                        proto: protocol.number(),
                        src: quoted.dst,
                        sport: quoted.dst_port,
                        dst: quoted.src,
                        dport: quoted.src_port,
                    },
                    true,
                )
            }
            FlowAssociation::Stateless => return None,
        };
        let key = self.reverse.get(&reverse)?;
        let flow = self.flows.get(key)?;
        if flow.backend_key != peer.key_identity() || (related && packet.src() != peer.ip()) {
            return None;
        }
        Some((key, flow))
    }

    pub(super) fn has_reply_mapping(
        &self,
        packet: &ValidatedPacket,
        peer: &impl PeerConfigView,
        now: Instant,
    ) -> bool {
        self.reply_mapping(packet, peer)
            .is_some_and(|(_, flow)| flow.deadline() > now)
    }
}

impl Flow {
    // The reverse lookup key already contains the translated endpoints.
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

    fn delivered(&mut self, event: ConnectionEvent, from_initiator: bool, now: Instant) -> Instant {
        if self.state.on_delivered(event, from_initiator, now) {
            self.last = self.last.max(now);
        }
        self.deadline()
    }

    fn deadline(&self) -> Instant {
        self.state.deadline(self.last)
    }
}

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
