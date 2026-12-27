mod access;
mod admission;
mod inventory;
mod policy;
mod provisioning;

use super::{dto::*, *};
use crate::model::*;
use crate::{
    kernel::{test_harness, ReloadError, TestReceiver},
    storage::Store,
};
use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use std::sync::Arc;
use std::time::Duration;

#[derive(serde::Deserialize)]
struct RetryProvisionBody {
    peer: Peer,
}

fn test_state(configured: bool) -> (AppState, TestReceiver) {
    let store = Arc::new(Store::open(":memory:").unwrap());
    store.bind_test_identity();
    if configured {
        store
            .setup("10.88.0.0/24", "hub.example:51820", 25)
            .unwrap();
    }
    let (kernel, reload_rx) = test_harness();
    let state = AppState {
        token: Some("secret".into()),
        management: Management::new(store, kernel, String::new()),
    };
    (state, reload_rx)
}
fn if_match(revision: i64) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::IF_MATCH, format!("\"{revision}\"").parse().unwrap());
    headers
}

async fn change_acl(
    state: State<AppState>,
    group_id: &str,
    allowed_groups: Vec<String>,
) -> impl IntoResponse {
    let revision = state.0.management.store().revision().unwrap();
    patch_policy(
        state,
        if_match(revision),
        Json(PolicyRequest {
            changes: vec![PolicyChange {
                group_id: group_id.into(),
                allowed_groups,
            }],
        }),
    )
    .await
}

async fn response_text(response: axum::response::Response) -> (StatusCode, String) {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}
fn add_groups(state: &AppState, ids: &[&str]) {
    for &id in ids {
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
}
async fn assert_no_reload(rx: &mut TestReceiver) {
    assert!(
        tokio::time::timeout(Duration::from_millis(10), rx.recv())
            .await
            .is_err(),
        "validation failure queued reload"
    );
}
async fn drain_filled_queue(rx: &mut TestReceiver) {
    for _ in 0..16 {
        assert!(rx.recv().await.is_some());
    }
    assert_no_reload(rx).await;
}
