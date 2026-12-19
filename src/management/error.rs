use super::{ChangeError, WriteError};

#[derive(Debug)]
pub enum Error {
    RevisionConflict(i64),
    MissingGroup,
    MissingForward,
    InvalidPolicy(String),
    InvalidReference,
    EmptyName,
    SetupRequired,
    IdentityRequired,
    AlreadyConfigured,
    InvalidSettings,
    Database,
    Missing(Resource),
    InUse,
    Conflict(Resource),
    InvalidForward,
    EmptyUpdate,
    Exhausted,
    Unavailable,
    Unconfirmed(i64),
    ProvisionFailed { cleaned: bool },
    FinalizationFailed,
}

#[derive(Debug, Clone, Copy)]
pub enum Resource {
    Peer,
    Group,
    Forward,
}

impl Error {
    pub(super) fn resource(error: WriteError, resource: Resource) -> Self {
        match error {
            WriteError::Constraint => Self::Conflict(resource),
            WriteError::Missing => Self::Missing(resource),
            other => other.into(),
        }
    }
}

impl From<WriteError> for Error {
    fn from(error: WriteError) -> Self {
        match error {
            WriteError::Conflict { revision } => Self::RevisionConflict(revision),
            WriteError::MissingGroup => Self::MissingGroup,
            WriteError::MissingForward => Self::MissingForward,
            WriteError::Invalid(reason) => Self::InvalidPolicy(reason),
            WriteError::InvalidGroup | WriteError::InvalidTarget => Self::InvalidReference,
            WriteError::SetupRequired => Self::SetupRequired,
            WriteError::IdentityRequired => Self::IdentityRequired,
            WriteError::AlreadyConfigured => Self::AlreadyConfigured,
            WriteError::InvalidSettings => Self::InvalidSettings,
            WriteError::EmptyName => Self::EmptyName,
            WriteError::Database(_) | WriteError::Constraint | WriteError::Missing => {
                Self::Database
            }
        }
    }
}

impl<E: Into<Error>> From<ChangeError<E>> for Error {
    fn from(error: ChangeError<E>) -> Self {
        match error {
            ChangeError::Unavailable(_) => Self::Unavailable,
            ChangeError::Write(error) => error.into(),
            ChangeError::Unconfirmed {
                persisted_revision, ..
            } => Self::Unconfirmed(persisted_revision),
        }
    }
}
