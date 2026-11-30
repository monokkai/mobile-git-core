use assert_matches::assert_matches;
use gitcore_engine::{CoreError, PolicyViolation, RemoteUrl, Transport, TransportPolicy};
use proptest::prelude::*;

fn parse(input: &str) -> Result<RemoteUrl, PolicyViolation> {
    RemoteUrl::parse(input, TransportPolicy::default())
}

#[test]
fn accepts_remote_urls_and_normalizes_them() {
    let cases = [
        (
            "https://example.com/team/repo.git",
            Transport::Https,
            "https://example.com/team/repo.git",
        ),
        (
            "HTTPS://Example.COM/team/repo.git",
            Transport::Https,
            "https://example.com/team/repo.git",
        ),
        (
            "  https://example.com/team/repo.git\n",
            Transport::Https,
            "https://example.com/team/repo.git",
        ),
        (
            "https://example.com:8443/team/repo.git",
            Transport::Https,
            "https://example.com:8443/team/repo.git",
        ),
        (
            "ssh://git@example.com/team/repo.git",
            Transport::Ssh,
            "ssh://git@example.com/team/repo.git",
        ),
        (
            "ssh://git@example.com:2222/team/repo.git",
            Transport::Ssh,
            "ssh://git@example.com:2222/team/repo.git",
        ),
        (
            "git@example.com:team/repo.git",
            Transport::Ssh,
            "git@example.com:team/repo.git",
        ),
        (
            "example.com:team/repo.git",
            Transport::Ssh,
            "example.com:team/repo.git",
        ),
    ];

    for (input, transport, normalized) in cases {
        let url = parse(input).unwrap_or_else(|error| panic!("{input:?} rejected: {error}"));
        assert_eq!(url.transport(), transport, "{input:?}");
        assert_eq!(url.as_str(), normalized, "{input:?}");
    }
}

#[test]
fn exposes_host_and_port_of_remote_urls() {
    let cases = [
        (
            "https://example.com/team/repo.git",
            Some("example.com"),
            None,
        ),
        (
            "https://example.com:8443/team/repo.git",
            Some("example.com"),
            Some(8443),
        ),
        (
            "ssh://git@example.com/team/repo.git",
            Some("example.com"),
            None,
        ),
        (
            "ssh://git@example.com:2222/team/repo.git",
            Some("example.com"),
            Some(2222),
        ),
        ("git@example.com:team/repo.git", Some("example.com"), None),
        ("example.com:team/repo.git", Some("example.com"), None),
    ];

    for (input, host, port) in cases {
        let url = parse(input).unwrap();
        assert_eq!(url.host(), host, "{input:?}");
        assert_eq!(url.port(), port, "{input:?}");
    }

    let local = RemoteUrl::parse(
        "file:///tmp/repo",
        TransportPolicy::with_local_file_transport(),
    )
    .unwrap();
    assert_eq!(local.host(), None);
}

#[test]
fn rejects_insecure_and_exotic_transports() {
    let cases = [
        ("http://example.com/team/repo.git", "http"),
        ("git://example.com/team/repo.git", "git"),
        ("ftp://example.com/team/repo.git", "ftp"),
        ("ext::sh%20-c%20touch%20pwned", "ext"),
        ("fd::17", "fd"),
    ];

    for (input, scheme) in cases {
        assert_eq!(
            parse(input),
            Err(PolicyViolation::UnsupportedScheme(scheme.to_owned())),
            "{input:?}"
        );
    }
}

#[test]
fn rejects_local_repositories_by_default() {
    for input in [
        "file:///tmp/repo",
        "FILE:///tmp/repo",
        "/tmp/repo",
        "./repo",
        "repo",
    ] {
        assert_eq!(
            parse(input),
            Err(PolicyViolation::LocalTransport),
            "{input:?}"
        );
    }
}

#[test]
fn rejects_embedded_credentials() {
    let cases = [
        "https://user:token@example.com/team/repo.git",
        "https://token@example.com/team/repo.git",
        "ssh://git:secret@example.com/team/repo.git",
        "git:secret@example.com:team/repo.git",
    ];

    for input in cases {
        assert_eq!(
            parse(input),
            Err(PolicyViolation::EmbeddedCredentials),
            "{input:?}"
        );
    }
}

#[test]
fn rejects_malformed_urls() {
    let cases = [
        "",
        "   ",
        "https://example.com",
        "https://example.com/",
        "https://example.com/team/repo.git?private_token=abc",
        "https://example.com/team/repo.git#main",
        "https://exa mple.com/team/repo.git",
        "https://example.com/team/re\npo.git",
        "ssh://-oProxyCommand=evil/team/repo.git",
        "-oProxyCommand=evil:team/repo.git",
        ":team/repo.git",
        "git@:team/repo.git",
        "git@example.com:",
        "git@example.com::team/repo.git",
    ];

    for input in cases {
        assert_eq!(
            parse(input),
            Err(PolicyViolation::MalformedUrl),
            "{input:?}"
        );
    }
}

#[test]
fn error_messages_never_echo_credentials() {
    let violation = parse("https://user:hunter2@example.com/team/repo.git").unwrap_err();
    let message = CoreError::from(violation).to_string();

    assert!(!message.contains("hunter2"), "{message}");
    assert!(!message.contains("user"), "{message}");
}

#[test]
fn local_file_transport_requires_explicit_policy() {
    let policy = TransportPolicy::with_local_file_transport();

    let url = RemoteUrl::parse("file:///tmp/repo", policy).unwrap();
    assert_eq!(url.transport(), Transport::LocalFile);
    assert_eq!(url.as_str(), "file:///tmp/repo");

    assert_eq!(
        RemoteUrl::parse("/tmp/repo", policy),
        Err(PolicyViolation::LocalTransport)
    );
    assert_matches!(
        RemoteUrl::parse("file://server/tmp/repo", policy),
        Err(PolicyViolation::MalformedUrl)
    );
}

proptest! {
    #[test]
    fn default_policy_only_yields_remote_transports(input in "\\PC*") {
        if let Ok(url) = parse(&input) {
            prop_assert_ne!(url.transport(), Transport::LocalFile);
        }
    }

    #[test]
    fn accepted_urls_reparse_to_themselves(
        scheme in prop_oneof!["https://", "ssh://", "ssh://git@", "HTTPS://"],
        host in "[a-zA-Z0-9][a-zA-Z0-9.-]{0,20}",
        path in "(/[a-zA-Z0-9._~%-]{1,10}){1,4}",
    ) {
        let input = format!("{scheme}{host}{path}");
        if let Ok(url) = parse(&input) {
            prop_assert_eq!(parse(url.as_str()), Ok(url.clone()));
            prop_assert!(!url.as_str().chars().any(char::is_whitespace));
        }
    }
}
