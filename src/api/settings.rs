use super::{
    dto::{SettingsRequest, SetupRequest, SetupStatus},
    error::unconfirmed,
    json, AppState,
};
use crate::management::Error;
use axum::{extract::State, response::IntoResponse, Json};

#[utoipa::path(get, path = "/api/setup", tag = "crate", responses((status = 200, body = SetupStatus), (status = 401)))]
pub(super) async fn get_setup(State(state): State<AppState>) -> impl IntoResponse {
    json(state.management.settings().map(|settings| SetupStatus {
        configured: settings.is_some(),
        settings,
    }))
}

#[utoipa::path(post, path = "/api/setup", tag = "crate", request_body = SetupRequest, responses((status = 200, body = NetworkSettings), (status = 400), (status = 409), (status = 401)))]
pub(super) async fn post_setup(
    State(state): State<AppState>,
    Json(request): Json<SetupRequest>,
) -> impl IntoResponse {
    const SAVED: &str = "settings saved, but runtime activation was not acknowledged; inspect runtime status before provisioning";
    match state
        .management
        .setup(
            &request.subnet,
            &request.endpoint,
            request.persistent_keepalive,
        )
        .await
    {
        Err(Error::Unconfirmed(revision)) => unconfirmed(revision, SAVED),
        result => json(result),
    }
}

#[utoipa::path(put, path = "/api/settings", tag = "crate", request_body = SettingsRequest, responses((status = 200, body = NetworkSettings), (status = 400), (status = 409), (status = 401)))]
pub(super) async fn put_settings(
    State(state): State<AppState>,
    Json(request): Json<SettingsRequest>,
) -> impl IntoResponse {
    json(
        state
            .management
            .update_settings(&request.endpoint, request.persistent_keepalive)
            .await,
    )
}
