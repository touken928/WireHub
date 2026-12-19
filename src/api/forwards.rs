use super::{created, deleted, dto::NewForward, json, AppState};
use crate::management::{ForwardDraft, Resource};
use axum::{
    extract::{Path, State},
    http::HeaderMap,
    response::IntoResponse,
    Json,
};

impl From<NewForward> for ForwardDraft {
    fn from(input: NewForward) -> Self {
        Self {
            name: input.name,
            protocol: input.protocol,
            target_peer_id: input.target_peer_id,
            listen_port: input.listen_port,
            target_port: input.target_port,
            allowed_group_ids: input.allowed_group_ids,
        }
    }
}

#[utoipa::path(get, path = "/api/forwards", tag = "crate", responses((status = 200, body = [Forward])))]
pub(super) async fn list_forwards(State(state): State<AppState>) -> impl IntoResponse {
    json(state.management.forwards())
}

#[utoipa::path(post, path = "/api/forwards", tag = "crate", request_body = NewForward, responses((status = 201, body = Forward)))]
pub(super) async fn create_forward(
    State(state): State<AppState>,
    Json(new): Json<NewForward>,
) -> impl IntoResponse {
    created(state.management.create_forward(new.into()).await)
}

#[utoipa::path(delete, path = "/api/forwards/{id}", tag = "crate", responses((status = 204)))]
pub(super) async fn delete_forward(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    deleted(state.management.delete(Resource::Forward, &id).await)
}

#[utoipa::path(put, path = "/api/forwards/{id}", tag = "crate", request_body = NewForward, responses((status = 200, body = Forward), (status = 428)))]
pub(super) async fn update_forward(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(new): Json<NewForward>,
) -> impl IntoResponse {
    let expected = match super::configuration::expected_revision(&headers) {
        Ok(revision) => revision,
        Err(error) => return error.into_response(),
    };
    json(
        state
            .management
            .update_forward(id, expected, new.into())
            .await,
    )
}
