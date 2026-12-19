use super::dto::ErrorResponse;
use crate::management::{Error, Resource};
use axum::{
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
pub(crate) fn failure(
    status: StatusCode,
    code: &str,
    message: &str,
    revision: Option<i64>,
) -> Response {
    let mut response = (
        status,
        Json(ErrorResponse {
            code: code.into(),
            message: message.into(),
            persisted_revision: revision,
        }),
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    response
}

pub(super) fn err(status: StatusCode, message: &str) -> Response {
    let code = match status {
        StatusCode::UNAUTHORIZED => "unauthorized",
        StatusCode::NOT_FOUND => "not_found",
        StatusCode::CONFLICT => "conflict",
        StatusCode::SERVICE_UNAVAILABLE => "runtime_unavailable",
        StatusCode::INTERNAL_SERVER_ERROR => "internal_error",
        StatusCode::PAYLOAD_TOO_LARGE => "payload_too_large",
        StatusCode::UNSUPPORTED_MEDIA_TYPE => "unsupported_media_type",
        _ => "invalid_request",
    };
    failure(status, code, message, None)
}

pub(super) fn unconfirmed(revision: i64, message: &str) -> Response {
    failure(
        StatusCode::SERVICE_UNAVAILABLE,
        "activation_unconfirmed",
        message,
        Some(revision),
    )
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        use crate::storage::WriteError as W;
        use Error::*;
        use StatusCode as S;

        const SAVED: &str = "Configuration saved; runtime activation is unconfirmed. Check runtime status before retrying.";
        match self {
            Write(W::Conflict { revision }) => failure(
                S::CONFLICT,
                "revision_conflict",
                "Configuration changed. Reload and review before saving.",
                Some(revision),
            ),
            Write(W::MissingForward) => {
                failure(S::NOT_FOUND, "forward_not_found", "forward not found", None)
            }
            Write(W::MissingGroup) => {
                failure(S::NOT_FOUND, "group_not_found", "group not found", None)
            }
            Write(W::Invalid(message)) => failure(S::BAD_REQUEST, "invalid_policy", &message, None),
            Write(W::InvalidGroup | W::InvalidTarget) => failure(
                S::BAD_REQUEST,
                "invalid_reference",
                "invalid reference",
                None,
            ),
            Write(W::SetupRequired) => {
                failure(S::CONFLICT, "setup_required", "setup required", None)
            }
            Write(W::AlreadyConfigured) => failure(
                S::CONFLICT,
                "already_configured",
                "setup already completed",
                None,
            ),
            Write(W::IdentityRequired) => err(S::CONFLICT, "hub identity required"),
            Write(W::EmptyName) => err(S::BAD_REQUEST, "name must not be empty"),
            Write(W::InvalidSettings) => err(S::BAD_REQUEST, "invalid settings"),
            Database | Write(W::Database(_) | W::Constraint | W::Missing) => failure(
                S::INTERNAL_SERVER_ERROR,
                "database_error",
                "database error",
                None,
            ),
            Missing(resource) => err(
                S::NOT_FOUND,
                match resource {
                    Resource::Peer => "peer not found",
                    Resource::Group => "group not found",
                    Resource::Forward => "forward not found",
                },
            ),
            Conflict(resource) => err(
                S::CONFLICT,
                match resource {
                    Resource::Peer => "peer conflict",
                    Resource::Group => "group conflict",
                    Resource::Forward => "forward conflict",
                },
            ),
            InUse => failure(S::CONFLICT, "resource_in_use", "resource is in use", None),
            InvalidForward => err(S::BAD_REQUEST, "invalid protocol or port"),
            EmptyUpdate => err(S::BAD_REQUEST, "name or enabled is required"),
            Exhausted => failure(
                S::CONFLICT,
                "address_pool_exhausted",
                "address pool exhausted",
                None,
            ),
            Unavailable => err(S::SERVICE_UNAVAILABLE, "runtime reload failed"),
            Unconfirmed(revision) => unconfirmed(revision, SAVED),
            ProvisionFailed { cleaned } => {
                let message = if cleaned {
                    "runtime reload failed; peer removal and cleanup reload acknowledged"
                } else {
                    "runtime reload failed; provisioning state is uncertain; inspect peer inventory before retrying"
                };
                err(S::SERVICE_UNAVAILABLE, message)
            }
            FinalizationFailed => err(
                S::SERVICE_UNAVAILABLE,
                "peer provisioning could not be finalized",
            ),
        }
    }
}
