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

#[utoipa::path(get, path = "/api/config", responses((status = 200, body = Configuration), (status = 401), (status = 500, body = ErrorResponse)))]
pub(super) async fn get_config(State(state): State<AppState>) -> Response {
    match state.management.configuration() {
        Ok(config) => {
            let revision = config.revision;
            let mut response = Json(config).into_response();
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("no-store"),
            );
            response
                .headers_mut()
                .insert(header::ETAG, format!("\"{revision}\"").parse().unwrap());
            response
        }
        Err(error) => error.into_response(),
    }
}

#[utoipa::path(put, path = "/api/policy", request_body = PolicyRequest, responses((status = 200, body = PolicyResult), (status = 400, body = ErrorResponse), (status = 401), (status = 404, body = ErrorResponse), (status = 409, body = ErrorResponse), (status = 500, body = ErrorResponse), (status = 503, body = ErrorResponse)))]
pub(super) async fn put_policy(
    State(state): State<AppState>,
    Json(request): Json<PolicyRequest>,
) -> Response {
    match state
        .management
        .apply_policy(request.expected_revision, &request.changes)
        .await
    {
        Ok(active) => Json(PolicyResult {
            revision: active.revision,
            applied_revision: Some(active.applied_revision),
            groups: active.groups,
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

#[utoipa::path(get, path = "/api/status", responses((status = 200, body = RuntimeStatus), (status = 401), (status = 500, body = ErrorResponse)))]
pub(super) async fn get_status(State(state): State<AppState>) -> Response {
    let status = match state.management.status() {
        Ok(status) => status,
        Err(error) => return error.into_response(),
    };
    let mut response = Json(RuntimeStatus {
        ready: status.ready,
        persisted_revision: status.persisted_revision,
        applied_revision: status.applied_revision,
        last_activation_error: status.activation_failed.then(|| "snapshot_rejected".into()),
    })
    .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

pub(crate) enum RevisionPreconditionError {
    Missing,
    Invalid,
}

impl IntoResponse for RevisionPreconditionError {
    fn into_response(self) -> Response {
        match self {
            Self::Missing => failure(
                StatusCode::PRECONDITION_REQUIRED,
                "revision_required",
                "Read /api/config and supply its revision in If-Match.",
                None,
            ),
            Self::Invalid => failure(
                StatusCode::BAD_REQUEST,
                "invalid_revision",
                "If-Match must contain a quoted configuration revision.",
                None,
            ),
        }
    }
}

pub(crate) fn expected_revision(headers: &HeaderMap) -> Result<i64, RevisionPreconditionError> {
    let value = headers
        .get(header::IF_MATCH)
        .ok_or(RevisionPreconditionError::Missing)?;
    value
        .to_str()
        .ok()
        .and_then(|value| {
            value
                .strip_prefix('"')?
                .strip_suffix('"')?
                .parse::<i64>()
                .ok()
        })
        .filter(|revision| *revision >= 0)
        .ok_or(RevisionPreconditionError::Invalid)
}
