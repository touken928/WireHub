use super::{ChangeError, WriteError};

#[derive(Debug)]
pub enum Error {
    Write(WriteError),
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
            other => Self::Write(other),
        }
    }
}

impl From<WriteError> for Error {
    fn from(error: WriteError) -> Self {
        Self::Write(error)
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
