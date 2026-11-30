use thiserror::Error;
use url::Url;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransportPolicy {
    local_file: bool,
}

impl TransportPolicy {
    #[cfg(any(test, feature = "local-transport"))]
    pub const fn with_local_file_transport() -> Self {
        Self { local_file: true }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Https,
    Ssh,
    LocalFile,
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum PolicyViolation {
    #[error("the `{0}` transport is not allowed; use https or ssh")]
    UnsupportedScheme(String),
    #[error("local repositories are not allowed")]
    LocalTransport,
    #[error("credentials must not be embedded in the url")]
    EmbeddedCredentials,
    #[error("the url is malformed")]
    MalformedUrl,
    #[error("the remote url was rewritten by git configuration")]
    RewrittenUrl,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteUrl {
    url: String,
    transport: Transport,
    host: Option<String>,
    port: Option<u16>,
}

impl RemoteUrl {
    pub fn parse(input: &str, policy: TransportPolicy) -> Result<Self, PolicyViolation> {
        let input = input.trim();
        if input.is_empty() || input.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(PolicyViolation::MalformedUrl);
        }
        if input.contains("://") {
            parse_hierarchical(input, policy)
        } else if let Some(scheme) = remote_helper_scheme(input) {
            Err(PolicyViolation::UnsupportedScheme(scheme.to_owned()))
        } else {
            parse_scp_like(input)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.url
    }

    pub fn transport(&self) -> Transport {
        self.transport
    }

    pub fn host(&self) -> Option<&str> {
        self.host.as_deref()
    }

    pub fn port(&self) -> Option<u16> {
        self.port
    }
}

fn parse_hierarchical(input: &str, policy: TransportPolicy) -> Result<RemoteUrl, PolicyViolation> {
    let url = Url::parse(input).map_err(|_| PolicyViolation::MalformedUrl)?;
    let transport = match url.scheme() {
        "https" => Transport::Https,
        "ssh" => Transport::Ssh,
        "file" if policy.local_file => Transport::LocalFile,
        "file" => return Err(PolicyViolation::LocalTransport),
        other => return Err(PolicyViolation::UnsupportedScheme(other.to_owned())),
    };
    let carries_credentials =
        url.password().is_some() || (transport == Transport::Https && !url.username().is_empty());
    if carries_credentials {
        return Err(PolicyViolation::EmbeddedCredentials);
    }
    let host_is_valid = match transport {
        Transport::LocalFile => url.host_str().is_none_or(str::is_empty),
        Transport::Https | Transport::Ssh => url
            .host_str()
            .is_some_and(|host| !host.is_empty() && !host.starts_with('-')),
    };
    let has_repository_path = !matches!(url.path(), "" | "/");
    if !host_is_valid || !has_repository_path || url.query().is_some() || url.fragment().is_some() {
        return Err(PolicyViolation::MalformedUrl);
    }
    Ok(RemoteUrl {
        host: url.host_str().map(str::to_owned),
        port: url.port(),
        url: url.into(),
        transport,
    })
}

fn remote_helper_scheme(input: &str) -> Option<&str> {
    let (scheme, _) = input.split_once("::")?;
    let mut chars = scheme.chars();
    let starts_alphabetic = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
    let valid = starts_alphabetic && chars.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    valid.then_some(scheme)
}

fn parse_scp_like(input: &str) -> Result<RemoteUrl, PolicyViolation> {
    let Some((authority, path)) = input.split_once(':') else {
        return Err(PolicyViolation::LocalTransport);
    };
    if authority.contains('/') {
        return Err(PolicyViolation::LocalTransport);
    }
    let (user, host) = match authority.split_once('@') {
        Some((user, host)) => (Some(user), host),
        None => (None, authority),
    };
    let first_path_segment = path.split('/').next().unwrap_or_default();
    if user.is_none() && first_path_segment.contains('@') {
        return Err(PolicyViolation::EmbeddedCredentials);
    }
    let valid = user.is_none_or(is_valid_ssh_name)
        && is_valid_ssh_name(host)
        && !path.is_empty()
        && !path.starts_with(':');
    if !valid {
        return Err(PolicyViolation::MalformedUrl);
    }
    Ok(RemoteUrl {
        url: input.to_owned(),
        transport: Transport::Ssh,
        host: Some(host.to_owned()),
        port: None,
    })
}

fn is_valid_ssh_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '.'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}
