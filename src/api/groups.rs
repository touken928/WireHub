use super::{
    created, deleted,
    dto::{NewGroup, SetAcl},
    json, AppState,
};
use crate::management::Resource;
use axum::{
    extract::{Path, State},
    http::HeaderMap,
    response::IntoResponse,
    Json,
};

#[utoipa::path(get, path = "/api/groups", tag = "crate", responses((status = 200, body = [Group])))]
pub(super) async fn list_groups(State(state): State<AppState>) -> impl IntoResponse {
    json(state.management.groups())
}

#[utoipa::path(post, path = "/api/groups", tag = "crate", request_body = NewGroup, responses((status = 201, body = Group)))]
pub(super) async fn create_group(
    State(state): State<AppState>,
    Json(new): Json<NewGroup>,
) -> impl IntoResponse {
    created(state.management.create_group(&new.name).await)
}

#[utoipa::path(delete, path = "/api/groups/{id}", tag = "crate", responses((status = 204)))]
pub(super) async fn delete_group(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    deleted(state.management.delete(Resource::Group, &id).await)
}

#[utoipa::path(put, path = "/api/groups/{id}/acl", tag = "crate", request_body = SetAcl, responses((status = 200, body = Group)))]
pub(super) async fn set_acl(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(acl): Json<SetAcl>,
) -> impl IntoResponse {
    let expected = match super::configuration::expected_revision(&headers) {
        Ok(revision) => revision,
        Err(error) => return error.into_response(),
    };
    match state
        .management
        .set_acl(id, expected, acl.allowed_groups)
        .await
    {
        Ok((group, revision)) => {
            let mut response = Json(group).into_response();
            response.headers_mut().insert(
                axum::http::header::ETAG,
                format!("\"{}\"", revision).parse().unwrap(),
            );
            response
        }
        Err(error) => error.into_response(),
    }
}
