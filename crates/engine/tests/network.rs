use std::{cell::RefCell, num::NonZeroU32};

use assert_matches::assert_matches;
use gitcore_engine::{
    CancellationToken, CloneOptions, CoreError, Credential, CredentialKind, CredentialProvider,
    CredentialRequest, Engine, HostKey, HostKeyVerifier, KnownHost, RemoteAuth, Repository,
    TransportPolicy,
};
use tempfile::TempDir;

const PUBLIC_HTTPS_REPOSITORY: &str = "https://github.com/octocat/Hello-World.git";
const PUBLIC_SSH_REPOSITORY: &str = "git@github.com:octocat/Hello-World.git";

#[derive(Default)]
struct RecordingCredentials {
    requests: RefCell<Vec<CredentialRequest>>,
}

impl RecordingCredentials {
    fn requests(&self) -> Vec<CredentialRequest> {
        self.requests.borrow().clone()
    }
}

impl CredentialProvider for RecordingCredentials {
    fn credential(&self, request: &CredentialRequest) -> Option<Credential> {
        self.requests.borrow_mut().push(request.clone());
        None
    }
}

struct RecordingVerifier {
    trust: bool,
    seen: RefCell<Vec<(String, HostKey)>>,
}

impl RecordingVerifier {
    fn new(trust: bool) -> Self {
        Self {
            trust,
            seen: RefCell::new(Vec::new()),
        }
    }

    fn seen(&self) -> Vec<(String, HostKey)> {
        self.seen.borrow().clone()
    }
}

impl HostKeyVerifier for RecordingVerifier {
    fn trust_unknown_host(&self, host: &str, key: &HostKey) -> bool {
        self.seen.borrow_mut().push((host.to_owned(), key.clone()));
        self.trust
    }
}

struct Network {
    _dir: TempDir,
    engine: Engine,
}

impl Network {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let dir = TempDir::new()?;
        let engine = Engine::new(dir.path(), TransportPolicy::default())?;
        Ok(Self { _dir: dir, engine })
    }

    fn clone(
        &self,
        url: &str,
        options: &CloneOptions,
        auth: RemoteAuth<'_>,
    ) -> Result<Repository, CoreError> {
        self.engine.clone_repository(
            url,
            "checkout",
            options,
            auth,
            &|_| {},
            &CancellationToken::new(),
        )
    }
}

#[test]
#[ignore = "requires network access"]
fn shallow_https_clone_of_public_repository() {
    let network = Network::new().unwrap();
    let credentials = RecordingCredentials::default();
    let verifier = RecordingVerifier::new(false);
    let auth = RemoteAuth {
        credentials: &credentials,
        known_hosts: &[],
        host_key_verifier: &verifier,
    };
    let options = CloneOptions {
        depth: NonZeroU32::new(1),
        ..CloneOptions::default()
    };

    let repo = network
        .clone(PUBLIC_HTTPS_REPOSITORY, &options, auth)
        .unwrap();

    let page = repo.log(None, 10).unwrap();
    assert_eq!(page.commits.len(), 1);
    assert_eq!(page.next, None);
    assert!(credentials.requests().is_empty());
    assert!(verifier.seen().is_empty());
}

#[test]
#[ignore = "requires network access"]
fn https_refuses_untrusted_certificates() {
    let network = Network::new().unwrap();
    let credentials = RecordingCredentials::default();
    let verifier = RecordingVerifier::new(true);
    let auth = RemoteAuth {
        credentials: &credentials,
        known_hosts: &[],
        host_key_verifier: &verifier,
    };

    for url in [
        "https://self-signed.badssl.com/repo.git",
        "https://expired.badssl.com/repo.git",
        "https://wrong.host.badssl.com/repo.git",
    ] {
        let result = network.clone(url, &CloneOptions::default(), auth);
        assert_matches!(result, Err(CoreError::Tls(_)), "{url}");
    }
    assert!(credentials.requests().is_empty());
}

#[test]
#[ignore = "requires network access"]
fn ssh_unknown_host_key_is_refused_unless_trusted() {
    let network = Network::new().unwrap();
    let credentials = RecordingCredentials::default();
    let verifier = RecordingVerifier::new(false);
    let auth = RemoteAuth {
        credentials: &credentials,
        known_hosts: &[],
        host_key_verifier: &verifier,
    };

    let result = network.clone(PUBLIC_SSH_REPOSITORY, &CloneOptions::default(), auth);

    assert_matches!(result, Err(CoreError::HostKey(_)));
    let seen = verifier.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, "github.com");
    assert!(credentials.requests().is_empty());
}

#[test]
#[ignore = "requires network access"]
fn ssh_host_key_is_pinned_after_trust_and_changes_are_refused() {
    let network = Network::new().unwrap();

    let credentials = RecordingCredentials::default();
    let trusting = RecordingVerifier::new(true);
    let first = network.clone(
        PUBLIC_SSH_REPOSITORY,
        &CloneOptions::default(),
        RemoteAuth {
            credentials: &credentials,
            known_hosts: &[],
            host_key_verifier: &trusting,
        },
    );
    assert_matches!(first, Err(CoreError::Auth(_)));
    let (host, key) = trusting.seen().remove(0);
    assert_eq!(host, "github.com");
    let request = &credentials.requests()[0];
    assert_eq!(request.kind, CredentialKind::SshKey);
    assert_eq!(request.username.as_deref(), Some("git"));

    let pinned = [KnownHost {
        host: host.clone(),
        key: key.clone(),
    }];
    let silent = RecordingVerifier::new(false);
    let second = network.clone(
        PUBLIC_SSH_REPOSITORY,
        &CloneOptions::default(),
        RemoteAuth {
            credentials: &credentials,
            known_hosts: &pinned,
            host_key_verifier: &silent,
        },
    );
    assert_matches!(second, Err(CoreError::Auth(_)));
    assert!(silent.seen().is_empty());

    let mut tampered = key;
    if let Some(last) = tampered.blob.last_mut() {
        *last ^= 0xff;
    }
    let changed = [KnownHost {
        host,
        key: tampered,
    }];
    let gullible = RecordingVerifier::new(true);
    let untouched = RecordingCredentials::default();
    let third = network.clone(
        PUBLIC_SSH_REPOSITORY,
        &CloneOptions::default(),
        RemoteAuth {
            credentials: &untouched,
            known_hosts: &changed,
            host_key_verifier: &gullible,
        },
    );
    assert_matches!(third, Err(CoreError::HostKey(_)));
    assert!(gullible.seen().is_empty());
    assert!(untouched.requests().is_empty());
}
