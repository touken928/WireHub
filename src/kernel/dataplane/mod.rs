//! Synchronous routing state. This module deliberately has no WireGuard, socket,
//! storage, or async dependencies; the runtime only adapts its egress boundary.
mod flows;
mod pending;
mod policy;
mod snapshot;

use std::{
    net::Ipv4Addr,
    time::{Duration, Instant},
};

use super::packet::{self, FlowAssociation, RewritePlan, TransportProtocol, ValidatedPacket};
use super::{AuthenticatedPeer, EgressOutcome};
use flows::{Flows, Reservation};
use pending::{PendingPacket, PendingQueue};
#[cfg(test)]
use pending::{PENDING_BYTES, PENDING_LIMIT};
pub(super) use snapshot::CompiledSnapshot;
use snapshot::{PeerConfigView, PeerKey, RoutingConfig};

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

#[derive(Clone)]
pub(super) struct IngressPacket {
    source_id: String,
    packet: ValidatedPacket,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum RouteOrigin {
    Direct,
    Forward {
        id: String,
        protocol: TransportProtocol,
        listen_port: u16,
        target_port: u16,
    },
    ReplyOnly,
}
#[derive(Clone, Debug, Eq, PartialEq)]
struct RouteStamp {
    source_id: String,
    source_key: PeerKey,
    source_ip: Ipv4Addr,
    target_id: String,
    target_key: PeerKey,
    target_ip: Ipv4Addr,
    origin: RouteOrigin,
}

#[must_use = "a prepared delivery must be finished exactly once"]
pub(super) struct PreparedDelivery {
    ingress: IngressPacket,
    stamp: RouteStamp,
    rewritten: Option<Vec<u8>>,
    reservation: Option<Reservation>,
    original_deadline: Option<Instant>,
}
impl PreparedDelivery {
    pub(super) fn target_id(&self) -> &str {
        &self.stamp.target_id
    }
    pub(super) fn bytes(&self) -> &[u8] {
        self.rewritten
            .as_deref()
            .unwrap_or_else(|| self.ingress.packet.bytes())
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DeliveryAccounting {
    pub source_id: String,
    pub target_id: String,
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
        let peer = snapshot::PeerConfig {
            id: identity.id,
            key: identity.key,
            ip: identity.ip,
            psk: identity.psk,
            group: std::sync::Arc::new(crate::model::Group {
                id: "g".into(),
                name: "g".into(),
                allowed_groups: vec!["g".into()],
            }),
        };
        self.config.by_ip.insert(peer.ip, peer.id.clone());
        self.config.peers.insert(peer.id.clone(), peer);
    }
    #[cfg(test)]
    pub(super) fn has_route(&self, ip: Ipv4Addr) -> bool {
        self.config.by_ip.contains_key(&ip)
    }

    #[cfg(test)]
    pub(super) fn authenticated_peer(&self, id: &str) -> Option<AuthenticatedPeer> {
        let peer = self.config.peers.get(id)?;
        Some(AuthenticatedPeer {
            id: id.to_owned(),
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
            item.deadline > now && self.provenance_valid(&item.ingress, &item.stamp, now)
        });
        self.pending = pending;
    }
    pub(super) fn ingress<'a>(
        &self,
        authenticated: &AuthenticatedPeer,
        bytes: impl Into<std::borrow::Cow<'a, [u8]>>,
    ) -> Option<IngressPacket> {
        let source = self.config.peers.get(&authenticated.id)?;
        if source.key != authenticated.key || source.ip != authenticated.ip {
            return None;
        }
        let packet = packet::validate(bytes, source.ip)?;
        Some(IngressPacket {
            source_id: authenticated.id.clone(),
            packet,
        })
    }
    pub(super) fn prepare(
        &mut self,
        ingress: IngressPacket,
        now: Instant,
    ) -> Option<PreparedDelivery> {
        self.prepare_inner(ingress, now, None, None)
    }
    pub(super) fn pending_len(&self) -> usize {
        self.pending.len()
    }
    #[cfg(test)]
    pub(super) fn prepare_retry(
        &mut self,
        remaining: &mut usize,
        now: Instant,
    ) -> Option<PreparedDelivery> {
        self.prepare_retry_for_target(remaining, now, None)
    }
    pub(super) fn prepare_retry_for_target(
        &mut self,
        remaining: &mut usize,
        now: Instant,
        target_id: Option<&str>,
    ) -> Option<PreparedDelivery> {
        while let Some(item) = self.pending.next_retry(remaining, now, target_id) {
            if !self.provenance_valid(&item.ingress, &item.stamp, now) {
                continue;
            }
            let expected = item.stamp;
            if let Some(prepared) =
                self.prepare_inner(item.ingress, now, Some(item.deadline), Some(&expected))
            {
                if prepared.stamp == expected {
                    return Some(prepared);
                }
                let _ = self.finish(prepared, EgressOutcome::Failed, now);
            }
        }
        None
    }
    fn prepare_inner(
        &mut self,
        ingress: IngressPacket,
        now: Instant,
        deadline: Option<Instant>,
        expected: Option<&RouteStamp>,
    ) -> Option<PreparedDelivery> {
        let source = self.config.peers.get(&ingress.source_id)?;
        let packet = &ingress.packet;
        let (target, origin, rewrite, reservation) = if let Some((id, rewrite, reservation)) =
            self.flows.lookup_reply(packet, source, now)
        {
            (
                self.config.peers.get(&id)?,
                RouteOrigin::ReplyOnly,
                rewrite,
                reservation,
            )
        } else {
            // Related ICMP and queued replies must never fall back to new routes.
            if expected.is_some_and(|stamp| stamp.origin == RouteOrigin::ReplyOnly)
                || matches!(packet.association(), FlowAssociation::Related { .. })
            {
                return None;
            }
            let service = packet
                .dst_port()
                .filter(|_| Some(packet.dst()) == self.config.hub_ip)
                .and_then(|port| {
                    self.config
                        .forwards
                        .candidates(packet.protocol(), port)
                        .find_map(|rule| {
                            let target = self.config.peers.get(&rule.target_peer_id)?;
                            if !policy::forward_allowed(rule, &source.group.id) {
                                return None;
                            }
                            let (rewrite, reservation) = self
                                .flows
                                .prepare_forward_packet(packet, source, rule, target, now)?;
                            let origin = RouteOrigin::Forward {
                                id: rule.id.clone(),
                                protocol: rule.protocol,
                                listen_port: rule.listen_port,
                                target_port: rule.target_port,
                            };
                            Some((target, origin, rewrite, Some(reservation)))
                        })
                });
            if let Some(route) = service {
                route
            } else {
                let target = self
                    .config
                    .peers
                    .get(self.config.by_ip.get(&packet.dst())?)?;
                if !policy::allows(&source.group, &target.group) {
                    return None;
                }
                if matches!(packet.association(), FlowAssociation::Stateless) {
                    (target, RouteOrigin::Direct, RewritePlan::Keep, None)
                } else {
                    let (rewrite, reservation) =
                        self.flows.prepare_direct(packet, source, target, now)?;
                    (target, RouteOrigin::Direct, rewrite, Some(reservation))
                }
            }
        };
        // Untranslated deliveries can borrow the validated bytes, including on retry.
        let (rewritten, reservation) = match rewrite {
            RewritePlan::Keep => (None, reservation),
            _ => {
                let (bytes, reservation) = rewrite_reserved(
                    &mut self.flows,
                    packet,
                    rewrite,
                    reservation,
                    now,
                    ValidatedPacket::rewrite,
                )?;
                (Some(bytes), reservation)
            }
        };
        let stamp = RouteStamp {
            source_id: source.id.clone(),
            source_key: source.key_identity(),
            source_ip: source.ip,
            target_id: target.id.clone(),
            target_key: target.key_identity(),
            target_ip: target.ip,
            origin,
        };
        Some(PreparedDelivery {
            ingress,
            stamp,
            rewritten,
            reservation,
            original_deadline: deadline,
        })
    }
    pub(super) fn finish(
        &mut self,
        mut prepared: PreparedDelivery,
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
                let deadline = prepared.original_deadline.unwrap_or(now + PENDING_TTL);
                if deadline > now && self.provenance_valid(&prepared.ingress, &prepared.stamp, now)
                {
                    self.pending.enqueue(PendingPacket {
                        ingress: prepared.ingress,
                        stamp: prepared.stamp,
                        deadline,
                    });
                }
                None
            }
        }
    }
    fn provenance_valid(&self, ingress: &IngressPacket, stamp: &RouteStamp, now: Instant) -> bool {
        let (Some(source), Some(target)) = (
            self.config.peers.get(&stamp.source_id),
            self.config.peers.get(&stamp.target_id),
        ) else {
            return false;
        };
        if ingress.source_id != stamp.source_id
            || ingress.packet.src() != stamp.source_ip
            || source.key_identity() != stamp.source_key
            || source.ip != stamp.source_ip
            || target.key_identity() != stamp.target_key
            || target.ip != stamp.target_ip
        {
            return false;
        }
        match &stamp.origin {
            RouteOrigin::ReplyOnly => self.flows.has_reply_mapping(&ingress.packet, source, now),
            RouteOrigin::Direct => {
                policy::allows(&source.group, &target.group) && (ingress.packet.dst() == target.ip)
            }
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
                    && ingress.packet.protocol() == protocol.number()
                    && ingress.packet.dst() == self.config.hub_ip.unwrap_or(Ipv4Addr::UNSPECIFIED)
                    && ingress.packet.dst_port() == Some(*listen_port)
                    && policy::forward_allowed(f, &source.group.id)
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
                    RouteOrigin::Forward { id, .. } => Some(id.clone()),
                    _ => None,
                };
                (
                    item.stamp.source_id.clone(),
                    item.stamp.target_id.clone(),
                    fid,
                    item.ingress.packet.src(),
                    item.ingress.packet.dst(),
                    item.stamp.target_ip,
                    item.ingress.packet.src_port().unwrap_or_default(),
                    item.ingress.packet.protocol(),
                )
            })
            .collect()
    }
}

fn rewrite_reserved(
    flows: &mut Flows,
    packet: &ValidatedPacket,
    rewrite: RewritePlan,
    reservation: Option<Reservation>,
    now: Instant,
    apply: impl FnOnce(ValidatedPacket, RewritePlan) -> Option<Vec<u8>>,
) -> Option<(Vec<u8>, Option<Reservation>)> {
    match apply(packet.clone(), rewrite) {
        Some(bytes) => Some((bytes, reservation)),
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
