use super::{
    dto::{SettingsRequest, SetupRequest, SetupStatus},
    error::unconfirmed,
    json, AppState,
};
use crate::management::Error;
use axum::{extract::State, response::IntoResponse, Json};

/// Read initialization state and network settings
#[utoipa::path(get, path = "/api/settings", tag = "settings", responses((status = 200, description = "OK", body = SetupStatus)))]
pub(super) async fn get_setup(State(state): State<AppState>) -> impl IntoResponse {
    json(state.management.settings().map(|settings| SetupStatus {
        configured: settings.is_some(),
        settings,
    }))
}

/// Initialize the network once with an immutable subnet
#[utoipa::path(post, path = "/api/settings", tag = "settings", request_body = SetupRequest, responses((status = 201, description = "Created", body = NetworkSettings)))]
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
        result => super::created(result),
    }
}

/// Replace endpoint and keepalive without changing the subnet
#[utoipa::path(put, path = "/api/settings", tag = "settings", request_body = SettingsRequest, responses((status = 200, description = "OK", body = NetworkSettings)))]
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
