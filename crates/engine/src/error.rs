use std::io;

use git2::ErrorCode;
use thiserror::Error;

use crate::{path::PathViolation, transport::PolicyViolation};

#[derive(Debug, Error)]
pub enum CoreError {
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
        match error.code() {
            ErrorCode::NotFound => Self::NotFound(error.message().to_owned()),
            ErrorCode::Conflict | ErrorCode::MergeConflict | ErrorCode::Unmerged => {
                Self::Conflict(error.message().to_owned())
            }
            _ => Self::Git(error),
        }
    }
}
