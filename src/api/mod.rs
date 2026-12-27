//! HTTP routing, authentication and response handling.
use crate::management::{Error, Management};
use axum::{
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use dto::Status;
use error::err;
pub use openapi::openapi;

mod configuration;
mod dto;
mod error;
mod forwards;
mod groups;
mod openapi;
mod peers;
mod settings;
mod static_assets;

use configuration::{get_config, get_status, put_policy};
use forwards::{create_forward, delete_forward, list_forwards, update_forward};
use groups::{create_group, delete_group, list_groups, set_acl};
use peers::{create_peer, delete_peer, list_peers, move_peer, update_peer};
use settings::{get_setup, post_setup, put_settings};

#[derive(Clone)]
pub struct AppState {
    pub management: Management,
    pub token: Option<String>,
}

fn auth(headers: &HeaderMap, state: &AppState) -> bool {
    state
        .token
        .as_ref()
        .filter(|token| !token.trim().is_empty())
        .is_some_and(|token| {
            headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                .is_some_and(|candidate| candidate == token)
        })
}

// Authenticate before any handler or extractor runs, including for unknown API paths.
async fn api_contract(
    axum::extract::State(state): axum::extract::State<AppState>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let path = request.uri().path();
    let api = path == "/api" || path.starts_with("/api/");
    if api && !matches!(path, "/api/health" | "/api/ready") && !auth(request.headers(), &state) {
        return err(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let mut response = next.run(request).await;
    if api {
        let status = response.status();
        let json = response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|value| value.as_bytes().starts_with(b"application/json"));
        if (status.is_client_error() || status.is_server_error()) && !json {
            // Extractor/routing errors use the same contract without reflecting
            // untrusted JSON values or request credentials into the response.
            response = err(
                status,
                status.canonical_reason().unwrap_or("invalid request"),
            );
        }
        return no_store(response);
    }
    response
}

fn no_store(value: impl IntoResponse) -> Response {
    let mut response = value.into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

#[utoipa::path(get, path = "/api/health", tag = "crate", responses((status = 200, body = Status)))]
async fn health() -> axum::Json<Status> {
    axum::Json(Status { ok: true })
}

#[utoipa::path(get, path = "/api/ready", tag = "crate", responses((status = 200, body = Status), (status = 503, body = Status)))]
async fn ready(axum::extract::State(state): axum::extract::State<AppState>) -> impl IntoResponse {
    let ok = state.management.is_ready();
    let status = if ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (status, Json(Status { ok }))
}

pub fn router(state: AppState) -> axum::Router {
    use axum::{
        routing::{delete, get, put},
        Router,
    };
    Router::new()
        .route("/api/health", get(health))
        .route("/api/ready", get(ready))
        .route("/api/config", get(get_config))
        .route("/api/status", get(get_status))
        .route("/api/policy", put(put_policy))
        .route("/api/setup", get(get_setup).post(post_setup))
        .route("/api/settings", put(put_settings))
        .route("/api/groups", get(list_groups).post(create_group))
        .route("/api/groups/:id", delete(delete_group))
        .route("/api/groups/:id/acl", put(set_acl))
        .route("/api/peers", get(list_peers).post(create_peer))
        .route("/api/peers/:id", delete(delete_peer).put(update_peer))
        .route("/api/peers/:id/group", put(move_peer))
        .route("/api/forwards", get(list_forwards).post(create_forward))
        .route(
            "/api/forwards/:id",
            delete(delete_forward).put(update_forward),
        )
        .fallback(static_assets::handler)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            api_contract,
        ))
        .with_state(state)
}

fn json<T: serde::Serialize>(result: Result<T, Error>) -> Response {
    result.map(Json).into_response()
}

fn created<T: serde::Serialize>(result: Result<T, Error>) -> Response {
    result
        .map(|value| (StatusCode::CREATED, Json(value)))
        .into_response()
}

fn deleted(result: Result<(), Error>) -> Response {
    result.map(|()| StatusCode::NO_CONTENT).into_response()
}

#[cfg(test)]
mod tests;
