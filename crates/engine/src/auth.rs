use std::{cell::Cell, fmt};

use git2::{
    CertificateCheckStatus, Cred, CredentialType, ErrorClass, ErrorCode, RemoteCallbacks,
    cert::{CertHostkey, SshHostKeyType},
};
use secrecy::{ExposeSecret, SecretString};

use crate::{CancellationToken, CoreError, PolicyViolation, Progress, RemoteUrl, Transport};

pub const MAX_CREDENTIAL_ATTEMPTS: u32 = 3;

const DEFAULT_SSH_USERNAME: &str = "git";
const DEFAULT_SSH_PORT: u16 = 22;
const REDACTED: &str = "[REDACTED]";

#[non_exhaustive]
pub enum Credential {
    Token {
        username: String,
        secret: SecretString,
    },
    SshKey {
        public_key: Option<String>,
        private_key: SecretString,
        passphrase: Option<SecretString>,
    },
}

impl fmt::Debug for Credential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Token { username, .. } => formatter
                .debug_struct("Token")
                .field("username", username)
                .field("secret", &REDACTED)
                .finish(),
            Self::SshKey {
                public_key,
                passphrase,
                ..
            } => formatter
                .debug_struct("SshKey")
                .field("public_key", public_key)
                .field("private_key", &REDACTED)
                .field("passphrase", &passphrase.as_ref().map(|_| REDACTED))
                .finish(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialKind {
    Token,
    SshKey,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CredentialRequest {
    pub url: String,
    pub username: Option<String>,
    pub kind: CredentialKind,
    pub attempt: u32,
}

pub trait CredentialProvider {
    fn credential(&self, request: &CredentialRequest) -> Option<Credential>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostKey {
    pub algorithm: String,
    pub blob: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownHost {
    pub host: String,
    pub key: HostKey,
}

pub trait HostKeyVerifier {
    fn trust_unknown_host(&self, host: &str, key: &HostKey) -> bool;
}

#[derive(Clone, Copy)]
pub struct RemoteAuth<'a> {
    pub credentials: &'a dyn CredentialProvider,
    pub known_hosts: &'a [KnownHost],
    pub host_key_verifier: &'a dyn HostKeyVerifier,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rejection {
    CredentialsDeclined,
    CredentialsExhausted,
    CredentialKindRefused,
    HostKeyMissing,
    HostKeyMismatch,
    HostKeyUntrusted,
    RemoteUrlRewritten,
}

pub(crate) struct Session<'a> {
    url: &'a RemoteUrl,
    auth: RemoteAuth<'a>,
    progress: &'a dyn Fn(Progress),
    cancel: &'a CancellationToken,
    attempts: Cell<u32>,
    rejection: Cell<Option<Rejection>>,
}

impl<'a> Session<'a> {
    pub(crate) fn new(
        url: &'a RemoteUrl,
        auth: RemoteAuth<'a>,
        progress: &'a dyn Fn(Progress),
        cancel: &'a CancellationToken,
    ) -> Self {
        Self {
            url,
            auth,
            progress,
            cancel,
            attempts: Cell::new(0),
            rejection: Cell::new(None),
        }
    }

    pub(crate) fn callbacks(&self) -> RemoteCallbacks<'_> {
        let mut callbacks = RemoteCallbacks::new();
        callbacks.transfer_progress(|stats| {
            self.report(Progress::transfer(&stats));
            !self.is_cancelled()
        });
        callbacks.sideband_progress(|_| !self.is_cancelled());
        callbacks.credentials(|_, username, allowed| self.credential(username, allowed));
        callbacks.certificate_check(|cert, _| match cert.as_hostkey() {
            Some(hostkey) => self.check_host_key(presented_key(hostkey)),
            None => Ok(CertificateCheckStatus::CertificatePassthrough),
        });
        callbacks
    }

    pub(crate) fn report(&self, progress: Progress) {
        (self.progress)(progress);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    pub(crate) fn reject_rewritten_url(&self) -> git2::Error {
        self.reject(Rejection::RemoteUrlRewritten)
    }

    pub(crate) fn outcome<T>(&self, result: Result<T, CoreError>) -> Result<T, CoreError> {
        if self.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        match (result, self.rejection.get()) {
            (Err(_), Some(rejection)) => Err(self.rejection_error(rejection)),
            (result, _) => result,
        }
    }

    fn credential(
        &self,
        username_from_url: Option<&str>,
        allowed: CredentialType,
    ) -> Result<Cred, git2::Error> {
        if allowed == CredentialType::USERNAME {
            return Cred::username(username_from_url.unwrap_or(DEFAULT_SSH_USERNAME));
        }
        let attempt = self.attempts.get().saturating_add(1);
        if attempt > MAX_CREDENTIAL_ATTEMPTS {
            return Err(self.reject(Rejection::CredentialsExhausted));
        }
        self.attempts.set(attempt);
        let request = CredentialRequest {
            url: self.url.as_str().to_owned(),
            username: username_from_url.map(str::to_owned),
            kind: match self.url.transport() {
                Transport::Ssh => CredentialKind::SshKey,
                Transport::Https | Transport::LocalFile => CredentialKind::Token,
            },
            attempt,
        };
        match self.auth.credentials.credential(&request) {
            None => Err(self.reject(Rejection::CredentialsDeclined)),
            Some(Credential::Token { username, secret })
                if allowed.contains(CredentialType::USER_PASS_PLAINTEXT) =>
            {
                Cred::userpass_plaintext(&username, secret.expose_secret())
            }
            Some(Credential::SshKey {
                public_key,
                private_key,
                passphrase,
            }) if allowed.intersects(CredentialType::SSH_KEY | CredentialType::SSH_MEMORY) => {
                Cred::ssh_key_from_memory(
                    username_from_url.unwrap_or(DEFAULT_SSH_USERNAME),
                    public_key.as_deref(),
                    private_key.expose_secret(),
                    passphrase.as_ref().map(ExposeSecret::expose_secret),
                )
            }
            Some(_) => Err(self.reject(Rejection::CredentialKindRefused)),
        }
    }

    fn check_host_key(
        &self,
        presented: Option<HostKey>,
    ) -> Result<CertificateCheckStatus, git2::Error> {
        let Some(presented) = presented else {
            return Err(self.reject(Rejection::HostKeyMissing));
        };
        let identity = self.host_identity();
        let known: Vec<&HostKey> = self
            .auth
            .known_hosts
            .iter()
            .filter(|entry| entry.host.eq_ignore_ascii_case(&identity))
            .map(|entry| &entry.key)
            .collect();
        if known.contains(&&presented) {
            Ok(CertificateCheckStatus::CertificateOk)
        } else if !known.is_empty() {
            Err(self.reject(Rejection::HostKeyMismatch))
        } else if self
            .auth
            .host_key_verifier
            .trust_unknown_host(&identity, &presented)
        {
            Ok(CertificateCheckStatus::CertificateOk)
        } else {
            Err(self.reject(Rejection::HostKeyUntrusted))
        }
    }

    fn host_identity(&self) -> String {
        let host = self.url.host().unwrap_or_default();
        match self.url.port() {
            Some(port) if port != DEFAULT_SSH_PORT => format!("[{host}]:{port}"),
            _ => host.to_owned(),
        }
    }

    fn reject(&self, rejection: Rejection) -> git2::Error {
        self.rejection.set(Some(rejection));
        let (code, class) = match rejection {
            Rejection::CredentialsDeclined
            | Rejection::CredentialsExhausted
            | Rejection::CredentialKindRefused => (ErrorCode::Auth, ErrorClass::Callback),
            Rejection::HostKeyMissing
            | Rejection::HostKeyMismatch
            | Rejection::HostKeyUntrusted => (ErrorCode::Certificate, ErrorClass::Ssh),
            Rejection::RemoteUrlRewritten => (ErrorCode::InvalidSpec, ErrorClass::Config),
        };
        git2::Error::new(code, class, self.rejection_message(rejection))
    }

    fn rejection_error(&self, rejection: Rejection) -> CoreError {
        let message = self.rejection_message(rejection);
        match rejection {
            Rejection::CredentialsDeclined
            | Rejection::CredentialsExhausted
            | Rejection::CredentialKindRefused => CoreError::Auth(message),
            Rejection::HostKeyMissing
            | Rejection::HostKeyMismatch
            | Rejection::HostKeyUntrusted => CoreError::HostKey(message),
            Rejection::RemoteUrlRewritten => PolicyViolation::RewrittenUrl.into(),
        }
    }

    fn rejection_message(&self, rejection: Rejection) -> String {
        let host = self.host_identity();
        match rejection {
            Rejection::CredentialsDeclined => "no credentials were provided".to_owned(),
            Rejection::CredentialsExhausted => {
                format!("credentials were rejected {MAX_CREDENTIAL_ATTEMPTS} times")
            }
            Rejection::CredentialKindRefused => {
                "the server does not accept this kind of credential".to_owned()
            }
            Rejection::HostKeyMissing => format!("{host} did not present a usable host key"),
            Rejection::HostKeyMismatch => {
                format!("the host key of {host} does not match the known host key")
            }
            Rejection::HostKeyUntrusted => format!("the host key of {host} was not trusted"),
            Rejection::RemoteUrlRewritten => PolicyViolation::RewrittenUrl.to_string(),
        }
    }
}

fn presented_key(hostkey: &CertHostkey<'_>) -> Option<HostKey> {
    let algorithm = hostkey
        .hostkey_type()
        .filter(|kind| !matches!(kind, SshHostKeyType::Unknown))?
        .name()
        .to_owned();
    let blob = hostkey.hostkey()?.to_vec();
    Some(HostKey { algorithm, blob })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use assert_matches::assert_matches;

    use super::*;
    use crate::TransportPolicy;

    struct Provider<F> {
        respond: F,
        requests: RefCell<Vec<CredentialRequest>>,
    }

    impl<F: Fn(&CredentialRequest) -> Option<Credential>> Provider<F> {
        fn new(respond: F) -> Self {
            Self {
                respond,
                requests: RefCell::new(Vec::new()),
            }
        }

        fn requests(&self) -> Vec<CredentialRequest> {
            self.requests.borrow().clone()
        }
    }

    impl<F: Fn(&CredentialRequest) -> Option<Credential>> CredentialProvider for Provider<F> {
        fn credential(&self, request: &CredentialRequest) -> Option<Credential> {
            self.requests.borrow_mut().push(request.clone());
            (self.respond)(request)
        }
    }

    struct Verifier {
        trust: bool,
        asked: RefCell<Vec<(String, HostKey)>>,
    }

    impl Verifier {
        fn new(trust: bool) -> Self {
            Self {
                trust,
                asked: RefCell::new(Vec::new()),
            }
        }

        fn asked(&self) -> Vec<(String, HostKey)> {
            self.asked.borrow().clone()
        }
    }

    impl HostKeyVerifier for Verifier {
        fn trust_unknown_host(&self, host: &str, key: &HostKey) -> bool {
            self.asked.borrow_mut().push((host.to_owned(), key.clone()));
            self.trust
        }
    }

    fn token(_: &CredentialRequest) -> Option<Credential> {
        Some(Credential::Token {
            username: "octocat".to_owned(),
            secret: SecretString::from("s3cret-token"),
        })
    }

    fn ssh_key(_: &CredentialRequest) -> Option<Credential> {
        Some(Credential::SshKey {
            public_key: None,
            private_key: SecretString::from("-----BEGIN OPENSSH PRIVATE KEY-----"),
            passphrase: None,
        })
    }

    fn decline(_: &CredentialRequest) -> Option<Credential> {
        None
    }

    fn key(byte: u8) -> HostKey {
        HostKey {
            algorithm: "ssh-ed25519".to_owned(),
            blob: vec![byte; 32],
        }
    }

    fn known(host: &str, byte: u8) -> KnownHost {
        KnownHost {
            host: host.to_owned(),
            key: key(byte),
        }
    }

    fn with_session<R>(
        url: &str,
        known_hosts: &[KnownHost],
        credentials: &dyn CredentialProvider,
        verifier: &dyn HostKeyVerifier,
        test: impl FnOnce(&Session<'_>) -> R,
    ) -> R {
        let url = RemoteUrl::parse(url, TransportPolicy::default()).unwrap();
        let cancel = CancellationToken::new();
        let progress = |_: Progress| {};
        let auth = RemoteAuth {
            credentials,
            known_hosts,
            host_key_verifier: verifier,
        };
        test(&Session::new(&url, auth, &progress, &cancel))
    }

    fn generic_failure() -> Result<(), CoreError> {
        Err(git2::Error::from_str("operation failed").into())
    }

    const HTTPS: &str = "https://example.com/team/repo.git";
    const SSH: &str = "ssh://deploy@example.com/team/repo.git";

    #[test]
    fn token_requests_carry_url_kind_and_attempt_number() {
        let provider = Provider::new(token);
        let verifier = Verifier::new(false);

        with_session(HTTPS, &[], &provider, &verifier, |session| {
            for _ in 0..2 {
                let credential = session
                    .credential(None, CredentialType::USER_PASS_PLAINTEXT)
                    .unwrap();
                assert_eq!(
                    credential.credtype(),
                    CredentialType::USER_PASS_PLAINTEXT.bits()
                );
            }
        });

        let request = |attempt| CredentialRequest {
            url: HTTPS.to_owned(),
            username: None,
            kind: CredentialKind::Token,
            attempt,
        };
        assert_eq!(provider.requests(), [request(1), request(2)]);
    }

    #[test]
    fn credential_attempts_are_bounded_per_operation() {
        let provider = Provider::new(token);
        let verifier = Verifier::new(false);

        let outcome = with_session(HTTPS, &[], &provider, &verifier, |session| {
            for _ in 0..MAX_CREDENTIAL_ATTEMPTS {
                assert!(
                    session
                        .credential(None, CredentialType::USER_PASS_PLAINTEXT)
                        .is_ok()
                );
            }
            for _ in 0..2 {
                assert!(
                    session
                        .credential(None, CredentialType::USER_PASS_PLAINTEXT)
                        .is_err()
                );
            }
            session.outcome(generic_failure())
        });

        assert_eq!(
            provider.requests().len(),
            usize::try_from(MAX_CREDENTIAL_ATTEMPTS).unwrap()
        );
        let error = outcome.unwrap_err();
        assert_matches!(error, CoreError::Auth(_));
        assert!(!error.to_string().contains("s3cret"), "{error}");
    }

    #[test]
    fn declined_credentials_end_the_operation_with_auth_error() {
        let provider = Provider::new(decline);
        let verifier = Verifier::new(false);

        let outcome = with_session(HTTPS, &[], &provider, &verifier, |session| {
            assert!(
                session
                    .credential(None, CredentialType::USER_PASS_PLAINTEXT)
                    .is_err()
            );
            session.outcome(generic_failure())
        });

        assert_matches!(outcome, Err(CoreError::Auth(_)));
    }

    #[test]
    fn credential_of_the_wrong_kind_is_refused() {
        let provider = Provider::new(token);
        let verifier = Verifier::new(false);

        let outcome = with_session(SSH, &[], &provider, &verifier, |session| {
            let allowed = CredentialType::SSH_KEY | CredentialType::SSH_MEMORY;
            assert!(session.credential(Some("deploy"), allowed).is_err());
            session.outcome(generic_failure())
        });

        assert_matches!(outcome, Err(CoreError::Auth(_)));
        assert_eq!(provider.requests()[0].kind, CredentialKind::SshKey);
    }

    #[test]
    fn ssh_keys_are_requested_for_the_url_username() {
        let provider = Provider::new(ssh_key);
        let verifier = Verifier::new(false);

        with_session(SSH, &[], &provider, &verifier, |session| {
            let credential = session
                .credential(Some("deploy"), CredentialType::SSH_MEMORY)
                .unwrap();
            assert_eq!(credential.credtype(), CredentialType::SSH_MEMORY.bits());
        });

        assert_eq!(
            provider.requests(),
            [CredentialRequest {
                url: SSH.to_owned(),
                username: Some("deploy".to_owned()),
                kind: CredentialKind::SshKey,
                attempt: 1,
            }]
        );
    }

    #[test]
    fn username_prompts_are_answered_without_consuming_attempts() {
        let provider = Provider::new(ssh_key);
        let verifier = Verifier::new(false);

        with_session(
            "ssh://example.com/team/repo.git",
            &[],
            &provider,
            &verifier,
            |session| {
                let username = session.credential(None, CredentialType::USERNAME).unwrap();
                assert_eq!(username.credtype(), CredentialType::USERNAME.bits());
                assert!(provider.requests().is_empty());
                for _ in 0..MAX_CREDENTIAL_ATTEMPTS {
                    assert!(session.credential(None, CredentialType::SSH_MEMORY).is_ok());
                }
            },
        );

        assert_eq!(provider.requests()[0].username, None);
    }

    #[test]
    fn known_matching_host_key_is_accepted_without_asking() {
        let provider = Provider::new(decline);
        let verifier = Verifier::new(false);

        let status = with_session(
            SSH,
            &[known("example.com", 1)],
            &provider,
            &verifier,
            |session| session.check_host_key(Some(key(1))),
        );

        assert!(matches!(status, Ok(CertificateCheckStatus::CertificateOk)));
        assert!(verifier.asked().is_empty());
    }

    #[test]
    fn changed_host_key_is_rejected_even_if_verifier_would_trust() {
        let provider = Provider::new(decline);
        let verifier = Verifier::new(true);

        let outcome = with_session(
            SSH,
            &[known("example.com", 1)],
            &provider,
            &verifier,
            |session| {
                assert!(session.check_host_key(Some(key(2))).is_err());
                session.outcome(generic_failure())
            },
        );

        assert_matches!(outcome, Err(CoreError::HostKey(_)));
        assert!(verifier.asked().is_empty());
    }

    #[test]
    fn unknown_host_key_is_decided_by_the_verifier() {
        let provider = Provider::new(decline);

        let trusting = Verifier::new(true);
        let status = with_session(SSH, &[], &provider, &trusting, |session| {
            session.check_host_key(Some(key(7)))
        });
        assert!(matches!(status, Ok(CertificateCheckStatus::CertificateOk)));
        assert_eq!(trusting.asked(), [("example.com".to_owned(), key(7))]);

        let refusing = Verifier::new(false);
        let outcome = with_session(SSH, &[], &provider, &refusing, |session| {
            assert!(session.check_host_key(Some(key(7))).is_err());
            session.outcome(generic_failure())
        });
        assert_matches!(outcome, Err(CoreError::HostKey(_)));
    }

    #[test]
    fn host_identity_includes_a_non_default_port() {
        let provider = Provider::new(decline);
        let url = "ssh://git@example.com:2222/team/repo.git";

        let verifier = Verifier::new(true);
        with_session(
            url,
            &[known("example.com", 1)],
            &provider,
            &verifier,
            |session| {
                assert!(session.check_host_key(Some(key(1))).is_ok());
            },
        );
        assert_eq!(
            verifier.asked(),
            [("[example.com]:2222".to_owned(), key(1))]
        );

        let silent = Verifier::new(false);
        let status = with_session(
            url,
            &[known("[example.com]:2222", 1)],
            &provider,
            &silent,
            |session| session.check_host_key(Some(key(1))),
        );
        assert!(matches!(status, Ok(CertificateCheckStatus::CertificateOk)));
        assert!(silent.asked().is_empty());
    }

    #[test]
    fn host_names_match_case_insensitively() {
        let provider = Provider::new(decline);
        let verifier = Verifier::new(false);

        let status = with_session(
            SSH,
            &[known("Example.COM", 3)],
            &provider,
            &verifier,
            |session| session.check_host_key(Some(key(3))),
        );

        assert!(matches!(status, Ok(CertificateCheckStatus::CertificateOk)));
    }

    #[test]
    fn missing_host_key_is_rejected() {
        let provider = Provider::new(decline);
        let verifier = Verifier::new(true);

        let outcome = with_session(SSH, &[], &provider, &verifier, |session| {
            assert!(session.check_host_key(None).is_err());
            session.outcome(generic_failure())
        });

        assert_matches!(outcome, Err(CoreError::HostKey(_)));
        assert!(verifier.asked().is_empty());
    }

    #[test]
    fn rewritten_remote_url_is_a_policy_violation() {
        let provider = Provider::new(decline);
        let verifier = Verifier::new(false);

        let outcome = with_session(HTTPS, &[], &provider, &verifier, |session| {
            let _ = session.reject_rewritten_url();
            session.outcome(generic_failure())
        });

        assert_matches!(
            outcome,
            Err(CoreError::PolicyViolation(PolicyViolation::RewrittenUrl))
        );
    }

    #[test]
    fn cancellation_takes_precedence_over_success() {
        let url = RemoteUrl::parse(HTTPS, TransportPolicy::default()).unwrap();
        let cancel = CancellationToken::new();
        let progress = |_: Progress| {};
        let provider = Provider::new(decline);
        let verifier = Verifier::new(false);
        let auth = RemoteAuth {
            credentials: &provider,
            known_hosts: &[],
            host_key_verifier: &verifier,
        };
        let session = Session::new(&url, auth, &progress, &cancel);
        cancel.cancel();

        assert_matches!(session.outcome(Ok(())), Err(CoreError::Cancelled));
    }
}
