use super::configuration::IfMatch;
use super::{created, deleted, json, AppState};
use crate::{management::Resource, model::NewForward};
use axum::{
    extract::{Path, State},
    response::IntoResponse,
    Json,
};

/// List port forwards
#[utoipa::path(get, path = "/api/forwards", tag = "forwards", responses((status = 200, description = "OK", body = [Forward])))]
pub(super) async fn list_forwards(State(state): State<AppState>) -> impl IntoResponse {
    json(state.management.forwards())
}

/// Create a port forward
#[utoipa::path(post, path = "/api/forwards", tag = "forwards", request_body = NewForward, responses((status = 201, description = "Created", body = Forward)))]
pub(super) async fn create_forward(
    State(state): State<AppState>,
    Json(new): Json<NewForward>,
) -> impl IntoResponse {
    created(state.management.save_forward(new, None).await)
}

/// Delete a port forward
#[utoipa::path(delete, path = "/api/forwards/{id}", tag = "forwards", responses((status = 204, description = "Deleted")))]
pub(super) async fn delete_forward(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    deleted(state.management.delete(Resource::Forward, &id).await)
}

/// Replace a port forward at a known configuration revision
#[utoipa::path(put, path = "/api/forwards/{id}", params(IfMatch), tag = "forwards", request_body = NewForward, responses((status = 200, description = "OK", body = Forward)))]
pub(super) async fn update_forward(
    State(state): State<AppState>,
    IfMatch(expected): IfMatch,
    Path(id): Path<String>,
    Json(new): Json<NewForward>,
) -> impl IntoResponse {
    json(
        state
            .management
            .save_forward(new, Some((id, expected)))
            .await,
    )
}
