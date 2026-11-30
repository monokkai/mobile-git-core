use std::io;

use thiserror::Error;

use crate::{path::PathViolation, transport::PolicyViolation};

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("path violation: {0}")]
    PathViolation(#[from] PathViolation),
    #[error("policy violation: {0}")]
    PolicyViolation(#[from] PolicyViolation),
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
}
