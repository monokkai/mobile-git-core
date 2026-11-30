use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
};

use thiserror::Error;

use crate::CoreError;

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum PathViolation {
    #[error("the path is empty")]
    Empty,
    #[error("absolute paths are not allowed")]
    Absolute,
    #[error("parent directory components are not allowed")]
    ParentComponent,
    #[error("the path contains a forbidden character")]
    ForbiddenCharacter,
    #[error("paths inside .git are not allowed")]
    GitDirectory,
    #[error("the path resolves outside the allowed root")]
    OutsideRoot,
    #[error("the path goes through a dangling symbolic link")]
    DanglingSymlink,
}

#[derive(Clone, Debug)]
pub struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    pub fn new(root: impl AsRef<Path>) -> Result<Self, CoreError> {
        let root = root.as_ref().canonicalize()?;
        if !root.is_dir() {
            return Err(io::Error::from(io::ErrorKind::NotADirectory).into());
        }
        Ok(Self { root })
    }

    pub fn resolve(&self, path: &str) -> Result<PathBuf, CoreError> {
        confine(&self.root, &RelativePath::parse(path)?)
    }

    pub(crate) fn contains(&self, path: &Path) -> bool {
        path.starts_with(&self.root) && path != self.root
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoPath(RelativePath);

impl RepoPath {
    pub fn parse(input: &str) -> Result<Self, PathViolation> {
        let relative = RelativePath::parse(input)?;
        if relative.components().any(is_git_dir_name) {
            return Err(PathViolation::GitDirectory);
        }
        Ok(Self(relative))
    }

    pub fn as_str(&self) -> &str {
        &self.0.0
    }

    pub(crate) fn parent(&self) -> Option<Self> {
        let (parent, _) = self.0.0.rsplit_once('/')?;
        Some(Self(RelativePath(parent.to_owned())))
    }

    pub fn resolve(&self, workdir: &Path) -> Result<PathBuf, CoreError> {
        let workdir = workdir.canonicalize()?;
        let resolved = confine(&workdir, &self.0)?;
        let enters_git_dir = resolved
            .strip_prefix(&workdir)
            .map_err(|_| PathViolation::OutsideRoot)?
            .components()
            .any(|component| is_git_dir_name(&component.as_os_str().to_string_lossy()));
        if enters_git_dir {
            return Err(PathViolation::GitDirectory.into());
        }
        Ok(resolved)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RelativePath(String);

impl RelativePath {
    fn parse(input: &str) -> Result<Self, PathViolation> {
        if input.starts_with('/') {
            return Err(PathViolation::Absolute);
        }
        if input.contains(['\0', '\\']) {
            return Err(PathViolation::ForbiddenCharacter);
        }
        let mut components = Vec::new();
        for component in input.split('/') {
            match component {
                "" | "." => {}
                ".." => return Err(PathViolation::ParentComponent),
                name => components.push(name),
            }
        }
        if components.is_empty() {
            return Err(PathViolation::Empty);
        }
        Ok(Self(components.join("/")))
    }

    fn components(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }
}

fn confine(root: &Path, relative: &RelativePath) -> Result<PathBuf, CoreError> {
    let mut existing = root.join(&relative.0);
    let mut missing: Vec<OsString> = Vec::new();
    loop {
        match fs::symlink_metadata(&existing) {
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let name = existing
                    .file_name()
                    .ok_or(PathViolation::OutsideRoot)?
                    .to_owned();
                missing.push(name);
                existing.pop();
            }
            Err(error) => return Err(error.into()),
        }
    }
    let mut resolved = existing
        .canonicalize()
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => CoreError::from(PathViolation::DanglingSymlink),
            _ => CoreError::from(error),
        })?;
    resolved.extend(missing.iter().rev());
    if !resolved.starts_with(root) || resolved == root {
        return Err(PathViolation::OutsideRoot.into());
    }
    Ok(resolved)
}

fn is_git_dir_name(component: &str) -> bool {
    let visible: String = component
        .chars()
        .filter(|c| !is_hfs_ignorable(*c))
        .collect();
    let without_stream = visible
        .split_once(':')
        .map_or(visible.as_str(), |(name, _)| name);
    let name = without_stream.trim_end_matches(['.', ' ']);
    name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case("git~1")
}

fn is_hfs_ignorable(c: char) -> bool {
    matches!(
        c,
        '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}'
    )
}
