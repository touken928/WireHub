use super::*;

#[tokio::test]
async fn failed_setup_activation_reports_persisted_settings() {
    let store = Arc::new(Store::open(":memory:").unwrap());
    let (kernel, mut reload_rx) = test_harness();
    tokio::spawn(async move {
        if let Some(command) = reload_rx.recv().await {
            command.respond(Err(ReloadError::Rejected));
        }
    });
    store.bind_test_identity();
    let state = AppState {
        token: Some("secret".into()),
        management: Management::new(store.clone(), kernel, String::new()),
    };
    let response = post_setup(
        State(state),
        Json(SetupRequest {
            subnet: "172.23.45.0/24".into(),
            endpoint: "hub.example:51820".into(),
            persistent_keepalive: 25,
        }),
    )
    .await
    .into_response();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("settings saved"));
    assert_eq!(
        store.network_settings().unwrap().unwrap().subnet,
        "172.23.45.0/24"
    );
}

#[tokio::test]
async fn inventory_activation_errors_distinguish_committed_create_and_delete() {
    let (state, mut receiver) = test_state(true);
    let before = state.management.store().revision().unwrap();
    let create = tokio::spawn(create_group(
        State(state.clone()),
        Json(NewGroup {
            name: "saved".into(),
        }),
    ));
    let command = receiver.recv().await.unwrap();
    let saved = state.management.store().groups().unwrap().pop().unwrap();
    assert_eq!(state.management.store().revision().unwrap(), before + 1);
    // A second commit can overtake the first acknowledgement.
    let delete = tokio::spawn(delete_group(State(state.clone()), Path(saved.id)));
    let deletion = receiver.recv().await.unwrap();
    assert!(state.management.store().groups().unwrap().is_empty());
    command.respond(Err(ReloadError::Rejected));
    let (status, body) = response_text(create.await.unwrap().into_response()).await;
    let error: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(error["code"], "activation_unconfirmed");
    assert_eq!(error["persisted_revision"], before + 1);
    deletion.respond(Err(ReloadError::Rejected));
    let (status, body) = response_text(delete.await.unwrap().into_response()).await;
    let error: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(error["code"], "activation_unconfirmed");
    assert_eq!(error["persisted_revision"], before + 2);
}

#[tokio::test]
async fn endpoint_validation_status_matrix_does_not_queue_reload_for_failures() {
    let (s, mut rx) = test_state(false);
    let f = |name: &str, target: &str, groups: Vec<String>, port| NewForward {
        name: name.into(),
        protocol: "tcp".into(),
        target_peer_id: target.into(),
        listen_port: None,
        target_port: port,
        allowed_group_ids: groups.into(),
    };
    let (status, detail) = response_text(
        create_forward(State(s.clone()), Json(f("f", "missing", vec![], 80)))
            .await
            .into_response(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(detail.contains("setup required"));
    assert_no_reload(&mut rx).await;
    s.management
        .store()
        .setup("10.88.0.0/24", "hub.example:51820", 25)
        .unwrap();
    s.management
        .store()
        .add_group(&Group {
            id: "g".into(),
            name: "group".into(),
            allowed_groups: vec![],
        })
        .unwrap();
    let mut p = Peer {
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
    assert!(s.management.store().create_peer_allocated(&mut p).unwrap());
    for (request, expected, detail) in [
        (
            f("bad", "p", vec!["missing".into()], 81),
            StatusCode::BAD_REQUEST,
            "invalid reference",
        ),
        (
            f("bad", "missing", vec![], 82),
            StatusCode::BAD_REQUEST,
            "invalid reference",
        ),
        (
            f("   ", "p", vec![], 83),
            StatusCode::BAD_REQUEST,
            "name must not be empty",
        ),
    ] {
        let (status, body) = response_text(
            create_forward(State(s.clone()), Json(request))
                .await
                .into_response(),
        )
        .await;
        assert_eq!(status, expected);
        assert!(body.contains(detail), "{body}");
        assert_no_reload(&mut rx).await;
    }
    let mut zero = f("zero", "p", vec![], 80);
    zero.listen_port = Some(0);
    let response = create_forward(State(s.clone()), Json(zero))
        .await
        .into_response();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_no_reload(&mut rx).await;
    let first = f("dupe", "p", vec!["g".into()], 84);
    s.management
        .store()
        .create_forward(&mut Forward {
            id: "first".into(),
            name: first.name.clone(),
            protocol: first.protocol.clone(),
            target_peer_id: first.target_peer_id.clone(),
            listen_port: first.target_port,
            target_port: first.target_port,
            allowed_group_ids: first.allowed_group_ids.clone(),
        })
        .unwrap();
    let (status, body) = response_text(
        create_forward(
            State(s.clone()),
            Json(f("dupe2", "p", vec!["g".into()], 84)),
        )
        .await
        .into_response(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(body.contains("forward conflict"));
    assert_no_reload(&mut rx).await;
    let (status, body) = response_text(
        legacy_acl(
            State(s.clone()),
            Path("absent".into()),
            Json(SetAcl {
                allowed_groups: vec!["g".into()],
            }),
        )
        .await
        .into_response(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("group not found"));
    let (status, body) = response_text(
        delete_forward(State(s.clone()), Path("absent".into()))
            .await
            .into_response(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("forward not found"));
    let (status, body) = response_text(
        delete_group(State(s.clone()), Path("g".into()))
            .await
            .into_response(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(body.contains("resource is in use"));
    assert_no_reload(&mut rx).await;
    let unchanged = s.management.store().forwards().unwrap();
    assert_eq!(unchanged.len(), 1);
    assert_eq!(unchanged[0].allowed_group_ids, vec!["g".to_owned()].into());
    assert_eq!(
        s.management
            .store()
            .group("g")
            .unwrap()
            .unwrap()
            .allowed_groups,
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn forward_edit_requires_revision_and_activation_acknowledgement() {
    let (state, mut rx) = test_state(true);
    let mut headers = HeaderMap::new();
    state
        .management
        .store()
        .add_group(&Group {
            id: "g".into(),
            name: "g".into(),
            allowed_groups: vec![],
        })
        .unwrap();
    let mut peer = Peer {
        id: "p".into(),
        name: "p".into(),
        public_key: "key-p".into(),
        ipv4: String::new(),
        group_id: "g".into(),
        enabled: true,
        received_bytes: 0,
        sent_bytes: 0,
        last_handshake_unix: None,
    };
    state
        .management
        .store()
        .create_peer_allocated(&mut peer)
        .unwrap();
    state
        .management
        .store()
        .create_forward(&mut Forward {
            id: "f".into(),
            name: "f".into(),
            protocol: "tcp".into(),
            target_peer_id: "p".into(),
            listen_port: 8000,
            target_port: 8000,
            allowed_group_ids: Default::default(),
        })
        .unwrap();
    let body = || NewForward {
        name: "edited".into(),
        protocol: "tcp".into(),
        target_peer_id: "p".into(),
        listen_port: Some(8080),
        target_port: 8000,
        allowed_group_ids: vec!["g".into()].into(),
    };
    let response = update_forward(
        State(state.clone()),
        headers.clone(),
        Path("f".into()),
        Json(body()),
    )
    .await
    .into_response();
    assert_eq!(response.status(), StatusCode::PRECONDITION_REQUIRED);
    assert_no_reload(&mut rx).await;
    let revision = state.management.store().revision().unwrap();
    headers.insert(
        header::IF_MATCH,
        format!("\"{}\"", revision - 1).parse().unwrap(),
    );
    let response = update_forward(
        State(state.clone()),
        headers.clone(),
        Path("f".into()),
        Json(body()),
    )
    .await
    .into_response();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_no_reload(&mut rx).await;
    headers.insert(header::IF_MATCH, format!("\"{revision}\"").parse().unwrap());
    let task = tokio::spawn(update_forward(
        State(state.clone()),
        headers.clone(),
        Path("f".into()),
        Json(body()),
    ));
    let command = rx.recv().await.unwrap();
    assert!(
        !task.is_finished(),
        "Update must wait for runtime acknowledgement"
    );
    assert_eq!(
        state.management.store().forwards().unwrap()[0].allowed_group_ids,
        vec!["g".to_owned()].into()
    );
    assert_eq!(
        state.management.store().forwards().unwrap()[0].listen_port,
        8080
    );
    assert_eq!(
        state.management.store().forwards().unwrap()[0].target_port,
        8000
    );
    command.respond(Ok(()));
    assert_eq!(task.await.unwrap().into_response().status(), StatusCode::OK);
    let revision = state.management.store().revision().unwrap();
    headers.insert(header::IF_MATCH, format!("\"{revision}\"").parse().unwrap());
    let task = tokio::spawn(update_forward(
        State(state.clone()),
        headers,
        Path("f".into()),
        Json(body()),
    ));
    rx.recv()
        .await
        .unwrap()
        .respond(Err(crate::kernel::ReloadError::Rejected));
    let (status, text) = response_text(task.await.unwrap().into_response()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(text.contains("activation_unconfirmed"));
    assert!(text.contains(&format!("\"persisted_revision\":{}", revision + 1)));
}

#[tokio::test]
async fn peer_update_validates_and_waits_for_activation_before_success() {
    let (state, mut rx) = test_state(true);
    state
        .management
        .store()
        .add_group(&Group {
            id: "g".into(),
            name: "g".into(),
            allowed_groups: vec![],
        })
        .unwrap();
    let mut peer = Peer {
        id: "p".into(),
        name: "p".into(),
        public_key: "key".into(),
        ipv4: String::new(),
        group_id: "g".into(),
        enabled: true,
        received_bytes: 0,
        sent_bytes: 0,
        last_handshake_unix: None,
    };
    state
        .management
        .store()
        .create_peer_allocated(&mut peer)
        .unwrap();
    for (id, name, enabled, expected) in [
        ("p", None, None, StatusCode::BAD_REQUEST),
        ("p", Some("   "), None, StatusCode::BAD_REQUEST),
        ("missing", None, Some(false), StatusCode::NOT_FOUND),
    ] {
        let response = update_peer(
            State(state.clone()),
            Path(id.into()),
            Json(UpdatePeer {
                name: name.map(str::to_string),
                enabled,
            }),
        )
        .await
        .into_response();
        assert_eq!(response.status(), expected);
        assert_no_reload(&mut rx).await;
    }
    let update = tokio::spawn(update_peer(
        State(state.clone()),
        Path("p".into()),
        Json(UpdatePeer {
            name: Some("Laptop".into()),
            enabled: Some(false),
        }),
    ));
    let command = rx.recv().await.unwrap();
    assert!(!update.is_finished());
    assert!(!state.management.store().peers().unwrap()[0].enabled);
    // Commit the second update before acknowledging the first.
    let second = tokio::spawn(update_peer(
        State(state.clone()),
        Path("p".into()),
        Json(UpdatePeer {
            name: None,
            enabled: Some(true),
        }),
    ));
    let second_command = rx.recv().await.unwrap();
    assert!(state.management.store().peers().unwrap()[0].enabled);
    command.respond(Ok(()));
    let (status, body) = response_text(update.await.unwrap().into_response()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Laptop") && body.contains("\"enabled\":false"));
    second_command.respond(Err(ReloadError::Rejected));
    let (status, body) = response_text(second.await.unwrap().into_response()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body.contains("activation_unconfirmed"));
    assert!(state.management.store().peers().unwrap()[0].enabled);
}
