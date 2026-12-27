//! State transitions for successfully delivered TCP segments.
use crate::kernel::packet::TcpSegment;
use std::time::Duration;
use std::time::Instant;

pub(super) const TCP_ESTABLISHED_IDLE: Duration = Duration::from_secs(2 * 60 * 60 + 4 * 60);
pub(super) const TCP_HANDSHAKE_IDLE: Duration = Duration::from_secs(60);
pub(super) const TCP_CLOSED_GRACE: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TcpState {
    SynSent {
        initiator_next: u32,
        initiator_end: u32,
    },
    SynReceived {
        initiator_next: u32,
        responder_next: u32,
        responder_end: u32,
    },
    Established,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct TcpFlowState {
    pub(super) handshake: TcpState,
    pub(super) fin_directions: u8,
    pub(super) closed_until: Option<Instant>,
}

impl TcpFlowState {
    pub(super) fn new(segment: TcpSegment) -> Self {
        Self {
            handshake: TcpState::SynSent {
                initiator_next: segment.seq.wrapping_add(1),
                initiator_end: segment
                    .seq
                    .wrapping_add(1)
                    .wrapping_add(segment.payload_len),
            },
            fin_directions: 0,
            closed_until: None,
        }
    }
    fn close(&mut self, now: Instant) {
        let deadline = now + TCP_CLOSED_GRACE;
        self.closed_until = Some(
            self.closed_until
                .map_or(deadline, |current| current.min(deadline)),
        );
    }

    pub(super) fn is_closing(self) -> bool {
        self.fin_directions != 0 || self.closed_until.is_some()
    }
    pub(super) fn deadline(self, last: Instant) -> Instant {
        self.closed_until.unwrap_or(
            last + if self.handshake == TcpState::Established {
                TCP_ESTABLISHED_IDLE
            } else {
                TCP_HANDSHAKE_IDLE
            },
        )
    }
    pub(super) fn on_delivered(&mut self, tcp: TcpSegment, from_initiator: bool, now: Instant) {
        if tcp.flags & (0x01 | 0x04) == 0 {
            self.handshake = match self.handshake {
                // TCP Fast Open may be accepted or declined; ACK must cover the SYN.
                TcpState::SynSent {
                    initiator_next,
                    initiator_end,
                } if !from_initiator
                    && tcp.flags & 0x12 == 0x12
                    && sequence_between(tcp.ack, initiator_next, initiator_end) =>
                {
                    TcpState::SynReceived {
                        initiator_next: tcp.ack,
                        responder_next: tcp.seq.wrapping_add(1),
                        responder_end: tcp.seq.wrapping_add(1).wrapping_add(tcp.payload_len),
                    }
                }
                // Track only successfully delivered contiguous or overlapping responder data.
                TcpState::SynReceived {
                    initiator_next,
                    responder_next,
                    responder_end,
                } if !from_initiator && tcp.flags & 0x12 == 0x10 && tcp.payload_len > 0 => {
                    let span = responder_end.wrapping_sub(responder_next);
                    let offset = tcp.seq.wrapping_sub(responder_next);
                    let candidate = offset.checked_add(tcp.payload_len);
                    let end = if span < (1 << 31)
                        && offset <= span
                        && candidate
                            .is_some_and(|candidate| candidate < (1 << 31) && candidate > span)
                    {
                        responder_next.wrapping_add(candidate.unwrap())
                    } else {
                        responder_end
                    };
                    TcpState::SynReceived {
                        initiator_next,
                        responder_next,
                        responder_end: end,
                    }
                }
                // A later client data/ACK can establish state if the first ACK was lost.
                TcpState::SynReceived {
                    initiator_next,
                    responder_next,
                    responder_end,
                } if from_initiator
                    && tcp.flags & 0x12 == 0x10
                    && (tcp.seq.wrapping_sub(initiator_next) as i32) >= 0
                    && sequence_between(tcp.ack, responder_next, responder_end) =>
                {
                    TcpState::Established
                }
                current => current,
            };
        }
        if tcp.flags & 0x04 != 0 {
            self.close(now);
        } else if tcp.flags & 0x01 != 0 {
            self.fin_directions |= if from_initiator { 1 } else { 2 };
            if self.fin_directions == 3 {
                self.close(now);
            }
        }
    }
}

fn sequence_between(value: u32, start: u32, end: u32) -> bool {
    value.wrapping_sub(start) <= end.wrapping_sub(start)
}
