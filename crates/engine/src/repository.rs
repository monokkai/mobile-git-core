use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
};

use git2::{ErrorCode, IndexEntry, IndexTime, ObjectType, Status, StatusOptions};

use crate::{CoreError, PathViolation, RepoPath, Sandbox};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileChange {
    Unmodified,
    Added,
    Modified,
    Deleted,
    TypeChanged,
    Untracked,
    Conflicted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileStatus {
    pub path: String,
    pub index: FileChange,
    pub worktree: FileChange,
}

pub struct Repository {
    pub(crate) repo: git2::Repository,
    workdir: PathBuf,
}

impl fmt::Debug for Repository {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Repository")
            .field("workdir", &self.workdir)
            .finish_non_exhaustive()
    }
}

impl Repository {
    pub(crate) fn new(repo: git2::Repository, sandbox: &Sandbox) -> Result<Self, CoreError> {
        let workdir = repo
            .workdir()
            .ok_or_else(|| CoreError::NotFound("repository has no working tree".to_owned()))?
            .canonicalize()?;
        let git_dir = repo.path().canonicalize()?;
        if !sandbox.contains(&workdir) || !sandbox.contains(&git_dir) {
            return Err(PathViolation::OutsideRoot.into());
        }
        Ok(Self { repo, workdir })
    }

    pub fn status(&self) -> Result<Vec<FileStatus>, CoreError> {
        let mut options = StatusOptions::new();
        options
            .include_untracked(true)
            .recurse_untracked_dirs(true)
            .include_ignored(false);
        let statuses = self.repo.statuses(Some(&mut options))?;
        Ok(statuses
            .iter()
            .map(|entry| FileStatus {
                path: String::from_utf8_lossy(entry.path_bytes()).into_owned(),
                index: index_change(entry.status()),
                worktree: worktree_change(entry.status()),
            })
            .collect())
    }

    pub fn read_file(&self, path: &str) -> Result<Vec<u8>, CoreError> {
        let target = RepoPath::parse(path)?.resolve(&self.workdir)?;
        Ok(fs::read(target)?)
    }

    pub fn write_file(&self, path: &str, contents: &[u8]) -> Result<(), CoreError> {
        let target = RepoPath::parse(path)?.resolve(&self.workdir)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(target, contents)?;
        Ok(())
    }

    pub fn stage_file(&self, path: &str) -> Result<(), CoreError> {
        let path = RepoPath::parse(path)?;
        if let Some(parent) = path.parent() {
            parent.resolve(&self.workdir)?;
        }
        let relative = Path::new(path.as_str());
        let mut index = self.index()?;
        match fs::symlink_metadata(self.workdir.join(relative)) {
            Ok(_) => index.add_path(relative)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => index.remove_path(relative)?,
            Err(error) => return Err(error.into()),
        }
        index.write()?;
        Ok(())
    }

    pub fn unstage_file(&self, path: &str) -> Result<(), CoreError> {
        let path = RepoPath::parse(path)?;
        let relative = Path::new(path.as_str());
        let head_entry = match self.head_commit()? {
            Some(head) => head
                .tree()?
                .get_path(relative)
                .ok()
                .filter(|entry| entry.kind() != Some(ObjectType::Tree)),
            None => None,
        };
        let mut index = self.index()?;
        match head_entry {
            Some(entry) => index.add(&IndexEntry {
                ctime: IndexTime::new(0, 0),
                mtime: IndexTime::new(0, 0),
                dev: 0,
                ino: 0,
                mode: u32::try_from(entry.filemode()).unwrap_or_default(),
                uid: 0,
                gid: 0,
                file_size: 0,
                id: entry.id(),
                flags: 0,
                flags_extended: 0,
                path: path.as_str().as_bytes().to_vec(),
            })?,
            None => index.remove_path(relative)?,
        }
        index.write()?;
        Ok(())
    }

    pub(crate) fn index(&self) -> Result<git2::Index, CoreError> {
        let mut index = self.repo.index()?;
        index.read(false)?;
        Ok(index)
    }

    pub(crate) fn head_commit(&self) -> Result<Option<git2::Commit<'_>>, CoreError> {
        match self.repo.head() {
            Ok(head) => Ok(Some(head.peel_to_commit()?)),
            Err(error) if error.code() == ErrorCode::UnbornBranch => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

fn index_change(status: Status) -> FileChange {
    if status.is_conflicted() {
        FileChange::Conflicted
    } else if status.is_index_new() {
        FileChange::Added
    } else if status.is_index_modified() {
        FileChange::Modified
    } else if status.is_index_deleted() {
        FileChange::Deleted
    } else if status.is_index_typechange() {
        FileChange::TypeChanged
    } else {
        FileChange::Unmodified
    }
}

fn worktree_change(status: Status) -> FileChange {
    if status.is_conflicted() {
        FileChange::Conflicted
    } else if status.is_wt_new() {
        FileChange::Untracked
    } else if status.is_wt_modified() {
        FileChange::Modified
    } else if status.is_wt_deleted() {
        FileChange::Deleted
    } else if status.is_wt_typechange() {
        FileChange::TypeChanged
    } else {
        FileChange::Unmodified
    }
}
