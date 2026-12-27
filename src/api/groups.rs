use super::{created, deleted, dto::NewGroup, json, AppState};
use crate::management::Resource;
use axum::{
    extract::{Path, State},
    response::IntoResponse,
    Json,
};

/// List groups with their access rules
#[utoipa::path(get, path = "/api/groups", tag = "groups", responses((status = 200, description = "OK", body = [Group])))]
pub(super) async fn list_groups(State(state): State<AppState>) -> impl IntoResponse {
    json(state.management.groups())
}

/// Create a group with an empty access list
#[utoipa::path(post, path = "/api/groups", tag = "groups", request_body = NewGroup, responses((status = 201, description = "Created", body = Group)))]
pub(super) async fn create_group(
    State(state): State<AppState>,
    Json(new): Json<NewGroup>,
) -> impl IntoResponse {
    created(state.management.create_group(&new.name).await)
}

/// Delete a group without member peers
#[utoipa::path(delete, path = "/api/groups/{id}", tag = "groups", responses((status = 204, description = "Deleted")))]
pub(super) async fn delete_group(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    deleted(state.management.delete(Resource::Group, &id).await)
}
