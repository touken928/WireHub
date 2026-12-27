use crate::kernel::PeerRuntimeStats;
use std::{collections::HashMap, sync::Arc, time::Duration};

use tokio::sync::{mpsc, oneshot, watch, RwLock};

const RELOAD_SEND_TIMEOUT: Duration = Duration::from_secs(3);
const RELOAD_ACK_TIMEOUT: Duration = Duration::from_secs(3);

pub(super) type SharedStats = Arc<RwLock<Arc<HashMap<String, PeerRuntimeStats>>>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ReloadError {
    #[error("kernel is stopped")]
    Stopped,
    #[error("kernel reload timed out")]
    Timeout,
    #[error("kernel rejected the snapshot reload")]
    Rejected,
}

pub(super) struct ReloadCommand {
    pub(super) minimum_revision: i64,
    pub(super) ack: oneshot::Sender<Result<i64, ReloadError>>,
}

#[derive(Debug, PartialEq)]
pub struct Activation<T> {
    pub value: T,
    pub persisted_revision: i64,
    pub applied_revision: i64,
}

#[derive(Debug, PartialEq)]
pub enum ChangeError<E> {
    Unavailable(ReloadError),
    Write(E),
    Unconfirmed {
        persisted_revision: i64,
        cause: ReloadError,
    },
}

impl<E> ChangeError<E> {
    pub fn is_stopped(&self) -> bool {
        matches!(
            self,
            Self::Unavailable(ReloadError::Stopped)
                | Self::Unconfirmed {
                    cause: ReloadError::Stopped,
                    ..
                }
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ActivationError {
    #[error("snapshot source unavailable")]
    Source,
    #[error("invalid network configuration")]
    Invalid,
    #[error("snapshot older than required revision")]
    Stale,
    #[error("failed to install snapshot")]
    Install,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Initialized,
    Running,
    Recovering,
    Stopped,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KernelStatus {
    pub phase: Phase,
    pub applied_revision: Option<i64>,
    pub last_error: Option<ActivationError>,
}
impl KernelStatus {
    pub fn is_ready(self) -> bool {
        matches!(self.phase, Phase::Initialized | Phase::Running)
    }
}

#[derive(Clone)]
pub struct KernelHandle {
    pub(super) commands: mpsc::Sender<ReloadCommand>,
    pub(super) stats: SharedStats,
    pub(super) status: watch::Receiver<KernelStatus>,
}

impl KernelHandle {
    pub fn status(&self) -> KernelStatus {
        *self.status.borrow()
    }

    pub fn is_ready(&self) -> bool {
        self.status().is_ready()
    }

    /// Reserve capacity before the transaction. From commit through enqueue
    /// there must be no suspension point, even on request cancellation.
    pub async fn apply_change<T, E>(
        &self,
        write: impl FnOnce() -> Result<(T, i64), E>,
    ) -> Result<Activation<T>, ChangeError<E>> {
        let permit = tokio::time::timeout(RELOAD_SEND_TIMEOUT, self.commands.reserve())
            .await
            .map_err(|_| ChangeError::Unavailable(ReloadError::Timeout))?
            .map_err(|_| ChangeError::Unavailable(ReloadError::Stopped))?;
        let (ack, wait) = oneshot::channel();
        let (value, persisted_revision) = write().map_err(ChangeError::Write)?;
        permit.send(ReloadCommand {
            minimum_revision: persisted_revision,
            ack,
        });
        let applied_revision = match tokio::time::timeout(RELOAD_ACK_TIMEOUT, wait).await {
            Err(_) => Err(ReloadError::Timeout),
            Ok(Err(_)) => Err(ReloadError::Stopped),
            Ok(Ok(result)) => result,
        }
        .map_err(|cause| ChangeError::Unconfirmed {
            persisted_revision,
            cause,
        })?;
        Ok(Activation {
            value,
            persisted_revision,
            applied_revision,
        })
    }

    #[cfg(test)]
    pub async fn reload(&self) -> Result<(), ReloadError> {
        match self
            .apply_change(|| Ok::<_, std::convert::Infallible>(((), 0)))
            .await
        {
            Ok(_) => Ok(()),
            Err(ChangeError::Unavailable(e) | ChangeError::Unconfirmed { cause: e, .. }) => Err(e),
            Err(ChangeError::Write(e)) => match e {},
        }
    }

    #[cfg(test)]
    pub(crate) fn fill_reload_queue(&self) {
        for _ in 0..self.commands.max_capacity() {
            self.commands
                .try_send(ReloadCommand {
                    minimum_revision: 0,
                    ack: oneshot::channel().0,
                })
                .expect("expected free capacity");
        }
    }

    pub async fn stats(&self) -> Arc<HashMap<String, PeerRuntimeStats>> {
        let stats = self.stats.read().await.clone();
        if self.is_ready() {
            stats
        } else {
            Arc::default()
        }
    }
}

#[cfg(test)]
pub(crate) struct TestReceiver(mpsc::Receiver<ReloadCommand>);

#[cfg(test)]
pub(crate) struct TestReloadCommand(ReloadCommand);

#[cfg(test)]
impl TestReloadCommand {
    pub(crate) fn respond(self, result: Result<(), ReloadError>) {
        let _ = self.0.ack.send(result.map(|_| self.0.minimum_revision));
    }
}

#[cfg(test)]
impl TestReceiver {
    pub(crate) fn assert_idle(&self) {
        assert_eq!(
            self.0.capacity(),
            self.0.max_capacity(),
            "leaked reload capacity"
        );
    }
    pub(crate) async fn recv(&mut self) -> Option<TestReloadCommand> {
        self.0.recv().await.map(TestReloadCommand)
    }
}

#[cfg(test)]
pub(crate) fn test_harness() -> (KernelHandle, TestReceiver) {
    let (commands, receiver) = mpsc::channel(16);
    (
        KernelHandle {
            commands,
            stats: Arc::new(RwLock::new(Arc::default())),
            status: watch::channel(KernelStatus {
                phase: Phase::Stopped,
                applied_revision: None,
                last_error: None,
            })
            .1,
        },
        TestReceiver(receiver),
    )
}

#[cfg(test)]
#[path = "tests/control.rs"]
mod tests;
