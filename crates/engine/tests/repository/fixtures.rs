use std::{error::Error, path::PathBuf};

use git2::{Commit, Oid, RepositoryInitOptions, Signature, Time};
use gitcore_engine::{
    CancellationToken, CloneOptions, Credential, CredentialProvider, CredentialRequest, Engine,
    HostKey, HostKeyVerifier, Progress, RemoteAuth, Repository, TransportPolicy,
};
use tempfile::TempDir;

pub type TestResult<T> = Result<T, Box<dyn Error>>;

pub struct NoCredentials;

impl CredentialProvider for NoCredentials {
    fn credential(&self, _: &CredentialRequest) -> Option<Credential> {
        None
    }
}

pub struct RejectUnknownHosts;

impl HostKeyVerifier for RejectUnknownHosts {
    fn trust_unknown_host(&self, _: &str, _: &HostKey) -> bool {
        false
    }
}

pub const OFFLINE: RemoteAuth<'static> = RemoteAuth {
    credentials: &NoCredentials,
    known_hosts: &[],
    host_key_verifier: &RejectUnknownHosts,
};

pub struct Remote {
    _dir: TempDir,
    pub url: String,
}

impl Remote {
    pub fn with_history(messages: &[&str]) -> TestResult<Self> {
        let (dir, path, repo) = init_bare()?;
        let mut head = None;
        for (tick, message) in messages.iter().enumerate() {
            let file = format!("file-{tick}.txt");
            head = Some(commit(
                &repo,
                "refs/heads/main",
                head,
                &file,
                message,
                tick,
            )?);
        }
        if head.is_some() {
            commit(
                &repo,
                "refs/heads/feature",
                head,
                "feature.txt",
                "feature work",
                messages.len(),
            )?;
        }
        Ok(Self {
            url: format!("file://{}", path.display()),
            _dir: dir,
        })
    }
}

fn init_bare() -> TestResult<(TempDir, PathBuf, git2::Repository)> {
    gitcore_runtime::initialize()?;
    let dir = TempDir::new()?;
    let path = dir.path().canonicalize()?.join("remote.git");
    let repo = git2::Repository::init_opts(
        &path,
        RepositoryInitOptions::new().bare(true).initial_head("main"),
    )?;
    Ok((dir, path, repo))
}

fn commit(
    repo: &git2::Repository,
    reference: &str,
    parent: Option<Oid>,
    file: &str,
    message: &str,
    tick: usize,
) -> TestResult<Oid> {
    let parent = parent.map(|id| repo.find_commit(id)).transpose()?;
    let base_tree = parent.as_ref().map(Commit::tree).transpose()?;
    let mut builder = repo.treebuilder(base_tree.as_ref())?;
    builder.insert(file, repo.blob(message.as_bytes())?, 0o100_644)?;
    let tree = repo.find_tree(builder.write()?)?;
    let time = Time::new(1_700_000_000 + i64::try_from(tick)?, 0);
    let signature = Signature::new("Fixture", "fixture@example.com", &time)?;
    let parents: Vec<&Commit<'_>> = parent.iter().collect();
    Ok(repo.commit(
        Some(reference),
        &signature,
        &signature,
        message,
        &tree,
        &parents,
    )?)
}

pub struct Workspace {
    _dir: TempDir,
    pub root: PathBuf,
    pub engine: Engine,
}

impl Workspace {
    pub fn new() -> TestResult<Self> {
        gitcore_runtime::initialize()?;
        let dir = TempDir::new()?;
        let root = dir.path().canonicalize()?;
        let engine = Engine::new(&root, TransportPolicy::with_local_file_transport())?;
        Ok(Self {
            _dir: dir,
            root,
            engine,
        })
    }

    pub fn clone_remote(&self, remote: &Remote, destination: &str) -> TestResult<Repository> {
        Ok(self.engine.clone_repository(
            &remote.url,
            destination,
            &CloneOptions::default(),
            OFFLINE,
            &ignore_progress,
            &CancellationToken::new(),
        )?)
    }
}

pub fn ignore_progress(_: Progress) {}
