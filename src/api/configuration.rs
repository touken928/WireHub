use super::{
    dto::{PolicyRequest, PolicyResult, RuntimeStatus},
    error::failure,
    AppState,
};
use crate::management::Error;
use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};

/// Read a consistent configuration snapshot and its revision
#[utoipa::path(get, path = "/api/config", tag = "configuration", responses((status = 200, description = "OK", body = Configuration)))]
pub(super) async fn get_config(State(state): State<AppState>) -> Response {
    let config = match state.management.configuration() {
        Ok(config) => config,
        Err(error) => return error.into_response(),
    };
    super::no_store((
        [(header::ETAG, format!("\"{}\"", config.revision))],
        Json(config),
    ))
}

/// Replace ACLs for one or more source groups atomically
#[utoipa::path(patch, path = "/api/policy", tag = "configuration", request_body = PolicyRequest, responses((status = 200, description = "OK", body = PolicyResult)))]
pub(super) async fn patch_policy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<PolicyRequest>,
) -> Response {
    let Some(expected) = expected_revision(&headers) else {
        return invalid_revision();
    };
    match state
        .management
        .apply_policy(expected, &request.changes)
        .await
    {
        Ok(active) => Json(PolicyResult {
            revision: active.persisted_revision,
            applied_revision: active.applied_revision,
            groups: active.value,
        })
        .into_response(),
        Err(Error::Unavailable) => failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "runtime_unavailable",
            "Runtime is unavailable; configuration was not changed.",
            None,
        ),
        Err(error) => error.into_response(),
    }
}

/// Read persisted and active revisions and runtime readiness
#[utoipa::path(get, path = "/api/status", tag = "configuration", responses((status = 200, description = "OK", body = RuntimeStatus)))]
pub(super) async fn get_status(State(state): State<AppState>) -> Response {
    let status = match state.management.status() {
        Ok(status) => status,
        Err(error) => return error.into_response(),
    };
    super::no_store(Json(RuntimeStatus {
        ready: status.ready,
        persisted_revision: status.persisted_revision,
        applied_revision: status.applied_revision,
        last_activation_error: status.activation_failed.then(|| "snapshot_rejected".into()),
    }))
}

pub(super) fn expected_revision(headers: &HeaderMap) -> Option<i64> {
    let mut values = headers.get_all(header::IF_MATCH).iter();
    let value = values.next()?.to_str().ok()?;
    let digits = value.strip_prefix('"')?.strip_suffix('"')?;
    let revision = digits.parse::<i64>().ok()?;
    (values.next().is_none() && revision >= 0 && digits == revision.to_string()).then_some(revision)
}

pub(super) fn invalid_revision() -> Response {
    super::err(
        StatusCode::BAD_REQUEST,
        "If-Match must contain one quoted configuration revision.",
    )
}
