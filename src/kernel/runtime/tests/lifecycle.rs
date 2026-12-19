use super::*;

#[tokio::test]
async fn initialization_reports_source_failure() {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let result = Kernel::initialize(socket, [1; 32], || Err(ActivationError::Source)).await;
    assert!(matches!(result, Err(ActivationError::Source)));
}

#[tokio::test]
async fn dropping_unpolled_run_future_clears_readiness() {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (kernel, handle) = Kernel::initialize(socket, [2; 32], || Ok::<_, ()>(empty_snapshot()))
        .await
        .unwrap();
    assert!(handle.is_ready());
    drop(kernel.run());
    assert!(!handle.is_ready());
}

#[tokio::test]
async fn dropping_initialized_kernel_clears_readiness() {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (kernel, handle) = Kernel::initialize(socket, [22; 32], || Ok::<_, ()>(empty_snapshot()))
        .await
        .unwrap();
    assert!(handle.is_ready());
    drop(kernel);
    assert!(!handle.is_ready());
}

#[tokio::test]
async fn aborted_run_task_clears_readiness_and_stopped_exit_is_not_ready() {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (kernel, handle) = Kernel::initialize(socket, [23; 32], || Ok::<_, ()>(empty_snapshot()))
        .await
        .unwrap();
    let task = tokio::spawn(kernel.run());
    tokio::task::yield_now().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(!handle.is_ready());

    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (mut kernel, handle) =
        Kernel::initialize(socket, [24; 32], || Ok::<_, ()>(empty_snapshot()))
            .await
            .unwrap();
    kernel.commands.close();
    let task = tokio::spawn(kernel.run());
    assert!(matches!(task.await.unwrap(), Err(RunError::Stopped)));
    assert!(!handle.is_ready());
}

#[tokio::test]
async fn kernel_panic_clears_readiness_and_queued_reload_survives_caller_cancellation() {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let load_calls = calls.clone();
    let (kernel, handle) = Kernel::initialize(socket, [3; 32], move || {
        if load_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
            panic!("loader panic");
        }
        Ok::<_, ()>(empty_snapshot())
    })
    .await
    .unwrap();
    let task = tokio::spawn(kernel.run());
    let reload = tokio::spawn({
        let handle = handle.clone();
        async move { handle.reload().await }
    });
    tokio::time::timeout(Duration::from_secs(1), async {
        while calls.load(std::sync::atomic::Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    reload.abort();
    let joined = tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .unwrap();
    assert!(joined.unwrap_err().is_panic());
    assert!(
        !handle.is_ready(),
        "dropping the kernel after a loader panic clears readiness"
    );
    assert_eq!(handle.reload().await, Err(ReloadError::Stopped));
}

#[tokio::test]
async fn canceled_reload_ack_wait_does_not_cancel_queued_command() {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (kernel, handle) = Kernel::initialize(socket, [25; 32], {
        let calls = calls.clone();
        move || {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok::<_, ()>(empty_snapshot())
        }
    })
    .await
    .unwrap();
    let caller = tokio::spawn({
        let handle = handle.clone();
        async move { handle.reload().await }
    });
    tokio::time::timeout(Duration::from_secs(1), async {
        while handle.commands.capacity() == 16 {
            tokio::task::yield_now().await
        }
    })
    .await
    .unwrap();
    caller.abort();
    let task = tokio::spawn(kernel.run());
    tokio::time::timeout(Duration::from_secs(1), async {
        while calls.load(std::sync::atomic::Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await
        }
    })
    .await
    .unwrap();
    assert!(handle.is_ready());
    task.abort();
    let _ = task.await;
}

#[test]
fn snapshot_retry_schedule_caps_and_resets_after_success() {
    let start = Instant::now();
    let mut retry = SnapshotRetry::new();
    let mut at = start;
    for (next_delay, elapsed) in [
        (2, 1),
        (4, 3),
        (8, 7),
        (16, 15),
        (30, 31),
        (30, 61),
        (30, 91),
    ] {
        at = retry.failed_at(at);
        assert_eq!(at.duration_since(start), Duration::from_secs(elapsed));
        assert_eq!(retry.delay, Duration::from_secs(next_delay));
    }
    retry.succeeded();
    assert_eq!(retry.failed_at(start).duration_since(start), RETRY_INITIAL);
}

#[test]
fn udp_receive_error_classifier_recovers_expected_datagram_errors_only() {
    for kind in [
        std::io::ErrorKind::Interrupted,
        std::io::ErrorKind::ConnectionReset,
        std::io::ErrorKind::ConnectionRefused,
        std::io::ErrorKind::AddrNotAvailable,
    ] {
        assert!(recoverable_udp_error(kind), "{kind:?}");
    }
    for kind in [
        std::io::ErrorKind::PermissionDenied,
        std::io::ErrorKind::NotConnected,
        std::io::ErrorKind::Other,
    ] {
        assert!(!recoverable_udp_error(kind), "{kind:?}");
    }
}

#[tokio::test]
async fn udp_receive_task_survives_recoverable_errors_and_fails_on_fatal_error() {
    async fn injected_receiver(
        mut incoming: mpsc::UnboundedReceiver<std::io::Result<u8>>,
    ) -> Result<u8, std::io::Error> {
        loop {
            match classify_udp_receive(incoming.recv().await.expect("injected receive result"))? {
                Some(datagram) => return Ok(datagram),
                None => continue,
            }
        }
    }
    let (tx, rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(injected_receiver(rx));
    for kind in [
        std::io::ErrorKind::Interrupted,
        std::io::ErrorKind::ConnectionReset,
        std::io::ErrorKind::ConnectionRefused,
    ] {
        tx.send(Err(std::io::Error::from(kind))).unwrap();
    }
    tx.send(Ok(42)).unwrap();
    assert_eq!(
        timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        42
    );
    let (tx, rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(injected_receiver(rx));
    tx.send(Err(std::io::Error::from(
        std::io::ErrorKind::PermissionDenied,
    )))
    .unwrap();
    assert_eq!(
        timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::PermissionDenied
    );
}

#[tokio::test]
async fn blocked_reload_keeps_timers_live_and_does_not_delay_shutdown() {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (mut pause, started, release) = pause_first_reload();
    let (kernel, handle) = Kernel::initialize(socket, [1; 32], move || {
        pause();
        Ok::<_, ()>(empty_snapshot())
    })
    .await
    .unwrap();
    assert_eq!(handle.status().phase, Phase::Initialized);
    let (observer, mut published) = mpsc::unbounded_channel();
    let run = tokio::spawn(STATS_PUBLISH_COUNT.scope(
        std::cell::Cell::new(0),
        STATS_PUBLISH_OBSERVER.scope(observer, kernel.run()),
    ));
    let caller = tokio::spawn(async move { handle.reload().await });
    timeout(Duration::from_secs(2), started)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        timeout(Duration::from_secs(2), published.recv())
            .await
            .unwrap(),
        Some(1)
    );
    assert!(!caller.is_finished());
    caller.abort();
    let _ = caller.await;
    assert!(matches!(
        timeout(Duration::from_secs(1), run).await.unwrap().unwrap(),
        Err(RunError::Stopped)
    ));
    drop(release);
}
