use super::*;

#[tokio::test]
async fn provisioning_uses_standard_wireguard_base64_without_persisting_private_key() {
    use base64::Engine;
    let store = Arc::new(Store::open(":memory:").unwrap());
    store.bind_test_identity();
    store
        .setup("192.168.44.0/24", "hub.example:51820", 25)
        .unwrap();
    store
        .add_group(&Group {
            id: "g".into(),
            name: "group".into(),
            allowed_groups: vec![],
        })
        .unwrap();
    let (kernel, mut reload_rx) = test_harness();
    tokio::spawn(async move {
        if let Some(command) = reload_rx.recv().await {
            command.respond(Ok(()));
        }
    });
    let state = AppState {
        token: Some("secret".into()),
        management: Management::new(store.clone(), kernel, "hub-public".into()),
    };
    let response = create_peer(
        State(state),
        Json(NewPeer {
            name: "client".into(),
            group_id: "g".into(),
        }),
    )
    .await
    .into_response();
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(
        response.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    #[derive(serde::Deserialize)]
    struct ProvisionBody {
        peer: Peer,
        config: String,
    }
    let provision: ProvisionBody = serde_json::from_slice(&body).unwrap();
    assert_eq!(provision.peer.ipv4, "192.168.44.2");
    assert!(provision.config.contains("Address = 192.168.44.2/32\n"));
    assert!(provision.config.contains("Endpoint = hub.example:51820\n"));
    assert!(provision.config.contains("AllowedIPs = 192.168.44.0/24\n"));
    assert!(provision.config.contains("PersistentKeepalive = 25\n"));
    assert_eq!(
        provision
            .config
            .lines()
            .filter(|line| line.starts_with("AllowedIPs = "))
            .count(),
        1
    );
    let psk = provision
        .config
        .lines()
        .find_map(|line| line.strip_prefix("PresharedKey = "))
        .unwrap();
    let saved = store.runtime_snapshot().unwrap().psks[&provision.peer.id];
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(psk)
            .unwrap(),
        saved.0
    );
    assert_ne!(saved.0, [0; 32]);
    let encoded_public = provision.peer.public_key.clone();
    let public_bytes = base64::engine::general_purpose::STANDARD
        .decode(&encoded_public)
        .unwrap();
    assert_eq!(public_bytes.len(), 32);
    let stored = store.peers().unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].public_key, encoded_public);
    let private_key = provision
        .config
        .lines()
        .find_map(|line| line.strip_prefix("PrivateKey = "))
        .unwrap();
    let private_bytes = base64::engine::general_purpose::STANDARD
        .decode(private_key)
        .unwrap();
    assert_eq!(private_bytes.len(), 32);
    assert!(!serde_json::to_string(&stored)
        .unwrap()
        .contains(private_key));
    assert!(!stored[0].public_key.contains(private_key));
}

#[tokio::test]
async fn failed_peer_activation_removes_peer_and_waits_for_cleanup_reload() {
    let (state, mut reload_rx) = test_state(true);
    state
        .management
        .store()
        .add_group(&Group {
            id: "g".into(),
            name: "group".into(),
            allowed_groups: vec![],
        })
        .unwrap();
    let worker = tokio::spawn(async move {
        let first = reload_rx.recv().await.unwrap();
        first.respond(Err(ReloadError::Rejected));
        let cleanup = reload_rx.recv().await.unwrap();
        cleanup.respond(Ok(()));
    });
    let response = create_peer(
        State(state.clone()),
        Json(NewPeer {
            name: "client".into(),
            group_id: "g".into(),
        }),
    )
    .await
    .into_response();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("peer removal and cleanup reload acknowledged"));
    assert!(state.management.store().peers().unwrap().is_empty());
    worker.await.unwrap();
}

#[tokio::test]
async fn http_disconnect_during_peer_activation_cleans_up_and_allows_retry() {
    use tokio::io::AsyncWriteExt;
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
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = router(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
    let body = r#"{"name":"disconnected","group_id":"g"}"#;
    let request=format!("POST /api/peers HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",body.len(),body);
    client.write_all(request.as_bytes()).await.unwrap();
    let _command = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        state
            .management
            .store()
            .runtime_snapshot()
            .unwrap()
            .peers
            .len(),
        1
    );
    assert!(
        state.management.store().peers().unwrap().is_empty(),
        "pending provision is hidden from inventory"
    );
    drop(client);
    let cleanup = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(state
        .management
        .store()
        .runtime_snapshot()
        .unwrap()
        .peers
        .is_empty());
    cleanup.respond(Ok(()));
    let worker = tokio::spawn(async move {
        rx.recv().await.unwrap().respond(Ok(()));
    });
    let response = create_peer(
        State(state.clone()),
        Json(NewPeer {
            name: "disconnected".into(),
            group_id: "g".into(),
        }),
    )
    .await
    .into_response();
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(
        state.management.store().peers().unwrap()[0].ipv4,
        "10.88.0.2"
    );
    worker.await.unwrap();
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn cancelled_provision_retries_cleanup_after_reload_queue_timeout() {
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

    let request = tokio::spawn(create_peer(
        State(state.clone()),
        Json(NewPeer {
            name: "retry-me".into(),
            group_id: "g".into(),
        }),
    ));
    let _activation = rx.recv().await.unwrap();
    let runtime_peer = state.management.store().runtime_snapshot().unwrap().peers[0].clone();

    // Fill the bounded command queue so the dropped guard's first reservation
    // times out, then make room for its retry.
    state.management.kernel().fill_reload_queue();
    request.abort();
    let _ = request.await;
    tokio::time::sleep(Duration::from_secs(3) + Duration::from_millis(100)).await;
    for _ in 0..16 {
        rx.recv().await.unwrap().respond(Ok(()));
    }
    let cleanup = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("cleanup retry should reserve a reload")
        .unwrap();
    assert!(state
        .management
        .store()
        .runtime_snapshot()
        .unwrap()
        .peers
        .is_empty());
    assert!(state.management.store().peers().unwrap().is_empty());
    cleanup.respond(Ok(()));

    let retry = tokio::spawn(create_peer(
        State(state.clone()),
        Json(NewPeer {
            name: "retry-me".into(),
            group_id: "g".into(),
        }),
    ));
    rx.recv().await.unwrap().respond(Ok(()));
    let response = retry.await.unwrap().into_response();
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let provision: RetryProvisionBody = serde_json::from_slice(&body).unwrap();
    assert_eq!(provision.peer.ipv4, runtime_peer.ipv4);
    assert_eq!(provision.peer.name, runtime_peer.name);

    state
        .management
        .store()
        .remove_peer(&provision.peer.id)
        .unwrap();
    assert_eq!(state.management.store().remove_group("g").unwrap().0, 1);
}

#[tokio::test]
async fn concurrent_peer_deletion_during_activation_never_returns_unusable_config() {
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
    let task = tokio::spawn(create_peer(
        State(state.clone()),
        Json(NewPeer {
            name: "deleted".into(),
            group_id: "g".into(),
        }),
    ));
    let command = rx.recv().await.unwrap();
    let id = state.management.store().runtime_snapshot().unwrap().peers[0]
        .id
        .clone();
    state.management.store().remove_peer(&id).unwrap();
    command.respond(Ok(()));
    let cleanup = rx.recv().await.unwrap();
    cleanup.respond(Ok(()));
    let response = task.await.unwrap().into_response();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&body).contains("PrivateKey"));
    assert!(state
        .management
        .store()
        .runtime_snapshot()
        .unwrap()
        .peers
        .is_empty());
}
