use super::*;

#[tokio::test]
async fn reload_fails_when_command_receiver_is_closed() {
    let (state, receiver) = test_state(false);
    drop(receiver);
    assert!(state.management.kernel().reload().await.is_err());
}

#[tokio::test]
async fn cancel_acl_update_at_cooperative_reservation_leaves_database_unchanged() {
    use std::{
        future::{poll_fn, Future},
        task::Poll,
    };

    let (state, mut rx) = test_state(true);
    for id in ["source", "allowed"] {
        state
            .management
            .store()
            .add_group(&Group {
                id: id.into(),
                name: id.into(),
                allowed_groups: vec![],
            })
            .unwrap();
    }

    // Exhaust this poll's budget without yielding to the scheduler. The next
    // cooperative operation must therefore suspend before it can enqueue.
    poll_fn(|cx| loop {
        let mut consume = Box::pin(tokio::task::consume_budget());
        if consume.as_mut().poll(cx).is_pending() {
            return Poll::Ready(());
        }
    })
    .await;

    let mut request = Box::pin(legacy_acl(
        State(state.clone()),
        Path("source".into()),
        Json(SetAcl {
            allowed_groups: vec!["allowed".into()],
        }),
    ));
    let suspended_before_completion =
        poll_fn(|cx| Poll::Ready(request.as_mut().poll(cx).is_pending())).await;
    drop(request);

    assert!(
        suspended_before_completion,
        "handler unexpectedly completed"
    );
    assert_eq!(
        state
            .management
            .store()
            .group("source")
            .unwrap()
            .unwrap()
            .allowed_groups,
        Vec::<String>::new(),
        "cancelled request must not commit before obtaining a reload permit"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(10), rx.recv())
            .await
            .is_err(),
        "reload should not have been enqueued before cancellation"
    );
}

#[tokio::test]
async fn cancel_acl_update_after_sync_send_keeps_reload_command_queued() {
    let (state, mut rx) = test_state(true);
    for id in ["source", "other"] {
        state
            .management
            .store()
            .add_group(&Group {
                id: id.into(),
                name: id.into(),
                allowed_groups: vec![],
            })
            .unwrap();
    }
    let task = tokio::spawn(legacy_acl(
        State(state.clone()),
        Path("source".into()),
        Json(SetAcl {
            allowed_groups: vec!["other".into()],
        }),
    ));
    let command = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        state
            .management
            .store()
            .group("source")
            .unwrap()
            .unwrap()
            .allowed_groups,
        vec!["other"]
    );
    task.abort();
    let _ = task.await;
    // The reload command has already been synchronously published. Its ack
    // receiver may be gone, but cancellation cannot retract the command.
    command.respond(Ok(()));
    assert_no_reload(&mut rx).await;
}

#[tokio::test]
async fn no_op_and_database_error_release_reserved_reload_capacity() {
    let (state, mut rx) = test_state(true);
    for id in ["source", "other"] {
        state
            .management
            .store()
            .add_group(&Group {
                id: id.into(),
                name: id.into(),
                allowed_groups: vec![],
            })
            .unwrap();
    }
    let missing = legacy_acl(
        State(state.clone()),
        Path("missing".into()),
        Json(SetAcl {
            allowed_groups: vec![],
        }),
    )
    .await
    .into_response();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let invalid = legacy_acl(
        State(state.clone()),
        Path("source".into()),
        Json(SetAcl {
            allowed_groups: vec!["missing".into()],
        }),
    )
    .await
    .into_response();
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    assert_no_reload(&mut rx).await;

    rx.assert_idle();

    let task = tokio::spawn(legacy_acl(
        State(state),
        Path("source".into()),
        Json(SetAcl {
            allowed_groups: vec!["other".into()],
        }),
    ));
    let command = rx.recv().await.unwrap();
    command.respond(Ok(()));
    assert_eq!(task.await.unwrap().into_response().status(), StatusCode::OK);
}

#[tokio::test]
async fn full_reload_queue_rejects_acl_and_setup_before_database_mutation() {
    let (state, mut rx) = test_state(true);
    state
        .management
        .store()
        .add_group(&Group {
            id: "source".into(),
            name: "source".into(),
            allowed_groups: vec![],
        })
        .unwrap();
    state.management.kernel().fill_reload_queue();

    let (status, _) = response_text(
        legacy_acl(
            State(state.clone()),
            Path("source".into()),
            Json(SetAcl {
                allowed_groups: vec!["another".into()],
            }),
        )
        .await
        .into_response(),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(state
        .management
        .store()
        .group("source")
        .unwrap()
        .unwrap()
        .allowed_groups
        .is_empty());

    let mut unconfigured = test_state(false);
    unconfigured.0.management.kernel().fill_reload_queue();
    let (status, body) = response_text(
        post_setup(
            State(unconfigured.0.clone()),
            Json(SetupRequest {
                subnet: "172.23.45.0/24".into(),
                endpoint: "hub.example:51820".into(),
                persistent_keepalive: 25,
            }),
        )
        .await
        .into_response(),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!body.contains("settings saved"));
    assert!(unconfigured
        .0
        .management
        .store()
        .network_settings()
        .unwrap()
        .is_none());

    for _ in 0..16 {
        assert!(rx.recv().await.is_some());
    }
    assert_no_reload(&mut rx).await;
    for _ in 0..16 {
        assert!(unconfigured.1.recv().await.is_some());
    }
    assert_no_reload(&mut unconfigured.1).await;
}

#[tokio::test]
async fn full_reload_queue_rejects_each_mutation_family_before_writing() {
    let (state, mut rx) = test_state(true);
    for id in ["g", "other"] {
        state
            .management
            .store()
            .add_group(&Group {
                id: id.into(),
                name: id.into(),
                allowed_groups: vec![],
            })
            .unwrap();
    }
    let mut peer = Peer {
        id: "p".into(),
        name: "peer".into(),
        public_key: "pk".into(),
        ipv4: String::new(),
        group_id: "g".into(),
        enabled: true,
        received_bytes: 0,
        sent_bytes: 0,
        last_handshake_unix: None,
    };
    assert!(state
        .management
        .store()
        .create_peer_allocated(&mut peer)
        .unwrap());
    state
        .management
        .store()
        .create_forward(&mut Forward {
            id: "f".into(),
            name: "forward".into(),
            protocol: "tcp".into(),
            target_peer_id: "p".into(),
            listen_port: 80,
            target_port: 80,
            allowed_group_ids: vec!["g".into()].into(),
        })
        .unwrap();
    let before = state.management.store().runtime_snapshot().unwrap();
    state.management.kernel().fill_reload_queue();

    let (
        create_group_status,
        delete_group_status,
        acl_status,
        create_forward_status,
        delete_forward_status,
        create_peer_status,
        delete_peer_status,
        move_peer_status,
    ) = tokio::join!(
        async {
            create_group(State(state.clone()), Json(NewGroup { name: "new".into() }))
                .await
                .into_response()
                .status()
        },
        async {
            delete_group(State(state.clone()), Path("other".into()))
                .await
                .into_response()
                .status()
        },
        async {
            legacy_acl(
                State(state.clone()),
                Path("g".into()),
                Json(SetAcl {
                    allowed_groups: vec!["other".into()],
                }),
            )
            .await
            .into_response()
            .status()
        },
        async {
            create_forward(
                State(state.clone()),
                Json(NewForward {
                    name: "new".into(),
                    protocol: "tcp".into(),
                    target_peer_id: "p".into(),
                    listen_port: None,
                    target_port: 81,
                    allowed_group_ids: vec!["g".into()].into(),
                }),
            )
            .await
            .into_response()
            .status()
        },
        async {
            delete_forward(State(state.clone()), Path("f".into()))
                .await
                .into_response()
                .status()
        },
        async {
            create_peer(
                State(state.clone()),
                Json(NewPeer {
                    name: "new".into(),
                    group_id: "g".into(),
                }),
            )
            .await
            .into_response()
            .status()
        },
        async {
            delete_peer(State(state.clone()), Path("p".into()))
                .await
                .into_response()
                .status()
        },
        async {
            move_peer(
                State(state.clone()),
                Path("p".into()),
                Json(MovePeer {
                    group_id: "other".into(),
                }),
            )
            .await
            .into_response()
            .status()
        },
    );
    assert_eq!(
        [
            create_group_status,
            delete_group_status,
            acl_status,
            create_forward_status,
            delete_forward_status,
            create_peer_status,
            delete_peer_status,
            move_peer_status
        ],
        [StatusCode::SERVICE_UNAVAILABLE; 8]
    );
    let after = state.management.store().runtime_snapshot().unwrap();
    assert_eq!(
        serde_json::to_value(after.settings).unwrap(),
        serde_json::to_value(before.settings).unwrap()
    );
    assert_eq!(
        serde_json::to_value(after.groups).unwrap(),
        serde_json::to_value(before.groups).unwrap()
    );
    assert_eq!(
        serde_json::to_value(after.peers).unwrap(),
        serde_json::to_value(before.peers).unwrap()
    );
    assert_eq!(
        serde_json::to_value(after.forwards).unwrap(),
        serde_json::to_value(before.forwards).unwrap()
    );
    for _ in 0..16 {
        assert!(rx.recv().await.is_some());
    }
    assert_no_reload(&mut rx).await;
}
