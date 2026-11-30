use git2::{ErrorClass, ErrorCode};
use gitcore_engine::{CoreError, Credential};
use secrecy::SecretString;

#[test]
fn token_debug_output_redacts_the_secret() {
    let credential = Credential::Token {
        username: "octocat".to_owned(),
        secret: SecretString::from("ghp_hunter2hunter2"),
    };

    let rendered = format!("{credential:?}");

    assert!(!rendered.contains("hunter2"), "{rendered}");
    assert!(rendered.contains("octocat"), "{rendered}");
    assert!(rendered.contains("REDACTED"), "{rendered}");
}

#[test]
fn ssh_key_debug_output_redacts_private_key_and_passphrase() {
    let credential = Credential::SshKey {
        public_key: Some("ssh-ed25519 AAAAPUBLIC".to_owned()),
        private_key: SecretString::from("-----BEGIN OPENSSH PRIVATE KEY-----\nsecretmaterial"),
        passphrase: Some(SecretString::from("correct horse battery staple")),
    };

    let rendered = format!("{credential:?}");
    let pretty = format!("{credential:#?}");

    for output in [&rendered, &pretty] {
        assert!(!output.contains("secretmaterial"), "{output}");
        assert!(!output.contains("PRIVATE KEY"), "{output}");
        assert!(!output.contains("correct horse"), "{output}");
        assert!(output.contains("REDACTED"), "{output}");
    }
}

#[test]
fn git_errors_map_to_stable_variants() {
    let error = |code, class| CoreError::from(git2::Error::new(code, class, "detail"));

    assert!(matches!(
        error(ErrorCode::Auth, ErrorClass::Http),
        CoreError::Auth(_)
    ));
    assert!(matches!(
        error(ErrorCode::Certificate, ErrorClass::Ssl),
        CoreError::Tls(_)
    ));
    assert!(matches!(
        error(ErrorCode::GenericError, ErrorClass::Ssl),
        CoreError::Tls(_)
    ));
    for class in [ErrorClass::Net, ErrorClass::Http, ErrorClass::Ssh] {
        assert!(matches!(
            error(ErrorCode::GenericError, class),
            CoreError::Network(_)
        ));
    }
    assert!(matches!(
        error(ErrorCode::NotFound, ErrorClass::Reference),
        CoreError::NotFound(_)
    ));
    assert!(matches!(
        error(ErrorCode::Unmerged, ErrorClass::Index),
        CoreError::Conflict(_)
    ));
    assert!(matches!(
        error(ErrorCode::GenericError, ErrorClass::Odb),
        CoreError::Git(_)
    ));
}
