use std::{fs, io, os::unix::fs::symlink};

use assert_matches::assert_matches;
use gitcore_engine::{CoreError, FileChange, FileStatus, PathViolation, Repository};
use tempfile::TempDir;

use crate::fixtures::{Remote, Workspace};

fn status_of(repo: &Repository) -> Vec<(String, FileChange, FileChange)> {
    let mut entries: Vec<(String, FileChange, FileChange)> = repo
        .status()
        .unwrap_or_default()
        .into_iter()
        .map(
            |FileStatus {
                 path,
                 index,
                 worktree,
             }| (path, index, worktree),
        )
        .collect();
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    entries
}

fn entry(path: &str, index: FileChange, worktree: FileChange) -> (String, FileChange, FileChange) {
    (path.to_owned(), index, worktree)
}

#[test]
fn status_reports_index_and_worktree_changes() {
    let remote = Remote::with_history(&["first", "second"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let repo = workspace.clone_remote(&remote, "app").unwrap();

    repo.write_file("file-0.txt", b"changed").unwrap();
    fs::remove_file(workspace.root.join("app/file-1.txt")).unwrap();
    repo.write_file("new.txt", b"untracked").unwrap();
    repo.write_file("staged.txt", b"staged").unwrap();
    repo.stage_file("staged.txt").unwrap();

    assert_eq!(
        status_of(&repo),
        [
            entry("file-0.txt", FileChange::Unmodified, FileChange::Modified),
            entry("file-1.txt", FileChange::Unmodified, FileChange::Deleted),
            entry("new.txt", FileChange::Unmodified, FileChange::Untracked),
            entry("staged.txt", FileChange::Added, FileChange::Unmodified),
        ]
    );
}

#[test]
fn files_round_trip_inside_worktree() {
    let remote = Remote::with_history(&["first"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let repo = workspace.clone_remote(&remote, "app").unwrap();

    repo.write_file("src/nested/lib.rs", b"pub fn answer() {}\n")
        .unwrap();

    assert_eq!(
        repo.read_file("src/nested/lib.rs").unwrap(),
        b"pub fn answer() {}\n"
    );
    assert_eq!(repo.read_file("file-0.txt").unwrap(), b"first");
}

#[test]
fn file_access_rejects_git_directory_and_escapes() {
    let remote = Remote::with_history(&["first"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let repo = workspace.clone_remote(&remote, "app").unwrap();

    assert_matches!(
        repo.read_file(".git/config"),
        Err(CoreError::PathViolation(PathViolation::GitDirectory))
    );
    assert_matches!(
        repo.write_file(".git/hooks/post-checkout", b"#!/bin/sh"),
        Err(CoreError::PathViolation(PathViolation::GitDirectory))
    );
    assert_matches!(
        repo.write_file("../escape.txt", b"x"),
        Err(CoreError::PathViolation(PathViolation::ParentComponent))
    );
    assert_matches!(
        repo.read_file("missing.txt"),
        Err(CoreError::Io(ref error)) if error.kind() == io::ErrorKind::NotFound
    );
    assert!(!workspace.root.join("escape.txt").exists());
}

#[test]
fn stage_and_unstage_move_changes_between_index_and_worktree() {
    let remote = Remote::with_history(&["first"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let repo = workspace.clone_remote(&remote, "app").unwrap();
    repo.write_file("file-0.txt", b"changed").unwrap();

    repo.stage_file("file-0.txt").unwrap();
    assert_eq!(
        status_of(&repo),
        [entry(
            "file-0.txt",
            FileChange::Modified,
            FileChange::Unmodified
        )]
    );

    repo.unstage_file("file-0.txt").unwrap();
    assert_eq!(
        status_of(&repo),
        [entry(
            "file-0.txt",
            FileChange::Unmodified,
            FileChange::Modified
        )]
    );
}

#[test]
fn unstaging_treats_paths_literally_not_as_globs() {
    let remote = Remote::with_history(&["first"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let repo = workspace.clone_remote(&remote, "app").unwrap();
    for path in ["a1.txt", "a2.txt", "a*.txt"] {
        repo.write_file(path, b"x").unwrap();
        repo.stage_file(path).unwrap();
    }

    repo.unstage_file("a*.txt").unwrap();

    assert_eq!(
        status_of(&repo),
        [
            entry("a*.txt", FileChange::Unmodified, FileChange::Untracked),
            entry("a1.txt", FileChange::Added, FileChange::Unmodified),
            entry("a2.txt", FileChange::Added, FileChange::Unmodified),
        ]
    );
}

#[test]
fn staging_a_deleted_file_records_the_deletion() {
    let remote = Remote::with_history(&["first"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let repo = workspace.clone_remote(&remote, "app").unwrap();
    fs::remove_file(workspace.root.join("app/file-0.txt")).unwrap();

    repo.stage_file("file-0.txt").unwrap();

    assert_eq!(
        status_of(&repo),
        [entry(
            "file-0.txt",
            FileChange::Deleted,
            FileChange::Unmodified
        )]
    );
}

#[test]
fn staging_rejects_git_directory_and_symlinked_escapes() {
    let remote = Remote::with_history(&["first"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let repo = workspace.clone_remote(&remote, "app").unwrap();
    let outside = TempDir::new().unwrap();
    fs::write(outside.path().join("secret"), "token").unwrap();
    symlink(outside.path(), workspace.root.join("app/outside")).unwrap();

    assert_matches!(
        repo.stage_file("outside/secret"),
        Err(CoreError::PathViolation(PathViolation::OutsideRoot))
    );
    assert_matches!(
        repo.stage_file(".git/config"),
        Err(CoreError::PathViolation(PathViolation::GitDirectory))
    );
    assert_matches!(
        repo.unstage_file("../file-0.txt"),
        Err(CoreError::PathViolation(PathViolation::ParentComponent))
    );
}

#[test]
fn unstaging_in_unborn_repository_removes_the_index_entry() {
    let remote = Remote::with_history(&[]).unwrap();
    let workspace = Workspace::new().unwrap();
    let repo = workspace.clone_remote(&remote, "app").unwrap();
    repo.write_file("notes.txt", b"draft").unwrap();
    repo.stage_file("notes.txt").unwrap();

    repo.unstage_file("notes.txt").unwrap();

    assert_eq!(
        status_of(&repo),
        [entry(
            "notes.txt",
            FileChange::Unmodified,
            FileChange::Untracked
        )]
    );
}
