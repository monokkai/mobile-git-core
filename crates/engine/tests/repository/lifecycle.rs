use std::{cell::RefCell, fs, io, num::NonZeroU32, path::Path};

use assert_matches::assert_matches;
use git2::{BranchType, ConfigLevel};
use gitcore_engine::{
    CancellationToken, CloneOptions, CoreError, Engine, PathViolation, PolicyViolation,
    ProgressStage, TransportPolicy,
};
use tempfile::TempDir;

use crate::fixtures::{OFFLINE, Remote, TestResult, Workspace, ignore_progress};

fn remote_branches(path: &Path) -> TestResult<Vec<String>> {
    let repo = git2::Repository::open(path)?;
    let mut names = Vec::new();
    for entry in repo.branches(Some(BranchType::Remote))? {
        let (branch, _) = entry?;
        let name = branch.name()?.unwrap_or_default();
        if !name.ends_with("/HEAD") {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

fn head_branch(path: &Path) -> TestResult<String> {
    let repo = git2::Repository::open(path)?;
    let head = repo.head()?;
    Ok(head.shorthand().unwrap_or_default().to_owned())
}

#[test]
fn clone_checks_out_default_branch_inside_sandbox() {
    let remote = Remote::with_history(&["first", "second", "third"]).unwrap();
    let workspace = Workspace::new().unwrap();

    let repo = workspace.clone_remote(&remote, "repos/app").unwrap();

    let checkout = workspace.root.join("repos/app");
    assert_eq!(
        fs::read_to_string(checkout.join("file-2.txt")).unwrap(),
        "third"
    );
    assert!(!checkout.join("feature.txt").exists());
    assert_eq!(head_branch(&checkout).unwrap(), "main");
    assert!(repo.status().unwrap().is_empty());
    let messages: Vec<String> = repo
        .log(None, 10)
        .unwrap()
        .commits
        .into_iter()
        .map(|commit| commit.message)
        .collect();
    assert_eq!(messages, ["third", "second", "first"]);
}

#[test]
fn clone_hardens_repository_config() {
    let remote = Remote::with_history(&["first"]).unwrap();
    let workspace = Workspace::new().unwrap();
    workspace.clone_remote(&remote, "app").unwrap();

    let repo = git2::Repository::open(workspace.root.join("app")).unwrap();
    let local = repo
        .config()
        .unwrap()
        .open_level(ConfigLevel::Local)
        .unwrap();
    assert!(local.get_bool("core.protectHFS").unwrap());
    assert!(local.get_bool("core.protectNTFS").unwrap());
    assert_eq!(local.get_bool("core.symlinks").unwrap(), cfg!(unix));
}

#[test]
fn clone_enforces_transport_policy() {
    let remote = Remote::with_history(&["first"]).unwrap();
    let dir = TempDir::new().unwrap();
    let engine = Engine::new(dir.path(), TransportPolicy::default()).unwrap();

    let result = engine.clone_repository(
        &remote.url,
        "app",
        &CloneOptions::default(),
        OFFLINE,
        &ignore_progress,
        &CancellationToken::new(),
    );

    assert_matches!(
        result,
        Err(CoreError::PolicyViolation(PolicyViolation::LocalTransport))
    );
    assert!(!dir.path().join("app").exists());
}

#[test]
fn clone_confines_destination_to_sandbox() {
    let remote = Remote::with_history(&["first"]).unwrap();
    let workspace = Workspace::new().unwrap();

    for destination in ["../escape", "/tmp/escape", "", "."] {
        let result = workspace.clone_remote(&remote, destination);
        let error = result.err().unwrap().downcast::<CoreError>().unwrap();
        assert_matches!(*error, CoreError::PathViolation(_), "{destination:?}");
    }
}

#[test]
fn clone_refuses_existing_destination() {
    let remote = Remote::with_history(&["first"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let existing = workspace.root.join("app");
    fs::create_dir_all(&existing).unwrap();
    fs::write(existing.join("keep.txt"), "mine").unwrap();

    let error = workspace.clone_remote(&remote, "app").err().unwrap();

    let error = error.downcast::<CoreError>().unwrap();
    assert_matches!(*error, CoreError::Io(ref io) if io.kind() == io::ErrorKind::AlreadyExists);
    assert_eq!(
        fs::read_to_string(existing.join("keep.txt")).unwrap(),
        "mine"
    );
}

#[test]
fn clone_reports_transfer_and_checkout_progress() {
    let remote = Remote::with_history(&["first", "second", "third"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let events = RefCell::new(Vec::new());

    workspace
        .engine
        .clone_repository(
            &remote.url,
            "app",
            &CloneOptions::default(),
            OFFLINE,
            &|progress| events.borrow_mut().push(progress),
            &CancellationToken::new(),
        )
        .unwrap();

    let events = events.into_inner();
    assert!(
        events
            .iter()
            .any(|event| event.stage == ProgressStage::Receiving && event.total > 0),
        "{events:?}"
    );
    let checkout = events
        .iter()
        .rev()
        .find(|event| event.stage == ProgressStage::CheckingOut)
        .unwrap();
    assert!(checkout.total > 0, "{checkout:?}");
    assert_eq!(checkout.completed, checkout.total);
}

#[test]
fn cancelled_token_stops_clone_before_it_starts() {
    let remote = Remote::with_history(&["first"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();

    let result = workspace.engine.clone_repository(
        &remote.url,
        "app",
        &CloneOptions::default(),
        OFFLINE,
        &ignore_progress,
        &cancel,
    );

    assert_matches!(result, Err(CoreError::Cancelled));
    assert!(!workspace.root.join("app").exists());
}

#[test]
fn cancelling_mid_transfer_aborts_clone_and_cleans_up() {
    let remote = Remote::with_history(&["first", "second", "third"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let cancel = CancellationToken::new();

    let result = workspace.engine.clone_repository(
        &remote.url,
        "repos/app",
        &CloneOptions::default(),
        OFFLINE,
        &|progress| {
            if progress.stage == ProgressStage::Receiving {
                cancel.cancel();
            }
        },
        &cancel,
    );

    assert_matches!(result, Err(CoreError::Cancelled));
    assert!(!workspace.root.join("repos/app").exists());
}

#[test]
fn cancelling_during_checkout_aborts_clone_and_cleans_up() {
    let remote = Remote::with_history(&["first", "second", "third"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let cancel = CancellationToken::new();

    let result = workspace.engine.clone_repository(
        &remote.url,
        "app",
        &CloneOptions::default(),
        OFFLINE,
        &|progress| {
            if progress.stage == ProgressStage::CheckingOut {
                cancel.cancel();
            }
        },
        &cancel,
    );

    assert_matches!(result, Err(CoreError::Cancelled));
    assert!(!workspace.root.join("app").exists());
}

#[test]
fn clone_checks_out_requested_branch() {
    let remote = Remote::with_history(&["first", "second"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let options = CloneOptions {
        branch: Some("feature".to_owned()),
        ..CloneOptions::default()
    };

    workspace
        .engine
        .clone_repository(
            &remote.url,
            "app",
            &options,
            OFFLINE,
            &ignore_progress,
            &CancellationToken::new(),
        )
        .unwrap();

    let checkout = workspace.root.join("app");
    assert_eq!(head_branch(&checkout).unwrap(), "feature");
    assert!(checkout.join("feature.txt").exists());
    assert_eq!(
        remote_branches(&checkout).unwrap(),
        ["origin/feature", "origin/main"]
    );
}

#[test]
fn single_branch_clone_fetches_only_the_requested_branch() {
    let remote = Remote::with_history(&["first", "second"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let options = CloneOptions {
        branch: Some("feature".to_owned()),
        single_branch: true,
        ..CloneOptions::default()
    };

    workspace
        .engine
        .clone_repository(
            &remote.url,
            "app",
            &options,
            OFFLINE,
            &ignore_progress,
            &CancellationToken::new(),
        )
        .unwrap();

    let checkout = workspace.root.join("app");
    assert_eq!(head_branch(&checkout).unwrap(), "feature");
    assert_eq!(remote_branches(&checkout).unwrap(), ["origin/feature"]);
}

#[test]
fn single_branch_clone_defaults_to_remote_head() {
    let remote = Remote::with_history(&["first", "second"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let options = CloneOptions {
        single_branch: true,
        ..CloneOptions::default()
    };

    workspace
        .engine
        .clone_repository(
            &remote.url,
            "app",
            &options,
            OFFLINE,
            &ignore_progress,
            &CancellationToken::new(),
        )
        .unwrap();

    let checkout = workspace.root.join("app");
    assert_eq!(head_branch(&checkout).unwrap(), "main");
    assert_eq!(remote_branches(&checkout).unwrap(), ["origin/main"]);
}

#[test]
fn clone_rejects_invalid_branch_names() {
    let remote = Remote::with_history(&["first"]).unwrap();
    let workspace = Workspace::new().unwrap();

    for branch in ["*", "main:refs/heads/evil", "../main", ""] {
        let options = CloneOptions {
            branch: Some(branch.to_owned()),
            single_branch: true,
            ..CloneOptions::default()
        };
        let result = workspace.engine.clone_repository(
            &remote.url,
            "app",
            &options,
            OFFLINE,
            &ignore_progress,
            &CancellationToken::new(),
        );
        assert_matches!(result, Err(CoreError::Git(_)), "{branch:?}");
        assert!(!workspace.root.join("app").exists(), "{branch:?}");
    }
}

#[test]
fn shallow_depth_reaches_the_transport_and_failure_cleans_up() {
    let remote = Remote::with_history(&["first", "second"]).unwrap();
    let workspace = Workspace::new().unwrap();
    let options = CloneOptions {
        depth: NonZeroU32::new(1),
        ..CloneOptions::default()
    };

    let result = workspace.engine.clone_repository(
        &remote.url,
        "app",
        &options,
        OFFLINE,
        &ignore_progress,
        &CancellationToken::new(),
    );

    let error = result.err().unwrap();
    assert!(error.to_string().contains("shallow"), "{error}");
    assert!(!workspace.root.join("app").exists());
}

#[test]
fn open_returns_previously_cloned_repository() {
    let remote = Remote::with_history(&["first", "second"]).unwrap();
    let workspace = Workspace::new().unwrap();
    drop(workspace.clone_remote(&remote, "repos/app").unwrap());

    let repo = workspace.engine.open("repos/app").unwrap();

    assert_eq!(repo.log(None, 10).unwrap().commits.len(), 2);
}

#[test]
fn open_rejects_non_repositories_without_searching_upwards() {
    let remote = Remote::with_history(&["first"]).unwrap();
    let workspace = Workspace::new().unwrap();
    workspace.clone_remote(&remote, "app").unwrap();
    fs::create_dir_all(workspace.root.join("app/nested")).unwrap();
    fs::create_dir_all(workspace.root.join("plain")).unwrap();

    for path in ["app/nested", "plain", "missing"] {
        assert_matches!(
            workspace.engine.open(path),
            Err(CoreError::NotFound(_)),
            "{path:?}"
        );
    }
}

#[test]
fn open_rejects_bare_repositories() {
    let workspace = Workspace::new().unwrap();
    git2::Repository::init_bare(workspace.root.join("bare.git")).unwrap();

    assert_matches!(
        workspace.engine.open("bare.git"),
        Err(CoreError::NotFound(_))
    );
}

#[test]
fn open_rejects_git_directory_outside_sandbox() {
    let workspace = Workspace::new().unwrap();
    let outside = TempDir::new().unwrap();
    git2::Repository::init(outside.path()).unwrap();
    let linked = workspace.root.join("linked");
    fs::create_dir_all(&linked).unwrap();
    let git_dir = outside.path().canonicalize().unwrap().join(".git");
    fs::write(
        linked.join(".git"),
        format!("gitdir: {}\n", git_dir.display()),
    )
    .unwrap();

    assert_matches!(
        workspace.engine.open("linked"),
        Err(CoreError::PathViolation(PathViolation::OutsideRoot))
    );
}

#[test]
fn open_and_remove_are_confined_to_sandbox() {
    let workspace = Workspace::new().unwrap();

    for path in ["../escape", "/etc", "", "."] {
        assert_matches!(
            workspace.engine.open(path),
            Err(CoreError::PathViolation(_)),
            "{path:?}"
        );
        assert_matches!(
            workspace.engine.remove(path),
            Err(CoreError::PathViolation(_)),
            "{path:?}"
        );
    }
    assert!(workspace.root.exists());
}

#[test]
fn remove_deletes_the_repository_directory() {
    let remote = Remote::with_history(&["first"]).unwrap();
    let workspace = Workspace::new().unwrap();
    drop(workspace.clone_remote(&remote, "repos/app").unwrap());

    workspace.engine.remove("repos/app").unwrap();

    assert!(!workspace.root.join("repos/app").exists());
    assert!(workspace.root.join("repos").exists());
}
