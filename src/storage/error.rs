#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("resource not found")]
    Missing,
    #[error("configuration changed; reload before saving")]
    Conflict { revision: i64 },
    #[error("group not found")]
    MissingGroup,
    #[error("forward not found")]
    MissingForward,
    #[error("{0}")]
    Invalid(String),
    #[error("database error")]
    Database(#[source] rusqlite::Error),
    #[error("resource constraint violation")]
    Constraint,
    #[error("invalid group reference")]
    InvalidGroup,
    #[error("invalid target peer reference")]
    InvalidTarget,
    #[error("name must not be empty")]
    EmptyName,
    #[error("network setup is required")]
    SetupRequired,
    #[error("hub identity is required before network setup")]
    IdentityRequired,
    #[error("network setup has already been completed")]
    AlreadyConfigured,
    #[error("invalid network settings")]
    InvalidSettings,
}

impl From<rusqlite::Error> for WriteError {
    fn from(error: rusqlite::Error) -> Self {
        if error.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) {
            Self::Constraint
        } else {
            Self::Database(error)
        }
    }
}

pub type WriteResult<T> = Result<T, WriteError>;
