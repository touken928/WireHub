use crate::{
    api::{
        activation_failure, auth, creation_error, delete_result, err, reserve_reload, uuid,
        AppState,
    },
    model::{Forward, NewForward},
};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};

fn build_forward(id: String, new: NewForward) -> Option<Forward> {
    if !matches!(new.protocol.as_str(), "tcp" | "udp")
        || new.target_port == 0
        || new.listen_port == Some(0)
    {
        return None;
    }
    Some(Forward {
        id,
        name: new.name,
        protocol: new.protocol,
        target_peer_id: new.target_peer_id,
        listen_port: new.listen_port.unwrap_or(new.target_port),
        target_port: new.target_port,
        allowed_group_ids: new.allowed_group_ids,
    })
}

#[utoipa::path(get, path = "/api/forwards", tag = "crate", responses((status = 200, body = [Forward])))]
pub async fn list_forwards(State(state): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    if !auth(&headers, &state) {
        return err(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    match state.store.forwards() {
        Ok(forwards) => Json(forwards).into_response(),
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "database error"),
    }
}

#[utoipa::path(post, path = "/api/forwards", tag = "crate", request_body = NewForward, responses((status = 201, body = Forward)))]
pub async fn create_forward(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(new): Json<NewForward>,
) -> impl IntoResponse {
    if !auth(&headers, &state) {
        return err(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let Some(mut forward) = build_forward(uuid(), new) else {
        return err(StatusCode::BAD_REQUEST, "invalid protocol or port");
    };
    let permit = match reserve_reload(&state).await {
        Ok(permit) => permit,
        Err(response) => return *response,
    };
    match state.store.create_forward(&mut forward) {
        Ok(()) => {
            if permit.send().wait().await.is_ok() {
                (StatusCode::CREATED, Json(forward)).into_response()
            } else {
                activation_failure(&state.store)
            }
        }
        Err(error) => creation_error(error, "forward conflict"),
    }
}

#[utoipa::path(delete, path = "/api/forwards/{id}", tag = "crate", responses((status = 204)))]
pub async fn delete_forward(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> impl IntoResponse {
    if !auth(&headers, &state) {
        return err(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let permit = match reserve_reload(&state).await {
        Ok(permit) => permit,
        Err(response) => return *response,
    };
    delete_result(
        state.store.remove_forward(&id),
        permit,
        &state.store,
        "forward not found",
    )
    .await
}

#[utoipa::path(put, path = "/api/forwards/{id}", tag = "crate", request_body = NewForward, responses((status = 200, body = Forward), (status = 428)))]
pub async fn update_forward(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(new): Json<NewForward>,
) -> impl IntoResponse {
    if !auth(&headers, &state) {
        return err(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let expected = match super::configuration::expected_revision(&headers) {
        Ok(revision) => revision,
        Err(error) => return error.into_response(),
    };
    let Some(mut forward) = build_forward(id, new) else {
        return err(StatusCode::BAD_REQUEST, "invalid protocol or port");
    };
    let permit = match reserve_reload(&state).await {
        Ok(permit) => permit,
        Err(response) => return *response,
    };
    match state.store.update_forward(&mut forward, expected) {
        Ok(revision) => {
            if permit.send_at(revision).wait_revision().await.is_ok() {
                Json(forward).into_response()
            } else {
                super::configuration::failure(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "activation_unconfirmed",
                    "Forward saved; runtime activation is unconfirmed. Reload before retrying.",
                    Some(revision),
                )
            }
        }
        Err(crate::storage::PolicyError::Database(error)) => {
            creation_error(error, "forward conflict")
        }
        Err(error) => super::configuration::policy_failure(error),
    }
}
