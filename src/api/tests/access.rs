use super::*;

#[test]
fn authentication_fails_closed_for_missing_or_empty_token() {
    let (kernel, _) = test_harness();
    let state = AppState {
        token: None,
        management: Management::new(
            Arc::new(Store::open(":memory:").unwrap()),
            kernel,
            String::new(),
        ),
    };
    assert!(!auth(&HeaderMap::new(), &state));
    let state = AppState {
        token: Some(String::new()),
        ..state
    };
    assert!(!auth(&HeaderMap::new(), &state));
}

#[test]
fn authentication_requires_exact_bearer_token() {
    let (kernel, _) = test_harness();
    let state = AppState {
        token: Some("secret".into()),
        management: Management::new(
            Arc::new(Store::open(":memory:").unwrap()),
            kernel,
            String::new(),
        ),
    };
    assert!(!auth(&HeaderMap::new(), &state));
    let mut headers = HeaderMap::new();
    headers.insert("authorization", "Bearer secret".parse().unwrap());
    assert!(auth(&headers, &state));
}

#[tokio::test]
async fn readiness_is_separate_from_compatible_liveness_health() {
    let store = Arc::new(Store::open(":memory:").unwrap());
    store.bind_test_identity();
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (kernel, handle) = crate::kernel::Kernel::initialize(socket, [0; 32], || {
        Ok::<_, ()>(crate::model::NetworkSnapshot {
            psks: Default::default(),
            revision: 0,
            settings: None,
            groups: vec![],
            peers: vec![],
            forwards: vec![],
        })
    })
    .await
    .unwrap();
    let state = AppState {
        token: Some("secret".into()),
        management: Management::new(store, handle, String::new()),
    };
    let (status, body) = response_text(health().await.into_response()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("\"ok\":true"));
    let (status, _) = response_text(ready(State(state.clone())).await.into_response()).await;
    assert_eq!(status, StatusCode::OK);
    drop(kernel);
    let (status, _) = response_text(ready(State(state)).await.into_response()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn protected_routes_reject_unauthenticated_requests_before_extraction() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (state, mut rx) = test_state(true);
    let revision = state.management.store().revision().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = router(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let doc: serde_json::Value = serde_json::from_str(&openapi()).unwrap();
    for (path, ops) in doc["paths"].as_object().unwrap() {
        if matches!(path.as_str(), "/api/health" | "/api/ready") {
            continue;
        }
        let path = path.replace("{id}", "p");
        for method in ops.as_object().unwrap().keys() {
            let method = method.to_ascii_uppercase();
            let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
            let req=format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
            client.write_all(req.as_bytes()).await.unwrap();
            let mut response = String::new();
            tokio::time::timeout(Duration::from_secs(2), client.read_to_string(&mut response))
                .await
                .unwrap()
                .unwrap();
            assert!(response.starts_with("HTTP/1.1 401 "), "{method} {path}");
            let (_, body) = response.split_once("\r\n\r\n").unwrap();
            let error: serde_json::Value = serde_json::from_str(body).unwrap();
            assert_eq!(error["code"], "unauthorized");
        }
    }
    server.abort();
    assert_eq!(state.management.store().revision().unwrap(), revision);
    assert_no_reload(&mut rx).await;
}
