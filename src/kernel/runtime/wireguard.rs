//! WireGuard session and UDP egress boundary.
//!
//! This module intentionally deals only in peer identities and encrypted
//! packets. Routing policy, flows, and accounting remain in the runtime and
//! dataplane respectively.
use std::{collections::HashSet, net::SocketAddr, ops::Range, sync::Arc};

use crate::kernel::{AuthenticatedPeer, EgressOutcome, FastMap, PeerIdentity};
use boringtun::{
    noise::{handshake::parse_handshake_anon, rate_limiter::RateLimiter, Packet, Tunn, TunnResult},
    x25519::{PublicKey, StaticSecret},
};
use tokio::net::UdpSocket;

/// WireGuard-owned per-peer tunnel state. No business routing configuration
/// is stored here.
struct Session {
    identity: PeerIdentity,
    tunnel: Tunn,
    pending_confirmation: Option<u32>,
    endpoint: Option<SocketAddr>,
    receiver_index: u32,
}

pub(super) struct WireGuard {
    hub_private: [u8; 32],
    hub_secret: StaticSecret,
    hub_public: PublicKey,
    limiter: Arc<RateLimiter>,
    sessions: FastMap<Arc<str>, Session>,
    indexes: FastMap<u32, Arc<str>>,
    by_key: FastMap<[u8; 32], Arc<str>>,
    next_index: u32,
}

pub(super) enum IngressPackets {
    None,
    Inline(Range<usize>),
    Many(Vec<Vec<u8>>),
}
#[cfg(test)]
impl IngressPackets {
    pub(super) fn is_empty(&self) -> bool {
        match self {
            Self::None => true,
            Self::Inline(range) => range.is_empty(),
            Self::Many(list) => list.is_empty(),
        }
    }
}

pub(super) struct IngressEvent {
    pub(super) peer: AuthenticatedPeer,
    pub(super) packets: IngressPackets,
    pub(super) authenticated: bool,
    pub(super) handshake_authenticated: bool,
    pub(super) data_authenticated: bool,
}

impl WireGuard {
    pub(super) fn new(private: [u8; 32]) -> Self {
        let hub_secret = StaticSecret::from(private);
        let hub_public = PublicKey::from(&hub_secret);
        let limiter = Arc::new(RateLimiter::new(&hub_public, 100));
        Self {
            hub_private: private,
            hub_secret,
            hub_public,
            limiter,
            sessions: FastMap::default(),
            indexes: FastMap::default(),
            by_key: FastMap::default(),
            next_index: 1,
        }
    }

    /// Atomically reconcile transport identities, retaining the tunnel only
    /// when stable ID, public key and preshared key are unchanged.
    pub(super) fn install(
        &mut self,
        identities: Vec<PeerIdentity>,
    ) -> Result<HashSet<Arc<str>>, ()> {
        let count = identities.len();
        let mut ids = HashSet::with_capacity(count);
        let mut by_key = FastMap::with_capacity_and_hasher(count, Default::default());
        let mut retained = HashSet::with_capacity(count);
        let mut reserved = HashSet::with_capacity(count);
        for peer in &identities {
            if !ids.insert(&peer.id) || by_key.insert(peer.key, Arc::clone(&peer.id)).is_some() {
                return Err(());
            }
            if let Some(session) = self
                .sessions
                .get(&peer.id)
                .filter(|s| s.identity.key == peer.key && s.identity.psk == peer.psk)
            {
                retained.insert(Arc::clone(&peer.id));
                reserved.insert(session.receiver_index);
            }
        }

        // Plan all allocations before touching live sessions. Even a retained peer
        // advances the cursor, while its existing index stays reserved.
        let mut cursor = self.next_index;
        let mut indexes = FastMap::with_capacity_and_hasher(count, Default::default());
        let mut planned = Vec::with_capacity(count);
        for peer in identities {
            let candidate = Self::allocate_index(&mut cursor, &reserved)?;
            let index = if retained.contains(&peer.id) {
                self.sessions[&peer.id].receiver_index
            } else {
                reserved.insert(candidate);
                candidate
            };
            indexes.insert(index, Arc::clone(&peer.id));
            planned.push((peer, index));
        }
        self.sessions.retain(|id, _| retained.contains(id));
        for (peer, index) in planned {
            if let Some(session) = self.sessions.get_mut(&peer.id) {
                session.identity = peer;
            } else {
                self.sessions.insert(
                    Arc::clone(&peer.id),
                    Session::new(self.hub_private, peer, index, self.limiter.clone()),
                );
            }
        }
        self.next_index = cursor;
        self.indexes = indexes;
        self.by_key = by_key;
        Ok(retained)
    }

    fn allocate_index(cursor: &mut u32, reserved: &HashSet<u32>) -> Result<u32, ()> {
        for _ in 0..u16::MAX {
            *cursor = cursor.wrapping_add(1).max(1) & 0x00ff_ffff;
            let index = *cursor << 8;
            if !reserved.contains(&index) {
                return Ok(index);
            }
        }
        Err(())
    }

    pub(super) fn clear(&mut self) {
        self.sessions.clear();
        self.indexes.clear();
        self.by_key.clear();
    }
    #[cfg(test)]
    pub(super) fn identity(&self, id: &str) -> Option<&PeerIdentity> {
        self.sessions.get(id).map(|r| &r.identity)
    }
    #[cfg(test)]
    pub(super) fn endpoint(&self, id: &str) -> Option<SocketAddr> {
        self.sessions.get(id).and_then(|r| r.endpoint)
    }
    #[cfg(test)]
    pub(super) fn set_endpoint(&mut self, id: &str, endpoint: Option<SocketAddr>) {
        if let Some(r) = self.sessions.get_mut(id) {
            r.endpoint = endpoint;
        }
    }
    #[cfg(test)]
    pub(super) fn receiver_index(&self, id: &str) -> Option<u32> {
        self.sessions.get(id).map(|r| r.receiver_index)
    }

    /// Deliver application plaintext through the peer transport. A cold
    /// session may emit only its own handshake initiation; that is not a
    /// successful application delivery and plaintext is not passed to it.
    pub(super) async fn deliver(
        &mut self,
        socket: &UdpSocket,
        target_id: &str,
        plaintext: &[u8],
        out: &mut [u8],
    ) -> EgressOutcome {
        let Some(session) = self.sessions.get_mut(target_id) else {
            return EgressOutcome::Failed;
        };
        if session.tunnel.time_since_last_handshake().is_none() {
            if let Some(endpoint) = session.endpoint {
                if let TunnResult::WriteToNetwork(initiation) =
                    session.tunnel.format_handshake_initiation(out, false)
                {
                    let _ = socket.send_to(initiation, endpoint).await;
                }
            }
            return EgressOutcome::NotReady;
        }
        // A handshake emitted by BoringTun is not a completed data delivery.
        let TunnResult::WriteToNetwork(wire) = session.tunnel.encapsulate(plaintext, out) else {
            return EgressOutcome::Failed;
        };
        if !is_data_packet(wire) {
            return EgressOutcome::NotReady;
        }
        let Some(endpoint) = session.endpoint else {
            return EgressOutcome::Failed;
        };
        if socket.send_to(wire, endpoint).await.is_ok() {
            EgressOutcome::Delivered
        } else {
            EgressOutcome::Failed
        }
    }

    pub(super) async fn receive(
        &mut self,
        socket: &UdpSocket,
        endpoint: SocketAddr,
        bytes: &[u8],
        out: &mut [u8],
    ) -> Option<IngressEvent> {
        let verified = self.limiter.verify_packet(Some(endpoint.ip()), bytes, out);
        let packet = match verified {
            Ok(packet) => packet,
            Err(TunnResult::WriteToNetwork(cookie)) => {
                let _ = socket.send_to(cookie, endpoint).await;
                return None;
            }
            Err(_) => return None,
        };
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum PacketKind {
            HandshakeInit,
            HandshakeResponse,
            Data,
            Other,
        }
        let mut data_index = None;
        let (packet_kind, id) = match packet {
            Packet::HandshakeInit(init) => {
                #[cfg(test)]
                ANON_PARSE_COUNT
                    .with(|count| count.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
                let id = parse_handshake_anon(&self.hub_secret, &self.hub_public, &init)
                    .ok()
                    .and_then(|h| self.by_key.get(&h.peer_static_public).cloned());
                (PacketKind::HandshakeInit, id)
            }
            Packet::HandshakeResponse(resp) => (
                PacketKind::HandshakeResponse,
                self.indexes
                    .get(&(resp.receiver_idx & 0xffff_ff00))
                    .cloned(),
            ),
            Packet::PacketCookieReply(cookie) => (
                PacketKind::Other,
                self.indexes
                    .get(&(cookie.receiver_idx & 0xffff_ff00))
                    .cloned(),
            ),
            Packet::PacketData(data) => {
                data_index = Some(data.receiver_idx);
                (
                    PacketKind::Data,
                    self.indexes
                        .get(&(data.receiver_idx & 0xffff_ff00))
                        .cloned(),
                )
            }
        };
        let id = id?;
        let session = self.sessions.get_mut(&id)?;
        let out_base = out.as_ptr() as usize;
        let mut pending = session.tunnel.decapsulate(Some(endpoint.ip()), bytes, out);
        let mut authenticated = false;
        let mut handshake_authenticated = false;
        let mut data_authenticated = false;
        let mut packets = IngressPackets::None;
        let mut first_result = true;
        loop {
            match pending {
                TunnResult::WriteToNetwork(packet) => {
                    if first_result {
                        if packet_kind == PacketKind::HandshakeInit
                            && matches!(
                                Tunn::parse_incoming_packet(packet),
                                Ok(Packet::HandshakeResponse(_))
                            )
                        {
                            authenticated = true;
                            // Only traffic under the new key proves the peer received our response.
                            // The response sender index follows the four-byte message type.
                            session.pending_confirmation =
                                Some(u32::from_le_bytes(packet[4..8].try_into().unwrap()));
                        } else if packet_kind == PacketKind::HandshakeResponse
                            && is_data_packet(packet)
                        {
                            session.pending_confirmation = None;
                            authenticated = true;
                            handshake_authenticated = true;
                        }
                    }
                    first_result = false;
                    let _ = socket.send_to(packet, endpoint).await;
                    pending = session.tunnel.decapsulate(None, &[], out);
                }
                TunnResult::WriteToTunnelV4(packet, _) => {
                    first_result = false;
                    authenticated = true;
                    data_authenticated = true;
                    if packet_kind == PacketKind::Data {
                        let start = packet.as_ptr() as usize - out_base;
                        packets = IngressPackets::Inline(start..start + packet.len());
                        break;
                    }
                    let owned = packet.to_vec();
                    match &mut packets {
                        IngressPackets::None => packets = IngressPackets::Many(vec![owned]),
                        IngressPackets::Many(list) => list.push(owned),
                        IngressPackets::Inline(_) => unreachable!(),
                    }
                    pending = session.tunnel.decapsulate(None, &[], out);
                }
                TunnResult::WriteToTunnelV6(_, _) => {
                    first_result = false;
                    data_authenticated = true;
                    if packet_kind == PacketKind::Data {
                        break;
                    }
                    pending = session.tunnel.decapsulate(None, &[], out);
                }
                TunnResult::Done => {
                    if packet_kind == PacketKind::Data {
                        authenticated = true;
                        data_authenticated = true;
                    }
                    break;
                }
                TunnResult::Err(_) => break,
            }
        }
        if data_authenticated && data_index.is_some() && data_index == session.pending_confirmation
        {
            session.pending_confirmation = None;
            handshake_authenticated = true;
        }
        if authenticated {
            session.endpoint = Some(endpoint);
        }
        Some(IngressEvent {
            peer: AuthenticatedPeer {
                id,
                key: session.identity.key,
                ip: session.identity.ip,
            },
            packets,
            authenticated,
            handshake_authenticated,
            data_authenticated,
        })
    }

    pub(super) async fn tick(&mut self, socket: &UdpSocket, out: &mut [u8]) {
        self.limiter.reset_count();
        for session in self.sessions.values_mut() {
            let result = session.tunnel.update_timers(out);
            if let (TunnResult::WriteToNetwork(packet), Some(endpoint)) = (result, session.endpoint)
            {
                let _ = socket.send_to(packet, endpoint).await;
            }
        }
    }
}

#[inline]
fn is_data_packet(wire: &[u8]) -> bool {
    wire.len() >= 32 && wire[..4] == [4, 0, 0, 0]
}

#[cfg(test)]
thread_local! { pub(super) static ANON_PARSE_COUNT: std::sync::atomic::AtomicUsize = const { std::sync::atomic::AtomicUsize::new(0) }; }

impl Session {
    fn new(
        hub_key: [u8; 32],
        identity: PeerIdentity,
        receiver_index: u32,
        limiter: std::sync::Arc<boringtun::noise::rate_limiter::RateLimiter>,
    ) -> Self {
        Self {
            tunnel: Tunn::new(
                StaticSecret::from(hub_key),
                PublicKey::from(identity.key),
                identity.psk.map(|key| key.0),
                None,
                receiver_index >> 8,
                Some(limiter),
            ),
            identity,
            pending_confirmation: None,
            endpoint: None,
            receiver_index,
        }
    }
}

#[cfg(test)]
#[path = "tests/wireguard.rs"]
mod tests;
