//! Flow lifetime and delivery rules. The packet layer only emits connection events.
use super::tcp;
use crate::kernel::packet::ConnectionEvent;
use std::time::{Duration, Instant};

pub(super) const UDP_IDLE: Duration = Duration::from_secs(60);
#[derive(Clone, Copy, Debug)]
pub(super) enum FlowState {
    Tcp(tcp::TcpFlowState),
    Udp,
}

impl FlowState {
    pub(super) fn start(event: ConnectionEvent) -> Option<Self> {
        match event {
            ConnectionEvent::Tcp(segment) if event.starts_new_tcp() => {
                Some(Self::Tcp(tcp::TcpFlowState::new(segment)))
            }
            ConnectionEvent::Udp => Some(Self::Udp),
            _ => None,
        }
    }

    pub(super) fn deadline(self, last: Instant) -> Instant {
        match self {
            Self::Tcp(state) => state.deadline(last),
            Self::Udp => last + UDP_IDLE,
        }
    }
    /// Only successful transport delivery advances state or refreshes idle time.
    pub(super) fn on_delivered(
        &mut self,
        event: ConnectionEvent,
        from_initiator: bool,
        now: Instant,
    ) -> bool {
        match (self, event) {
            (Self::Tcp(state), ConnectionEvent::Tcp(segment)) => {
                state.on_delivered(segment, from_initiator, now);
                true
            }
            (Self::Udp, ConnectionEvent::Udp) => true,
            _ => false,
        }
    }
    pub(super) fn is_closing(self) -> bool {
        match self {
            Self::Tcp(state) => state.is_closing(),
            Self::Udp => false,
        }
    }
    #[cfg(test)]
    pub(super) fn tcp_state(self) -> Option<tcp::TcpState> {
        match self {
            Self::Tcp(state) => Some(state.handshake),
            _ => None,
        }
    }
    #[cfg(test)]
    pub(super) fn fin_directions(self) -> u8 {
        match self {
            Self::Tcp(state) => state.fin_directions,
            _ => 0,
        }
    }
    #[cfg(test)]
    pub(super) fn closed_until(self) -> Option<Instant> {
        match self {
            Self::Tcp(state) => state.closed_until,
            _ => None,
        }
    }
}
