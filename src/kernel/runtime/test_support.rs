use super::RuntimeState;
use tokio::sync::mpsc;
tokio::task_local! { pub(super) static STATS_PUBLISH_COUNT: std::cell::Cell<usize>; }
tokio::task_local! { pub(super) static STATS_PUBLISH_OBSERVER: mpsc::UnboundedSender<usize>; }
tokio::task_local! { pub(super) static PACKET_RESULT_OBSERVER: mpsc::UnboundedSender<bool>; }
tokio::task_local! { pub(super) static DISABLE_TIMERS_FOR_TEST: bool; }
pub(super) fn timers_enabled() -> bool {
    !DISABLE_TIMERS_FOR_TEST
        .try_with(|disabled| *disabled)
        .unwrap_or(false)
}
#[derive(Debug)]
pub(super) struct QueueObservation {
    pub(super) queued: Vec<crate::kernel::dataplane::PendingObservation>,
    pub(super) queued_bytes: usize,
    pub(super) flow_counts: (usize, usize),
    pub(super) source_counters: (u64, u64),
}
tokio::task_local! { pub(super) static QUEUE_OBSERVER: mpsc::UnboundedSender<QueueObservation>; }
#[derive(Debug, Eq, PartialEq)]
pub(super) struct DrainRetryObservation {
    pub(super) target_id: String,
    pub(super) packet_id: u16,
}
tokio::task_local! { pub(super) static DRAIN_RETRY_OBSERVER: mpsc::UnboundedSender<DrainRetryObservation>; }
#[derive(Debug)]
pub(super) struct DrainBatchObservation {
    pub(super) prepared: usize,
    pub(super) pending: usize,
}
tokio::task_local! { pub(super) static DRAIN_BATCH_OBSERVER: mpsc::UnboundedSender<DrainBatchObservation>; }
tokio::task_local! { pub(super) static DRAIN_EGRESS_OVERRIDE: crate::kernel::EgressOutcome; }

pub(super) fn observe_queue(state: &RuntimeState, id: &str) {
    QUEUE_OBSERVER
        .try_with(|observer| {
            let counters = state
                .stats
                .get(id)
                .map(|p| (p.rx_bytes, p.tx_bytes))
                .unwrap_or_default();
            let _ = observer.send(QueueObservation {
                queued: state.dataplane.test_pending_observation(),
                queued_bytes: state.dataplane.pending_queue_bytes(),
                flow_counts: state.dataplane.flow_counts(),
                source_counters: counters,
            });
        })
        .ok();
}
pub(super) fn observe_publish() {
    STATS_PUBLISH_COUNT
        .try_with(|count| {
            count.set(count.get() + 1);
            STATS_PUBLISH_OBSERVER
                .try_with(|observer| {
                    let _ = observer.send(count.get());
                })
                .ok();
        })
        .ok();
}
pub(super) fn observe_retry(prepared: &crate::kernel::dataplane::PreparedDelivery) {
    DRAIN_RETRY_OBSERVER
        .try_with(|observer| {
            let packet_id = prepared
                .bytes()
                .get(4..6)
                .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
                .unwrap_or_default();
            let _ = observer.send(DrainRetryObservation {
                target_id: prepared.target_id().to_owned(),
                packet_id,
            });
        })
        .ok();
}
pub(super) fn observe_batch(prepared_count: usize, state: &RuntimeState) {
    DRAIN_BATCH_OBSERVER
        .try_with(|observer| {
            let _ = observer.send(DrainBatchObservation {
                prepared: prepared_count,
                pending: state.dataplane.pending_len(),
            });
        })
        .ok();
}
