use super::*;

#[test]
fn authentication_rejects_blank_tokens() {
    let (mut state, _) = test_state(false);
    for token in ["", " "] {
        state.token = token.into();
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
        assert!(!auth(&headers, &state));
    }
}

#[test]
fn authentication_requires_exact_bearer_token() {
    let (state, _) = test_state(false);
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
        token: "secret".into(),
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
async fn documented_routes_enforce_auth_before_extraction_and_disable_caching() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (state, mut rx) = test_state(true);
    let revision = state.management.store().revision().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = router(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let doc: serde_json::Value = serde_json::from_str(&openapi()).unwrap();
    for (path, ops) in doc["paths"].as_object().unwrap() {
        let public = matches!(path.as_str(), "/api/health" | "/api/ready");
        let path = path.replace("{id}", "p");
        for (method, operation) in ops.as_object().unwrap() {
            assert_eq!(operation["security"].is_null(), public);
            let method = method.to_ascii_uppercase();
            for authenticated in [false, true] {
                let auth = if authenticated {
                    "Authorization: Bearer secret\r\n"
                } else {
                    ""
                };
                let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
                let req = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\n{auth}Connection: close\r\nContent-Length: 0\r\n\r\n");
                client.write_all(req.as_bytes()).await.unwrap();
                let mut response = String::new();
                tokio::time::timeout(Duration::from_secs(2), client.read_to_string(&mut response))
                    .await
                    .unwrap()
                    .unwrap();
                let (headers, body) = response.split_once("\r\n\r\n").unwrap();
                assert!(headers
                    .lines()
                    .any(|line| line.eq_ignore_ascii_case("cache-control: no-store")));
                let status = headers.split_whitespace().nth(1).unwrap();
                assert!(
                    operation["responses"].get(status).is_some(),
                    "{method} {path}: {status}"
                );
                if !public && !authenticated {
                    assert_eq!(status, "401");
                    let error: serde_json::Value = serde_json::from_str(body).unwrap();
                    assert_eq!(error["code"], "unauthorized");
                } else {
                    assert_ne!(status, "401");
                    if method != "DELETE" {
                        assert_ne!(status, "404", "{method} {path}");
                    }
                }
            }
        }
    }
    server.abort();
    assert_eq!(state.management.store().revision().unwrap(), revision);
    assert_no_reload(&mut rx).await;
}
