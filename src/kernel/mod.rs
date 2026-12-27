//! Userspace network kernel. Application code depends only on this facade.
mod dataplane;
mod hash;
mod packet;
mod runtime;

use dataplane::CompiledSnapshot;
pub(in crate::kernel) use hash::{FastMap, FastSet};
#[cfg(test)]
pub(crate) use runtime::{test_harness, TestReceiver};
pub(crate) use runtime::{Activation, ChangeError};
#[cfg(test)]
pub use runtime::{ActivationError, ReloadError};
pub use runtime::{Kernel, KernelHandle, RunError};
use std::sync::Arc;

#[cfg(test)]
mod benchmark;
#[cfg(test)]
pub(crate) mod test_support;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EgressOutcome {
    Delivered,
    Failed,
    NotReady,
}

/// Public identity of the session that supplied an ingress event.
#[derive(Clone, Debug)]
struct AuthenticatedPeer {
    id: Arc<str>,
    key: [u8; 32],
    ip: std::net::Ipv4Addr,
}

/// Stable authentication identity installed into a WireGuard session.
/// The IP is carried only so the runtime can bind authenticated plaintext to
/// the snapshot identity before passing it to the dataplane.
#[derive(Clone, Debug, Eq, PartialEq)]
struct PeerIdentity {
    id: Arc<str>,
    key: [u8; 32],
    psk: Option<crate::model::PresharedKey>,
    ip: std::net::Ipv4Addr,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PeerRuntimeStats {
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub last_handshake_unix: Option<i64>,
    pub last_data_unix: Option<i64>,
}
