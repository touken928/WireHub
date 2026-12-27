//! Synchronous routing state. Zero WireGuard, socket, storage, or async dependencies.
mod flows;
mod pending;
mod snapshot;
mod tcp;

use std::{
    net::Ipv4Addr,
    sync::Arc,
    time::{Duration, Instant},
};

use super::packet::{FlowKind, Packet, RewritePlan, TransportProtocol, TransportUndo};
use super::{AuthenticatedPeer, EgressOutcome};
use flows::{Flows, Reservation};
use pending::{PendingPacket, PendingQueue};
#[cfg(test)]
use pending::{PENDING_BYTES, PENDING_LIMIT};
#[cfg(test)]
use snapshot::group_allows;
pub(super) use snapshot::CompiledSnapshot;
use snapshot::RoutingConfig;

const PENDING_TTL: Duration = Duration::from_secs(3);

#[cfg(test)]
pub(super) type PendingObservation = (
    String,
    String,
    Option<String>,
    Ipv4Addr,
    Ipv4Addr,
    Ipv4Addr,
    u16,
    u8,
);

#[derive(Clone, Debug, Eq, PartialEq)]
enum RouteOrigin {
    Direct,
    Forward {
        id: Arc<str>,
        protocol: TransportProtocol,
        listen_port: u16,
        target_port: u16,
    },
    ReplyOnly,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct RouteStamp {
    source_id: Arc<str>,
    source_key: [u8; 32],
    source_ip: Ipv4Addr,
    target_id: Arc<str>,
    target_key: [u8; 32],
    target_ip: Ipv4Addr,
    origin: RouteOrigin,
}

enum DeliveryPayload {
    Direct,
    InPlace(TransportUndo),
    Owned(Vec<u8>),
}

#[must_use = "a prepared delivery must be finished exactly once"]
pub(super) struct PreparedDelivery<'a> {
    packet: Packet<'a>,
    stamp: RouteStamp,
    payload: DeliveryPayload,
    reservation: Option<Reservation>,
    original_deadline: Option<Instant>,
}

impl PreparedDelivery<'_> {
    #[inline]
    pub(super) fn target_id(&self) -> &str {
        &self.stamp.target_id
    }
    #[inline]
    pub(super) fn bytes(&self) -> &[u8] {
        match &self.payload {
            DeliveryPayload::Owned(bytes) => bytes,
            DeliveryPayload::Direct | DeliveryPayload::InPlace(_) => self.packet.bytes(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DeliveryAccounting {
    pub source_id: Arc<str>,
    pub target_id: Arc<str>,
    pub bytes: u64,
}

#[derive(Default)]
pub(super) struct DataPlane {
    config: RoutingConfig,
    flows: Flows,
    pending: PendingQueue,
}

impl DataPlane {
    pub(super) fn contains_peer(&self, id: &str) -> bool {
        self.config.contains_peer(id)
    }

    #[cfg(test)]
    pub(super) fn insert_test_peer(&mut self, identity: super::PeerIdentity) {
        self.config.insert_peer(snapshot::PeerConfig {
            id: identity.id,
            key: identity.key,
            ip: identity.ip,
            psk: identity.psk,
            group_idx: u16::MAX,
            group: Arc::new(crate::model::Group {
                id: "g".into(),
                name: "g".into(),
                allowed_groups: vec!["g".into()],
            }),
            allowed_mask: snapshot::GroupMask::Empty,
        });
    }

    #[cfg(test)]
    pub(super) fn has_route(&self, ip: Ipv4Addr) -> bool {
        self.config.peer_by_ip(ip).is_some()
    }

    #[cfg(test)]
    pub(super) fn authenticated_peer(&self, id: &str) -> Option<AuthenticatedPeer> {
        let peer = self.config.peer(id)?;
        Some(AuthenticatedPeer {
            id: Arc::clone(&peer.id),
            key: peer.key,
            ip: peer.ip,
        })
    }

    pub(super) fn clear(&mut self) {
        self.config = RoutingConfig::default();
        self.flows.clear();
        self.pending = PendingQueue::default();
    }

    pub(super) fn expire(&mut self, now: Instant) {
        self.flows.expire(now);
    }

    pub(super) fn reconcile(&mut self, new: RoutingConfig) {
        self.flows.reconcile(&self.config, &new);
        self.config = new;
        let now = Instant::now();
        let mut pending = std::mem::take(&mut self.pending);
        pending.retain(|item| {
            item.deadline > now && self.provenance_valid(&item.packet, &item.stamp, now)
        });
        self.pending = pending;
    }

    /// Zero-copy validate + route directly over a caller-owned mutable buffer.
    #[inline]
    pub(super) fn route_in_place<'a>(
        &mut self,
        authenticated: &AuthenticatedPeer,
        bytes: &'a mut [u8],
        now: Instant,
    ) -> Option<PreparedDelivery<'a>> {
        let source = self.config.peer(&authenticated.id)?;
        if source.key != authenticated.key || source.ip != authenticated.ip {
            return None;
        }
        let packet = Packet::validate_in_place(bytes, source.ip)?;
        self.route_validated(&authenticated.id, packet, now, None)
    }

    /// Validate + route taking ownership of an already-allocated `Vec<u8>`.
    #[inline]
    pub(super) fn route_owned(
        &mut self,
        authenticated: &AuthenticatedPeer,
        bytes: Vec<u8>,
        now: Instant,
    ) -> Option<PreparedDelivery<'static>> {
        let source = self.config.peer(&authenticated.id)?;
        if source.key != authenticated.key || source.ip != authenticated.ip {
            return None;
        }
        let packet = Packet::validate_owned(bytes, source.ip)?;
        self.route_validated(&authenticated.id, packet, now, None)
    }

    #[cfg(test)]
    pub(super) fn route_slice(
        &mut self,
        authenticated: &AuthenticatedPeer,
        bytes: &[u8],
        now: Instant,
    ) -> Option<PreparedDelivery<'static>> {
        let source = self.config.peer(&authenticated.id)?;
        if source.key != authenticated.key || source.ip != authenticated.ip {
            return None;
        }
        let packet = Packet::validate_slice(bytes, source.ip)?;
        self.route_validated(&authenticated.id, packet, now, None)
    }

    #[inline]
    pub(super) fn pending_len(&self) -> usize {
        self.pending.len()
    }

    #[cfg(test)]
    pub(super) fn prepare_retry(
        &mut self,
        remaining: &mut usize,
        now: Instant,
    ) -> Option<PreparedDelivery<'static>> {
        self.prepare_retry_for_target(remaining, now, None)
    }

    pub(super) fn prepare_retry_for_target(
        &mut self,
        remaining: &mut usize,
        now: Instant,
        target_id: Option<&str>,
    ) -> Option<PreparedDelivery<'static>> {
        while let Some(item) = self.pending.next_retry(remaining, now, target_id) {
            if !self.provenance_valid(&item.packet, &item.stamp, now) {
                continue;
            }
            let expected = item.stamp;
            let retry = (item.deadline, expected.origin == RouteOrigin::ReplyOnly);
            if let Some(prepared) =
                self.route_validated(&expected.source_id, item.packet, now, Some(retry))
            {
                if prepared.stamp == expected {
                    return Some(prepared);
                }
                let _ = self.finish(prepared, EgressOutcome::Failed, now);
            }
        }
        None
    }

    fn route_validated<'a>(
        &mut self,
        source_id: &str,
        mut packet: Packet<'a>,
        now: Instant,
        retry: Option<(Instant, bool)>,
    ) -> Option<PreparedDelivery<'a>> {
        let source = self.config.peer(source_id)?;
        let meta = packet.meta();
        let (target, origin, rewrite, reservation) =
            if let Some((id, rewrite, reservation)) = self.flows.lookup_reply(meta, source, now) {
                (
                    self.config.peer(&id)?,
                    RouteOrigin::ReplyOnly,
                    rewrite,
                    reservation,
                )
            } else {
                // Related ICMP and queued replies must never fall back to new routes.
                if retry.is_some_and(|(_, reply_only)| reply_only)
                    || matches!(meta.flow, FlowKind::Related { .. })
                {
                    return None;
                }
                let service = if Some(meta.dst) == self.config.hub_ip {
                    meta.dst_port().and_then(|port| {
                        self.config
                            .forwards
                            .candidates(meta.protocol, port)
                            .find_map(|rule| {
                                let target = self.config.forward_target(rule)?;
                                if !rule.allows_source(source) {
                                    return None;
                                }
                                let (rewrite, reservation) = self
                                    .flows
                                    .prepare_forward_packet(meta, source, rule, target, now)?;
                                let origin = RouteOrigin::Forward {
                                    id: Arc::clone(&rule.id),
                                    protocol: rule.protocol,
                                    listen_port: rule.listen_port,
                                    target_port: rule.target_port,
                                };
                                Some((target, origin, rewrite, Some(reservation)))
                            })
                    })
                } else {
                    None
                };
                if let Some(route) = service {
                    route
                } else {
                    let target = self.config.peer_by_ip(meta.dst)?;
                    if !source.allows_direct(target) {
                        return None;
                    }
                    if matches!(meta.flow, FlowKind::Stateless) {
                        (target, RouteOrigin::Direct, RewritePlan::Keep, None)
                    } else {
                        let (rewrite, reservation) =
                            self.flows.prepare_direct(meta, source, target, now)?;
                        (target, RouteOrigin::Direct, rewrite, Some(reservation))
                    }
                }
            };
        let stamp = RouteStamp {
            source_id: Arc::clone(&source.id),
            source_key: source.key,
            source_ip: source.ip,
            target_id: Arc::clone(&target.id),
            target_key: target.key,
            target_ip: target.ip,
            origin,
        };
        let (payload, reservation) =
            apply_rewrite(&mut self.flows, &mut packet, rewrite, reservation, now)?;
        Some(PreparedDelivery {
            packet,
            stamp,
            payload,
            reservation,
            original_deadline: retry.map(|(deadline, _)| deadline),
        })
    }

    #[inline]
    pub(super) fn finish(
        &mut self,
        mut prepared: PreparedDelivery<'_>,
        outcome: EgressOutcome,
        now: Instant,
    ) -> Option<DeliveryAccounting> {
        if let Some(reservation) = prepared.reservation.take() {
            self.flows
                .complete(reservation, outcome == EgressOutcome::Delivered, now);
        }
        let bytes = prepared.bytes().len() as u64;
        match outcome {
            EgressOutcome::Delivered => Some(DeliveryAccounting {
                source_id: prepared.stamp.source_id,
                target_id: prepared.stamp.target_id,
                bytes,
            }),
            EgressOutcome::Failed => None,
            EgressOutcome::NotReady => {
                if let DeliveryPayload::InPlace(undo) = prepared.payload {
                    prepared.packet.undo_transport(undo);
                }
                let deadline = prepared.original_deadline.unwrap_or(now + PENDING_TTL);
                if deadline > now && self.provenance_valid(&prepared.packet, &prepared.stamp, now) {
                    self.pending.enqueue(PendingPacket {
                        packet: prepared.packet.into_owned(),
                        stamp: prepared.stamp,
                        deadline,
                    });
                }
                None
            }
        }
    }

    fn provenance_valid(&self, packet: &Packet<'_>, stamp: &RouteStamp, now: Instant) -> bool {
        let (Some(source), Some(target)) = (
            self.config.peer(&stamp.source_id),
            self.config.peer(&stamp.target_id),
        ) else {
            return false;
        };
        let meta = packet.meta();
        if meta.src != stamp.source_ip
            || source.key != stamp.source_key
            || source.ip != stamp.source_ip
            || target.key != stamp.target_key
            || target.ip != stamp.target_ip
        {
            return false;
        }
        match &stamp.origin {
            RouteOrigin::ReplyOnly => self.flows.has_reply_mapping(meta, source, now),
            RouteOrigin::Direct => source.allows_direct(target) && meta.dst == target.ip,
            RouteOrigin::Forward {
                id,
                protocol,
                listen_port,
                target_port,
            } => self.config.forwards.get(id).is_some_and(|f| {
                f.protocol == *protocol
                    && f.listen_port == *listen_port
                    && f.target_port == *target_port
                    && f.target_peer_id == target.id
                    && meta.protocol == protocol.number()
                    && meta.dst == self.config.hub_ip.unwrap_or(Ipv4Addr::UNSPECIFIED)
                    && meta.dst_port() == Some(*listen_port)
                    && f.allows_source(source)
            }),
        }
    }

    #[cfg(test)]
    pub(super) fn flow_counts(&self) -> (usize, usize) {
        self.flows.test_state_counts()
    }

    #[cfg(test)]
    pub(super) fn pending_counts(&self) -> (usize, usize) {
        (self.pending.len(), self.pending.bytes())
    }

    #[cfg(test)]
    pub(super) fn pending_queue_bytes(&self) -> usize {
        self.pending.bytes()
    }

    #[cfg(test)]
    pub(super) fn test_pending_observation(&self) -> Vec<PendingObservation> {
        self.pending
            .iter()
            .map(|item| {
                let fid = match &item.stamp.origin {
                    RouteOrigin::Forward { id, .. } => Some(id.to_string()),
                    _ => None,
                };
                let meta = item.packet.meta();
                (
                    item.stamp.source_id.to_string(),
                    item.stamp.target_id.to_string(),
                    fid,
                    meta.src,
                    meta.dst,
                    item.stamp.target_ip,
                    meta.src_port().unwrap_or_default(),
                    meta.protocol,
                )
            })
            .collect()
    }
}

#[inline]
fn apply_rewrite(
    flows: &mut Flows,
    packet: &mut Packet<'_>,
    plan: RewritePlan,
    reservation: Option<Reservation>,
    now: Instant,
) -> Option<(DeliveryPayload, Option<Reservation>)> {
    let payload = match plan {
        RewritePlan::Keep => Some(DeliveryPayload::Direct),
        RewritePlan::Transport(tuple) => packet
            .rewrite_transport(tuple)
            .map(DeliveryPayload::InPlace),
        RewritePlan::Related {
            original,
            sender,
            recipient,
        } => packet
            .rewrite_related(original, sender, recipient)
            .map(DeliveryPayload::Owned),
    };
    match payload {
        Some(payload) => Some((payload, reservation)),
        None => {
            if let Some(reservation) = reservation {
                flows.complete(reservation, false, now);
            }
            None
        }
    }
}

#[cfg(test)]
mod tests;
