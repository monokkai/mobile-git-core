use std::io;

use git2::{ErrorClass, ErrorCode};
use thiserror::Error;

use crate::{path::PathViolation, transport::PolicyViolation};

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("authentication failed: {0}")]
    Auth(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("tls error: {0}")]
    Tls(String),
    #[error("host key verification failed: {0}")]
    HostKey(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("path violation: {0}")]
    PathViolation(#[from] PathViolation),
    #[error("policy violation: {0}")]
    PolicyViolation(#[from] PolicyViolation),
    #[error("operation cancelled")]
    Cancelled,
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
    #[error("git error: {0}")]
    Git(git2::Error),
}

impl From<git2::Error> for CoreError {
    fn from(error: git2::Error) -> Self {
        let message = error.message().to_owned();
        match (error.code(), error.class()) {
            (ErrorCode::Auth, _) => Self::Auth(message),
            (ErrorCode::Certificate, _) | (_, ErrorClass::Ssl) => Self::Tls(message),
            (ErrorCode::NotFound, _) => Self::NotFound(message),
            (ErrorCode::Conflict | ErrorCode::MergeConflict | ErrorCode::Unmerged, _) => {
                Self::Conflict(message)
            }
            (_, ErrorClass::Net | ErrorClass::Http | ErrorClass::Ssh) => Self::Network(message),
            _ => Self::Git(error),
        }
    }
}
