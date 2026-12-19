use super::*;
impl Flows {
    pub(crate) fn prepare_direct_test(
        &mut self,
        packet: &ValidatedPacket,
        source: &impl PeerConfigView,
        destination: &impl PeerConfigView,
        now: Instant,
    ) -> Option<(Vec<u8>, Reservation)> {
        let (plan, reservation) = self.prepare_direct(packet, source, destination, now)?;
        match packet.clone().rewrite(plan) {
            Some(bytes) => Some((bytes, reservation)),
            None => {
                self.complete(reservation, false, now);
                None
            }
        }
    }
    pub(crate) fn prepare_forward_packet_test<F: Clone + Into<ForwardConfig>>(
        &mut self,
        packet: &ValidatedPacket,
        source: &impl PeerConfigView,
        forward: &F,
        backend: &impl PeerConfigView,
        now: Instant,
    ) -> Option<(Vec<u8>, Reservation)> {
        let forward = forward.clone().into();
        let (plan, reservation) =
            self.prepare_forward_packet(packet, source, &forward, backend, now)?;
        match packet.clone().rewrite(plan) {
            Some(bytes) => Some((bytes, reservation)),
            None => {
                self.complete(reservation, false, now);
                None
            }
        }
    }
    pub(crate) fn lookup_reply_test(
        &mut self,
        packet: &ValidatedPacket,
        peer: &impl PeerConfigView,
        now: Instant,
    ) -> Option<(String, Vec<u8>, Option<Reservation>)> {
        let (target, plan, reservation) = self.lookup_reply(packet, peer, now)?;
        match packet.clone().rewrite(plan) {
            Some(bytes) => Some((target, bytes, reservation)),
            None => {
                if let Some(r) = reservation {
                    self.complete(r, false, now)
                }
                None
            }
        }
    }
    pub(crate) fn test_state_counts(&self) -> (usize, usize) {
        (self.flows.len(), self.pending.len())
    }
    pub(crate) fn test_active_observation(&self) -> Option<(Instant, usize, usize, usize)> {
        self.flows.values().next().map(|flow| {
            (
                flow.last,
                self.reverse.len(),
                self.pending_reverse.len(),
                self.peer_counts.values().sum(),
            )
        })
    }
    pub(crate) fn test_index_counts(&self) -> (usize, usize, usize) {
        (
            self.reverse.len(),
            self.pending_reverse.len(),
            self.peer_counts.values().sum(),
        )
    }
}
