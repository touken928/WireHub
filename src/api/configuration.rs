use super::{
    dto::{PolicyRequest, PolicyResult},
    error::failure,
    AppState,
};
use crate::management::Error;
use axum::{
    extract::State,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};

/// Read a consistent configuration snapshot and its revision
#[utoipa::path(get, path = "/api/config", tag = "configuration", responses((status = 200, description = "OK", body = Configuration, headers(("ETag" = String, description = "Quoted configuration revision for If-Match.")))))]
pub(super) async fn get_config(State(state): State<AppState>) -> Response {
    let config = match state.management.configuration() {
        Ok(config) => config,
        Err(error) => return error.into_response(),
    };
    (
        [(header::ETAG, format!("\"{}\"", config.revision))],
        Json(config),
    )
        .into_response()
}

/// Replace ACLs for one or more source groups atomically
#[utoipa::path(patch, path = "/api/policy", tag = "configuration", params(IfMatch), request_body = PolicyRequest, responses((status = 200, description = "OK", body = PolicyResult)))]
pub(super) async fn patch_policy(
    State(state): State<AppState>,
    IfMatch(expected): IfMatch,
    Json(request): Json<PolicyRequest>,
) -> Response {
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
    super::json(state.management.status())
}

#[derive(utoipa::IntoParams)]
#[into_params(names("If-Match"), parameter_in = Header)]
pub(super) struct IfMatch(
    /// Single ETag from GET /api/config.
    #[param(value_type = String, pattern = "^\"(0|[1-9][0-9]*)\"$", example = "\"12\"")]
    pub(super) i64,
);

#[axum::async_trait]
impl axum::extract::FromRequestParts<AppState> for IfMatch {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _: &AppState,
    ) -> Result<Self, Response> {
        let invalid = || {
            super::err(
                StatusCode::BAD_REQUEST,
                "If-Match must contain one quoted configuration revision.",
            )
        };
        let mut values = parts.headers.get_all(header::IF_MATCH).iter();
        let value = values
            .next()
            .and_then(|v| v.to_str().ok())
            .ok_or_else(invalid)?;
        let digits = value
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .ok_or_else(invalid)?;
        let revision = digits.parse::<i64>().map_err(|_| invalid())?;
        if values.next().is_some() || revision < 0 || digits != revision.to_string() {
            return Err(invalid());
        }
        Ok(Self(revision))
    }
}
