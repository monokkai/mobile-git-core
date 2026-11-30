use std::{ffi::OsStr, fs, io, num::NonZeroU32, path::Path};

use git2::{
    Branch, CheckoutNotificationType, Direction, ErrorClass, ErrorCode, FetchOptions,
    RemoteRedirect, RepositoryOpenFlags,
    build::{CheckoutBuilder, RepoBuilder},
};

use crate::{
    CancellationToken, CoreError, Progress, RemoteAuth, RemoteUrl, Repository, Sandbox,
    TransportPolicy, auth::Session, operation::operation_span,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloneOptions {
    pub branch: Option<String>,
    pub single_branch: bool,
    pub depth: Option<NonZeroU32>,
}

#[derive(Clone, Debug)]
pub struct Engine {
    sandbox: Sandbox,
    policy: TransportPolicy,
}

impl Engine {
    pub fn new(root: impl AsRef<Path>, policy: TransportPolicy) -> Result<Self, CoreError> {
        gitcore_runtime::initialize()?;
        Ok(Self {
            sandbox: Sandbox::new(root)?,
            policy,
        })
    }

    pub fn clone_repository(
        &self,
        url: &str,
        destination: &str,
        options: &CloneOptions,
        auth: RemoteAuth<'_>,
        progress: &dyn Fn(Progress),
        cancel: &CancellationToken,
    ) -> Result<Repository, CoreError> {
        let url = RemoteUrl::parse(url, self.policy)?;
        let destination = self.sandbox.resolve(destination)?;
        if let Some(branch) = &options.branch {
            ensure_valid_branch(branch)?;
        }
        ensure_absent(&destination)?;
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let session = Session::new(&url, auth, progress, cancel);
        let _span = operation_span("clone").entered();
        let outcome = session.outcome(
            clone_into(&url, &destination, options, &session)
                .and_then(|repo| Repository::new(repo, &self.sandbox)),
        );
        if outcome.is_err() {
            discard_partial_clone(&destination);
        }
        outcome
    }

    pub fn open(&self, path: &str) -> Result<Repository, CoreError> {
        let path = self.sandbox.resolve(path)?;
        let repo = git2::Repository::open_ext(
            &path,
            RepositoryOpenFlags::NO_SEARCH,
            std::iter::empty::<&OsStr>(),
        )?;
        Repository::new(repo, &self.sandbox)
    }

    pub fn remove(&self, path: &str) -> Result<(), CoreError> {
        fs::remove_dir_all(self.sandbox.resolve(path)?)?;
        Ok(())
    }
}

fn ensure_valid_branch(branch: &str) -> Result<(), CoreError> {
    if Branch::name_is_valid(branch)? {
        Ok(())
    } else {
        Err(git2::Error::new(
            ErrorCode::InvalidSpec,
            ErrorClass::Reference,
            "invalid branch name",
        )
        .into())
    }
}

fn ensure_absent(path: &Path) -> Result<(), CoreError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(io::Error::from(io::ErrorKind::AlreadyExists).into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn discard_partial_clone(destination: &Path) {
    if let Err(error) = fs::remove_dir_all(destination)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(%error, "failed to remove partial clone");
    }
}

fn clone_into(
    url: &RemoteUrl,
    destination: &Path,
    options: &CloneOptions,
    session: &Session<'_>,
) -> Result<git2::Repository, CoreError> {
    let branch = match (&options.branch, options.single_branch) {
        (Some(branch), _) => Some(branch.clone()),
        (None, true) => Some(remote_default_branch(url, session)?),
        (None, false) => None,
    };
    let tracked_branch = branch.clone().filter(|_| options.single_branch);

    let mut fetch = FetchOptions::new();
    fetch
        .remote_callbacks(session.callbacks())
        .follow_redirects(RemoteRedirect::None);
    if let Some(depth) = options.depth {
        fetch.depth(i32::try_from(depth.get()).unwrap_or(i32::MAX));
    }

    let mut checkout = CheckoutBuilder::new();
    checkout.progress(|_, completed, total| session.report(Progress::checkout(completed, total)));
    checkout.notify_on(CheckoutNotificationType::UPDATED);
    checkout.notify(|_, _, _, _, _| !session.is_cancelled());

    let mut builder = RepoBuilder::new();
    builder.fetch_options(fetch).with_checkout(checkout);
    if let Some(branch) = &branch {
        builder.branch(branch);
    }
    builder.remote_create(move |repo, name, url| {
        harden(repo)?;
        let remote = match &tracked_branch {
            Some(branch) => {
                let refspec = format!("+refs/heads/{branch}:refs/remotes/{name}/{branch}");
                repo.remote_with_fetch(name, url, &refspec)?
            }
            None => repo.remote(name, url)?,
        };
        if remote_url_is_intact(&remote, url) {
            Ok(remote)
        } else {
            Err(session.reject_rewritten_url())
        }
    });
    Ok(builder.clone(url.as_str(), destination)?)
}

fn remote_url_is_intact(remote: &git2::Remote<'_>, expected: &str) -> bool {
    remote.url_bytes() == expected.as_bytes() && remote.pushurl_bytes().is_none()
}

fn remote_default_branch(url: &RemoteUrl, session: &Session<'_>) -> Result<String, CoreError> {
    let mut remote = git2::Remote::create_detached(url.as_str())?;
    let connection = remote.connect_auth(Direction::Fetch, Some(session.callbacks()), None)?;
    let default_branch = connection.default_branch()?;
    let branch = default_branch
        .as_str()?
        .strip_prefix("refs/heads/")
        .ok_or_else(|| CoreError::NotFound("remote default branch".to_owned()))?;
    ensure_valid_branch(branch)?;
    Ok(branch.to_owned())
}

fn harden(repo: &git2::Repository) -> Result<(), git2::Error> {
    let mut config = repo.config()?;
    config.set_bool("core.protectHFS", true)?;
    config.set_bool("core.protectNTFS", true)?;
    config.set_bool("core.symlinks", cfg!(unix))
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::remote_url_is_intact;

    const URL: &str = "https://example.com/team/repo.git";

    fn remote_with_config(key: &str, value: &str) -> bool {
        let dir = TempDir::new().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        repo.config().unwrap().set_str(key, value).unwrap();
        let remote = repo.remote("origin", URL).unwrap();
        remote_url_is_intact(&remote, URL)
    }

    #[test]
    fn unmodified_remote_url_is_intact() {
        assert!(remote_with_config("core.bare", "false"));
    }

    #[test]
    fn insteadof_rewrites_are_detected() {
        assert!(!remote_with_config(
            "url.https://mirror.example/.insteadOf",
            "https://example.com/"
        ));
    }

    #[test]
    fn push_insteadof_rewrites_are_detected() {
        assert!(!remote_with_config(
            "url.https://push.example/.pushInsteadOf",
            "https://example.com/"
        ));
    }
}
