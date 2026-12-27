use super::*;

fn policy_fixture() -> (AppState, TestReceiver) {
    let (state, rx) = test_state(true);
    add_groups(&state, &["a", "b"]);
    (state, rx)
}
fn batch_request() -> PolicyRequest {
    PolicyRequest {
        changes: vec![
            PolicyChange {
                group_id: "a".into(),
                allowed_groups: vec!["b".into()],
            },
            PolicyChange {
                group_id: "b".into(),
                allowed_groups: vec!["a".into()],
            },
        ],
    }
}

#[tokio::test]
async fn batch_policy_returns_one_revision_after_one_activation() {
    let (state, mut rx) = policy_fixture();
    let before = state.management.store().revision().unwrap();
    let task = tokio::spawn(patch_policy(
        State(state.clone()),
        if_match(before),
        Json(batch_request()),
    ));
    let command = rx.recv().await.unwrap();
    assert_eq!(state.management.store().revision().unwrap(), before + 1);
    command.respond(Ok(()));
    let (status, body) = response_text(task.await.unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    let result: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(result["revision"], before + 1);
    assert_eq!(result["applied_revision"], before + 1);
    assert_no_reload(&mut rx).await;
}

#[tokio::test]
async fn batch_policy_conflicts_and_invalid_references_never_queue_activation() {
    let (state, mut rx) = policy_fixture();
    let revision = state.management.store().revision().unwrap();
    let (status, body) = response_text(
        patch_policy(
            State(state.clone()),
            if_match(revision - 1),
            Json(batch_request()),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(body.contains("revision_conflict"));
    let mut request = batch_request();
    request.changes[1].allowed_groups = vec!["missing".into()];
    let (status, _) =
        response_text(patch_policy(State(state.clone()), if_match(revision), Json(request)).await)
            .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(state.management.store().revision().unwrap(), revision);
    assert!(state
        .management
        .store()
        .group("a")
        .unwrap()
        .unwrap()
        .allowed_groups
        .is_empty());
    assert_no_reload(&mut rx).await;
}

#[tokio::test]
async fn batch_activation_failure_reports_committed_revision() {
    let (state, mut rx) = policy_fixture();
    let before = state.management.store().revision().unwrap();
    let task = tokio::spawn(patch_policy(
        State(state.clone()),
        if_match(before),
        Json(batch_request()),
    ));
    rx.recv().await.unwrap().respond(Err(ReloadError::Rejected));
    let (status, body) = response_text(task.await.unwrap()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let result: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(result["code"], "activation_unconfirmed");
    assert_eq!(result["persisted_revision"], before + 1);
    assert_eq!(
        state
            .management
            .store()
            .group("a")
            .unwrap()
            .unwrap()
            .allowed_groups,
        vec!["b"]
    );
}

#[tokio::test]
async fn cancelled_batch_keeps_committed_activation_command() {
    let (state, mut rx) = policy_fixture();
    let before = state.management.store().revision().unwrap();
    let task = tokio::spawn(patch_policy(
        State(state.clone()),
        if_match(before),
        Json(batch_request()),
    ));
    let command = rx.recv().await.unwrap();
    task.abort();
    let _ = task.await;
    assert_eq!(state.management.store().revision().unwrap(), before + 1);
    assert_eq!(
        state
            .management
            .store()
            .group("a")
            .unwrap()
            .unwrap()
            .allowed_groups,
        vec!["b"]
    );
    command.respond(Ok(()));
    assert_no_reload(&mut rx).await;
}

#[tokio::test]
async fn configuration_and_runtime_status_are_noncacheable() {
    let (state, _) = policy_fixture();
    let response = get_config(State(state.clone())).await;
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let (_, body) = response_text(response).await;
    let config: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        config["revision"],
        state.management.store().revision().unwrap()
    );
    assert_eq!(config["groups"].as_array().unwrap().len(), 2);
    let response = get_status(State(state)).await;
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let (_, body) = response_text(response).await;
    let status: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(status["ready"], false);
    assert!(status["applied_revision"].is_null());
}

#[tokio::test]
async fn full_queue_rejects_batch_before_any_database_change() {
    let (state, mut rx) = policy_fixture();
    let revision = state.management.store().revision().unwrap();
    state.management.kernel().fill_reload_queue();
    let response = patch_policy(
        State(state.clone()),
        if_match(revision),
        Json(batch_request()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(state.management.store().revision().unwrap(), revision);
    assert!(state
        .management
        .store()
        .groups()
        .unwrap()
        .iter()
        .all(|g| g.allowed_groups.is_empty()));
    drain_filled_queue(&mut rx).await;
}

#[tokio::test]
async fn policy_requires_one_canonical_revision_before_writing() {
    let (state, mut rx) = policy_fixture();
    let revision = state.management.store().revision().unwrap();
    for value in [
        None,
        Some("1"),
        Some("\"-1\""),
        Some("\"01\""),
        Some("*"),
        Some("W/\"1\""),
        Some("\"+1\""),
    ] {
        let mut headers = HeaderMap::new();
        if let Some(value) = value {
            headers.insert(header::IF_MATCH, value.parse().unwrap());
        }
        let response = patch_policy(State(state.clone()), headers, Json(batch_request())).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    let mut duplicate = if_match(revision);
    duplicate.append(header::IF_MATCH, "\"0\"".parse().unwrap());
    assert_eq!(
        patch_policy(State(state.clone()), duplicate, Json(batch_request()))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(state.management.store().revision().unwrap(), revision);
    assert_no_reload(&mut rx).await;
}
