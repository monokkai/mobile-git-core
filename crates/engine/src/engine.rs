use std::{ffi::OsStr, fs, io, num::NonZeroU32, path::Path};

use git2::{
    Branch, CheckoutNotificationType, Direction, ErrorClass, ErrorCode, FetchOptions,
    RemoteCallbacks, RemoteRedirect, RepositoryOpenFlags,
    build::{CheckoutBuilder, RepoBuilder},
};

use crate::{
    CancellationToken, CoreError, Progress, RemoteUrl, Repository, Sandbox, TransportPolicy,
    operation::operation_span,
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
        let _span = operation_span("clone").entered();
        let outcome = clone_into(&url, &destination, options, progress, cancel)
            .and_then(|repo| Repository::new(repo, &self.sandbox));
        match outcome {
            Ok(repo) if !cancel.is_cancelled() => Ok(repo),
            outcome => {
                let error = match outcome {
                    Err(error) if !cancel.is_cancelled() => error,
                    _ => CoreError::Cancelled,
                };
                discard_partial_clone(&destination);
                Err(error)
            }
        }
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
    progress: &dyn Fn(Progress),
    cancel: &CancellationToken,
) -> Result<git2::Repository, CoreError> {
    let branch = match (&options.branch, options.single_branch) {
        (Some(branch), _) => Some(branch.clone()),
        (None, true) => Some(remote_default_branch(url, progress, cancel)?),
        (None, false) => None,
    };
    let tracked_branch = branch.clone().filter(|_| options.single_branch);

    let mut fetch = FetchOptions::new();
    fetch
        .remote_callbacks(remote_callbacks(progress, cancel))
        .follow_redirects(RemoteRedirect::None);
    if let Some(depth) = options.depth {
        fetch.depth(i32::try_from(depth.get()).unwrap_or(i32::MAX));
    }

    let mut checkout = CheckoutBuilder::new();
    checkout.progress(|_, completed, total| progress(Progress::checkout(completed, total)));
    checkout.notify_on(CheckoutNotificationType::UPDATED);
    checkout.notify(|_, _, _, _, _| !cancel.is_cancelled());

    let mut builder = RepoBuilder::new();
    builder.fetch_options(fetch).with_checkout(checkout);
    if let Some(branch) = &branch {
        builder.branch(branch);
    }
    builder.remote_create(move |repo, name, url| {
        harden(repo)?;
        match &tracked_branch {
            Some(branch) => {
                let refspec = format!("+refs/heads/{branch}:refs/remotes/{name}/{branch}");
                repo.remote_with_fetch(name, url, &refspec)
            }
            None => repo.remote(name, url),
        }
    });
    Ok(builder.clone(url.as_str(), destination)?)
}

fn remote_callbacks<'a>(
    progress: &'a dyn Fn(Progress),
    cancel: &'a CancellationToken,
) -> RemoteCallbacks<'a> {
    let mut callbacks = RemoteCallbacks::new();
    callbacks.transfer_progress(move |stats| {
        progress(Progress::transfer(&stats));
        !cancel.is_cancelled()
    });
    callbacks.sideband_progress(move |_| !cancel.is_cancelled());
    callbacks
}

fn remote_default_branch(
    url: &RemoteUrl,
    progress: &dyn Fn(Progress),
    cancel: &CancellationToken,
) -> Result<String, CoreError> {
    let mut remote = git2::Remote::create_detached(url.as_str())?;
    let connection = remote.connect_auth(
        Direction::Fetch,
        Some(remote_callbacks(progress, cancel)),
        None,
    )?;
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
