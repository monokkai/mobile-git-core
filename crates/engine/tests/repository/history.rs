use std::path::Path;

use assert_matches::assert_matches;
use git2::IndexEntry;
use gitcore_engine::{Author, CoreError, LogCursor};

use crate::fixtures::{Remote, TestResult, Workspace};

fn author() -> Author {
    Author {
        name: "Ada Lovelace".to_owned(),
        email: "ada@example.com".to_owned(),
    }
}

fn conflict_index_entry(workdir: &Path, path: &str) -> TestResult<()> {
    let repo = git2::Repository::open(workdir)?;
    let mut index = repo.index()?;
    let resolved = index
        .get_path(Path::new(path), 0)
        .ok_or("missing index entry")?;
    index.remove_path(Path::new(path))?;
    for stage in 1..=3_u16 {
        index.add(&IndexEntry {
            ctime: resolved.ctime,
            mtime: resolved.mtime,
            dev: resolved.dev,
            ino: resolved.ino,
            mode: resolved.mode,
            uid: resolved.uid,
            gid: resolved.gid,
            file_size: resolved.file_size,
            id: resolved.id,
            flags: (resolved.flags & !0x3000) | (stage << 12),
            flags_extended: resolved.flags_extended,
            path: resolved.path.clone(),
        })?;
    }
    index.write()?;
    Ok(())
}

#[test]
fn commit_records_staged_changes_on_top_of_head() {
    let remote = Remote::with_history(&["first", "second"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let repo = workspace.clone_remote(&remote, "app").unwrap();
    repo.write_file("notes.txt", b"hello").unwrap();
    repo.stage_file("notes.txt").unwrap();

    let id = repo.commit("Add notes", &author()).unwrap();

    let commits = repo.log(None, 10).unwrap().commits;
    assert_eq!(commits.len(), 3);
    assert_eq!(commits[0].id, id);
    assert_eq!(commits[0].message, "Add notes");
    assert_eq!(commits[0].author, author());
    assert_eq!(commits[1].message, "second");
    assert!(repo.status().unwrap().is_empty());
}

#[test]
fn commit_in_unborn_repository_creates_root_commit() {
    let remote = Remote::with_history(&[]).unwrap();
    let workspace = Workspace::new().unwrap();
    let repo = workspace.clone_remote(&remote, "app").unwrap();
    repo.write_file("readme.md", b"# app").unwrap();
    repo.stage_file("readme.md").unwrap();

    let id = repo.commit("Initial commit", &author()).unwrap();

    let commits = repo.log(None, 10).unwrap().commits;
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].id, id);
}

#[test]
fn commit_with_conflicted_index_is_a_conflict() {
    let remote = Remote::with_history(&["first"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let repo = workspace.clone_remote(&remote, "app").unwrap();
    conflict_index_entry(&workspace.root.join("app"), "file-0.txt").unwrap();

    assert_matches!(
        repo.commit("Resolve", &author()),
        Err(CoreError::Conflict(_))
    );
}

#[test]
fn log_pages_through_history_from_a_pinned_head() {
    let remote = Remote::with_history(&["m1", "m2", "m3", "m4", "m5"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let repo = workspace.clone_remote(&remote, "app").unwrap();
    let messages = |commits: Vec<gitcore_engine::CommitInfo>| -> Vec<String> {
        commits.into_iter().map(|commit| commit.message).collect()
    };

    let first = repo.log(None, 2).unwrap();
    assert_eq!(messages(first.commits), ["m5", "m4"]);

    repo.write_file("later.txt", b"later").unwrap();
    repo.stage_file("later.txt").unwrap();
    repo.commit("m6", &author()).unwrap();

    let second = repo.log(first.next.as_ref(), 2).unwrap();
    assert_eq!(messages(second.commits), ["m3", "m2"]);

    let third = repo.log(second.next.as_ref(), 2).unwrap();
    assert_eq!(messages(third.commits), ["m1"]);
    assert_eq!(third.next, None);
}

#[test]
fn log_of_unborn_repository_is_empty() {
    let remote = Remote::with_history(&[]).unwrap();
    let workspace = Workspace::new().unwrap();
    let repo = workspace.clone_remote(&remote, "app").unwrap();

    let page = repo.log(None, 10).unwrap();

    assert!(page.commits.is_empty());
    assert_eq!(page.next, None);
}

#[test]
fn log_cursor_round_trips_through_its_parts() {
    let remote = Remote::with_history(&["m1", "m2", "m3"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let repo = workspace.clone_remote(&remote, "app").unwrap();
    let cursor = repo.log(None, 1).unwrap().next.unwrap();

    let rebuilt = LogCursor::new(&cursor.head(), cursor.offset()).unwrap();

    assert_eq!(rebuilt, cursor);
    assert_eq!(repo.log(Some(&rebuilt), 5).unwrap().commits.len(), 2);
    assert_matches!(LogCursor::new("not-an-oid", 0), Err(CoreError::Git(_)));
}
