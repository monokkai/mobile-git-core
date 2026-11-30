#![forbid(unsafe_code)]

mod auth;
mod engine;
mod error;
mod history;
mod operation;
mod path;
mod repository;
mod transport;

pub use auth::{
    Credential, CredentialKind, CredentialProvider, CredentialRequest, HostKey, HostKeyVerifier,
    KnownHost, MAX_CREDENTIAL_ATTEMPTS, RemoteAuth,
};
pub use engine::{CloneOptions, Engine};
pub use error::CoreError;
pub use history::{Author, CommitInfo, LogCursor, LogPage};
pub use operation::{CancellationToken, Progress, ProgressStage};
pub use path::{PathViolation, RepoPath, Sandbox};
pub use repository::{FileChange, FileStatus, Repository};
pub use transport::{PolicyViolation, RemoteUrl, Transport, TransportPolicy};
