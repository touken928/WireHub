//! Userspace WireGuard UDP router. Policy mutations are acknowledged by the dataplane.
mod control;
mod wireguard;

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::{
    net::UdpSocket,
    sync::{mpsc, watch, RwLock},
    time,
};

use super::{
    dataplane::{DataPlane, DeliveryAccounting, PreparedDelivery},
    CompiledSnapshot, PeerRuntimeStats,
};
#[cfg(test)]
pub(crate) use control::{test_harness, TestReceiver};
pub use control::{Activation, ChangeError, KernelHandle};
#[cfg(not(test))]
use control::{ActivationError, ReloadError};
#[cfg(test)]
pub use control::{ActivationError, ReloadError};
use control::{KernelStatus, Phase, ReloadCommand, SharedStats};

const TIMER: Duration = Duration::from_secs(1);
const PENDING_RETRY_INTERVAL: Duration = Duration::from_millis(100);
const RETRY_INITIAL: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("UDP socket failed: {0}")]
    Socket(#[from] std::io::Error),
    #[error("kernel command channel stopped")]
    Stopped,
}

#[derive(Debug)]
struct SnapshotRetry {
    delay: Duration,
    deadline: Option<Instant>,
}
impl SnapshotRetry {
    fn new() -> Self {
        Self {
            delay: RETRY_INITIAL,
            deadline: None,
        }
    }
    fn failed_at(&mut self, now: Instant) -> Instant {
        let retry_at = now + self.delay;
        self.deadline = Some(retry_at);
        self.delay = self.delay.saturating_mul(2).min(RETRY_MAX);
        retry_at
    }
    fn succeeded(&mut self) {
        self.delay = RETRY_INITIAL;
        self.deadline = None;
    }
}

fn recoverable_udp_error(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::AddrNotAvailable
    )
}

fn classify_udp_receive<T>(received: std::io::Result<T>) -> Result<Option<T>, std::io::Error> {
    match received {
        Ok(datagram) => Ok(Some(datagram)),
        Err(error) if recoverable_udp_error(error.kind()) => {
            eprintln!("recoverable UDP receive error: {:?}", error.kind());
            Ok(None)
        }
        Err(error) => {
            eprintln!("fatal UDP receive error: {:?}", error.kind());
            Err(error)
        }
    }
}

#[cfg(test)]
#[path = "tests/hooks.rs"]
mod test_support;
#[cfg(test)]
use test_support::*;
#[cfg(not(test))]
fn timers_enabled() -> bool {
    true
}

const MAX_PENDING_DRAIN_DELIVERIES: usize = 32;
const UDP_RX_BATCH: usize = 32;
const MAX_UDP_DATAGRAM: usize = 65535;

/// Reusable heap-allocated I/O buffers so `Kernel::run`'s async future stays compact.
struct PacketBuffers {
    rx: Vec<u8>,
    dec: Vec<u8>,
    tx: Vec<u8>,
}

impl PacketBuffers {
    fn new() -> Self {
        Self {
            rx: vec![0u8; MAX_UDP_DATAGRAM],
            dec: vec![0u8; MAX_UDP_DATAGRAM],
            tx: vec![0u8; MAX_UDP_DATAGRAM],
        }
    }
}

struct RuntimeState {
    wireguard: wireguard::WireGuard,
    dataplane: DataPlane,
    stats: HashMap<String, PeerRuntimeStats>,
}
impl RuntimeState {
    async fn deliver(
        &mut self,
        socket: &UdpSocket,
        prepared: PreparedDelivery<'_>,
        out: &mut [u8],
        now: Instant,
    ) -> super::EgressOutcome {
        let outcome = self
            .wireguard
            .deliver(socket, prepared.target_id(), prepared.bytes(), out)
            .await;
        account(
            &mut self.stats,
            self.dataplane.finish(prepared, outcome, now),
        );
        outcome
    }

    fn fail_closed(&mut self) {
        self.wireguard.clear();
        self.dataplane.clear();
        self.stats.clear();
    }
}

type SnapshotResult = Result<CompiledSnapshot, ActivationError>;
type Loader = Box<dyn FnMut() -> SnapshotResult + Send>;

async fn load_snapshot(mut loader: Loader) -> (Loader, SnapshotResult) {
    tokio::task::spawn_blocking(move || {
        let result = loader();
        (loader, result)
    })
    .await
    .unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
}

pub struct Kernel {
    socket: UdpSocket,
    loader: Option<Loader>,
    commands: mpsc::Receiver<ReloadCommand>,
    stats: SharedStats,
    status: watch::Sender<KernelStatus>,
    state: RuntimeState,
}

impl Drop for Kernel {
    fn drop(&mut self) {
        self.status
            .send_modify(|status| status.phase = Phase::Stopped);
        if let Ok(mut stats) = self.stats.try_write() {
            *stats = Arc::default();
        }
    }
}

impl Kernel {
    pub async fn initialize<E>(
        socket: UdpSocket,
        hub_private: [u8; 32],
        mut load: impl FnMut() -> Result<crate::model::NetworkSnapshot, E> + Send + 'static,
    ) -> Result<(Self, KernelHandle), ActivationError> {
        let (loader, initial) = load_snapshot(Box::new(move || {
            let raw = load().map_err(|_| ActivationError::Source)?;
            CompiledSnapshot::try_from(raw).map_err(|_| ActivationError::Invalid)
        }))
        .await;
        let initial = initial?;
        let stats = Arc::new(RwLock::new(Arc::default()));
        let (status, view) = watch::channel(KernelStatus {
            phase: Phase::Initialized,
            applied_revision: Some(initial.revision),
            last_error: None,
        });
        let (commands, receiver) = mpsc::channel(16);
        let handle = KernelHandle {
            commands,
            stats: stats.clone(),
            status: view,
        };
        let mut state = RuntimeState {
            wireguard: wireguard::WireGuard::new(hub_private),
            dataplane: DataPlane::default(),
            stats: HashMap::new(),
        };
        install_snapshot(initial, &mut state).map_err(|_| ActivationError::Install)?;
        publish_stats(&state, &stats).await;
        Ok((
            Self {
                socket,
                loader: Some(loader),
                commands: receiver,
                stats,
                status,
                state,
            },
            handle,
        ))
    }

    async fn finish_reload(
        &mut self,
        loaded: SnapshotResult,
        minimum_revision: &mut i64,
        retry: &mut SnapshotRetry,
    ) -> Result<i64, ReloadError> {
        let result = loaded.and_then(|snapshot| {
            let revision = snapshot.revision;
            if revision < *minimum_revision {
                return Err(ActivationError::Stale);
            }
            install_snapshot(snapshot, &mut self.state).map_err(|_| ActivationError::Install)?;
            Ok(revision)
        });
        match result {
            Ok(revision) => {
                *minimum_revision = revision;
                retry.succeeded();
                publish_stats(&self.state, &self.stats).await;
                self.status.send_replace(KernelStatus {
                    phase: Phase::Running,
                    applied_revision: Some(revision),
                    last_error: None,
                });
                Ok(revision)
            }
            Err(error) => {
                self.status.send_modify(|status| {
                    status.phase = Phase::Recovering;
                    status.last_error = Some(error);
                });
                self.state.fail_closed();
                retry.failed_at(Instant::now());
                publish_stats(&self.state, &self.stats).await;
                eprintln!("runtime reload snapshot failed; runtime remains fail-closed ({error})");
                Err(ReloadError::Rejected)
            }
        }
    }

    async fn deliver_prepared(
        &mut self,
        #[cfg_attr(not(test), allow(unused_variables))] peer_id: &str,
        prepared: PreparedDelivery<'_>,
        tx: &mut [u8],
        now: Instant,
    ) {
        let _outcome = self.state.deliver(&self.socket, prepared, tx, now).await;
        #[cfg(test)]
        if _outcome == super::EgressOutcome::NotReady {
            observe_queue(&self.state, peer_id);
        }
    }

    async fn handle_datagram(
        &mut self,
        endpoint: std::net::SocketAddr,
        len: usize,
        bufs: &mut PacketBuffers,
        cached_unix: i64,
    ) {
        let Some(event) = self
            .state
            .wireguard
            .receive(&self.socket, endpoint, &bufs.rx[..len], &mut bufs.dec)
            .await
        else {
            return;
        };
        let authenticated = event.authenticated;
        if let Some(runtime) = self.state.stats.get_mut(event.peer.id.as_ref()) {
            if event.handshake_authenticated {
                runtime.last_handshake_unix = Some(unix_now());
            }
            if event.data_authenticated {
                runtime.last_data_unix = Some(cached_unix);
            }
        }
        let now = Instant::now();
        match event.packets {
            wireguard::IngressPackets::None => {}
            wireguard::IngressPackets::Inline(range) => {
                if let Some(prepared) =
                    self.state
                        .dataplane
                        .route_in_place(&event.peer, &mut bufs.dec[range], now)
                {
                    self.deliver_prepared(&event.peer.id, prepared, &mut bufs.tx, now)
                        .await;
                }
            }
            wireguard::IngressPackets::Many(packets) => {
                for raw in packets {
                    if let Some(prepared) = self.state.dataplane.route_owned(&event.peer, raw, now)
                    {
                        self.deliver_prepared(&event.peer.id, prepared, &mut bufs.tx, now)
                            .await;
                    }
                }
            }
        }
        if authenticated && self.state.dataplane.pending_len() > 0 {
            drain_pending(
                &self.socket,
                &mut self.state,
                &mut bufs.tx,
                Some(&event.peer.id),
            )
            .await;
        }
        #[cfg(test)]
        PACKET_RESULT_OBSERVER
            .try_with(|observer| {
                let _ = observer.send(authenticated);
            })
            .ok();
    }

    pub async fn run(mut self) -> Result<(), RunError> {
        let mut bufs = PacketBuffers::new();
        let mut cached_unix = unix_now();
        let mut timers = time::interval_at(time::Instant::now() + TIMER, TIMER);
        timers.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        let mut pending_retries = time::interval_at(
            time::Instant::now() + PENDING_RETRY_INTERVAL,
            PENDING_RETRY_INTERVAL,
        );
        pending_retries.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        let mut retry = SnapshotRetry::new();
        self.status
            .send_modify(|status| status.phase = Phase::Running);
        let mut minimum_revision = self.status.borrow().applied_revision.unwrap_or(0);
        // Moving the sole loader into the future serializes loads. Only the
        // event loop installs results and acknowledges commands.
        let mut loading = None;
        let mut pending: Option<ReloadCommand> = None;
        loop {
            tokio::select! { biased;
                _ = self.status.closed(), if loading.is_some() => return Err(RunError::Stopped),
                (loader, loaded) = async { loading.as_mut().unwrap().await }, if loading.is_some() => {
                    loading = None;
                    self.loader = Some(loader);
                    let result = self.finish_reload(loaded, &mut minimum_revision, &mut retry).await;
                    if let Some(command) = pending.take() {
                        let _ = command.ack.send(result);
                    }
                }
                command = self.commands.recv(), if loading.is_none() => {
                    let Some(command) = command else { return Err(RunError::Stopped); };
                    minimum_revision = minimum_revision.max(command.minimum_revision);
                    retry = SnapshotRetry::new();
                    pending = Some(command);
                    loading = Some(Box::pin(load_snapshot(self.loader.take().unwrap())));
                }
                _ = timers.tick(), if timers_enabled() => {
                    cached_unix = unix_now();
                    self.state.dataplane.expire(Instant::now());
                    self.state.wireguard.tick(&self.socket, &mut bufs.tx).await;
                    if loading.is_none() && retry.deadline.is_some_and(|at| Instant::now() >= at) {
                        loading = Some(Box::pin(load_snapshot(self.loader.take().unwrap())));
                    } else {
                        publish_stats(&self.state, &self.stats).await;
                    }
                }
                _ = pending_retries.tick(), if timers_enabled() && self.state.dataplane.pending_len() > 0 => {
                    drain_pending(&self.socket, &mut self.state, &mut bufs.tx, None).await;
                }
                received = self.socket.recv_from(&mut bufs.rx) => {
                    let (len, endpoint) = match classify_udp_receive(received) {
                        Ok(Some(x)) => x,
                        Ok(None) => continue,
                        Err(error) => return Err(RunError::Socket(error)),
                    };
                    self.handle_datagram(endpoint, len, &mut bufs, cached_unix).await;
                    for _ in 1..UDP_RX_BATCH {
                        match self.socket.try_recv_from(&mut bufs.rx) {
                            Ok((len, endpoint)) => {
                                self.handle_datagram(endpoint, len, &mut bufs, cached_unix).await;
                            }
                            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                            Err(error) => match classify_udp_receive::<()>(Err(error)) {
                                Ok(_) => continue,
                                Err(fatal) => return Err(RunError::Socket(fatal)),
                            },
                        }
                    }
                }
            }
        }
    }
}

fn install_snapshot(compiled: CompiledSnapshot, state: &mut RuntimeState) -> Result<(), ()> {
    let routing = compiled.routing;
    let retained = state.wireguard.install(routing.identities())?;
    let mut next_stats = compiled.initial_stats;
    for (id, stats) in &mut next_stats {
        // Disabled peers retain counters even though their tunnels are removed.
        if retained.contains(id.as_str())
            || !routing.contains_peer(id)
            || !state.dataplane.contains_peer(id)
        {
            if let Some(prior) = state.stats.get(id) {
                *stats = *prior;
            }
        }
    }
    state.dataplane.reconcile(routing);
    state.stats = next_stats;
    Ok(())
}

async fn publish_stats(state: &RuntimeState, target: &SharedStats) {
    #[cfg(test)]
    observe_publish();
    *target.write().await = Arc::new(state.stats.clone());
}
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
fn account(stats: &mut HashMap<String, PeerRuntimeStats>, accounting: Option<DeliveryAccounting>) {
    if let Some(a) = accounting {
        if let Some(s) = stats.get_mut(a.source_id.as_ref()) {
            s.rx_bytes = s.rx_bytes.saturating_add(a.bytes);
        }
        if let Some(s) = stats.get_mut(a.target_id.as_ref()) {
            s.tx_bytes = s.tx_bytes.saturating_add(a.bytes);
        }
    }
}
async fn drain_pending(
    socket: &UdpSocket,
    state: &mut RuntimeState,
    out: &mut [u8],
    target_id: Option<&str>,
) -> usize {
    let mut remaining = state.dataplane.pending_len();
    let mut prepared_count = 0;
    while remaining > 0 && prepared_count < MAX_PENDING_DRAIN_DELIVERIES {
        let now = Instant::now();
        let Some(prepared) =
            state
                .dataplane
                .prepare_retry_for_target(&mut remaining, now, target_id)
        else {
            break;
        };
        prepared_count += 1;
        #[cfg(test)]
        observe_retry(&prepared);
        #[cfg(test)]
        if let Ok(outcome) = DRAIN_EGRESS_OVERRIDE.try_with(|outcome| *outcome) {
            account(
                &mut state.stats,
                state.dataplane.finish(prepared, outcome, now),
            );
            continue;
        }
        state.deliver(socket, prepared, out, now).await;
    }
    #[cfg(test)]
    observe_batch(prepared_count, state);
    prepared_count
}

#[cfg(test)]
mod tests;
