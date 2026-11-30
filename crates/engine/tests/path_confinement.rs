use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};

use assert_matches::assert_matches;
use gitcore_engine::{CoreError, PathViolation, RepoPath, Sandbox};
use proptest::prelude::*;
use tempfile::TempDir;

struct Fixture {
    _root_dir: TempDir,
    _outside_dir: TempDir,
    root: PathBuf,
    sandbox: Sandbox,
}

impl Fixture {
    fn new() -> Self {
        let root_dir = TempDir::new().unwrap();
        let outside_dir = TempDir::new().unwrap();
        let root = root_dir.path().canonicalize().unwrap();
        let outside = outside_dir.path().canonicalize().unwrap();

        fs::create_dir_all(root.join("repo/.git")).unwrap();
        fs::create_dir_all(root.join("repo/src")).unwrap();
        fs::write(root.join("repo/.git/config"), "").unwrap();
        fs::write(root.join("repo/src/main.rs"), "").unwrap();
        fs::write(outside.join("secret"), "").unwrap();
        symlink(&outside, root.join("escape")).unwrap();
        symlink(root.join("repo/src"), root.join("inside-link")).unwrap();
        symlink(&root, root.join("root-link")).unwrap();
        symlink(outside.join("missing"), root.join("dangling")).unwrap();
        symlink(root.join("repo/.git"), root.join("repo/git-alias")).unwrap();
        symlink(&outside, root.join("repo/escape")).unwrap();

        let sandbox = Sandbox::new(&root).unwrap();
        Self {
            _root_dir: root_dir,
            _outside_dir: outside_dir,
            root,
            sandbox,
        }
    }

    fn workdir(&self) -> PathBuf {
        self.root.join("repo")
    }
}

fn path_violation(result: Result<PathBuf, CoreError>) -> PathViolation {
    match result {
        Err(CoreError::PathViolation(violation)) => violation,
        other => panic!("expected a path violation, got {other:?}"),
    }
}

#[test]
fn sandbox_resolves_existing_and_missing_paths_inside_root() {
    let fixture = Fixture::new();

    assert_eq!(
        fixture.sandbox.resolve("repo/src/main.rs").unwrap(),
        fixture.root.join("repo/src/main.rs")
    );
    assert_eq!(
        fixture.sandbox.resolve("./repos//new-clone/").unwrap(),
        fixture.root.join("repos/new-clone")
    );
    assert_eq!(
        fixture.sandbox.resolve("inside-link/main.rs").unwrap(),
        fixture.root.join("repo/src/main.rs")
    );
}

#[test]
fn sandbox_rejects_lexically_unsafe_paths() {
    let fixture = Fixture::new();
    let cases = [
        ("", PathViolation::Empty),
        (".", PathViolation::Empty),
        ("./", PathViolation::Empty),
        ("/etc/passwd", PathViolation::Absolute),
        ("/", PathViolation::Absolute),
        ("..", PathViolation::ParentComponent),
        ("../outside", PathViolation::ParentComponent),
        ("repo/../../outside", PathViolation::ParentComponent),
        ("repo/src/..", PathViolation::ParentComponent),
        ("repo\0/x", PathViolation::ForbiddenCharacter),
        ("..\\outside", PathViolation::ForbiddenCharacter),
    ];

    for (input, expected) in cases {
        assert_eq!(
            path_violation(fixture.sandbox.resolve(input)),
            expected,
            "{input:?}"
        );
    }
}

#[test]
fn sandbox_rejects_symlinks_leaving_root() {
    let fixture = Fixture::new();
    let cases = [
        ("escape", PathViolation::OutsideRoot),
        ("escape/secret", PathViolation::OutsideRoot),
        ("escape/new-file", PathViolation::OutsideRoot),
        ("root-link", PathViolation::OutsideRoot),
        ("dangling", PathViolation::DanglingSymlink),
        ("dangling/child", PathViolation::DanglingSymlink),
    ];

    for (input, expected) in cases {
        assert_eq!(
            path_violation(fixture.sandbox.resolve(input)),
            expected,
            "{input:?}"
        );
    }
}

#[test]
fn sandbox_requires_existing_directory_root() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("file");
    fs::write(&file, "").unwrap();

    assert_matches!(Sandbox::new(dir.path().join("missing")), Err(CoreError::Io(_)));
    assert_matches!(Sandbox::new(&file), Err(CoreError::Io(_)));
}

#[test]
fn repo_path_normalizes_relative_paths() {
    let cases = [
        ("src/main.rs", "src/main.rs"),
        ("./src//main.rs/", "src/main.rs"),
        (".gitignore", ".gitignore"),
        (".github/workflows/ci.yml", ".github/workflows/ci.yml"),
        ("docs/.gitkeep", "docs/.gitkeep"),
        (".gitmodules", ".gitmodules"),
    ];

    for (input, normalized) in cases {
        assert_eq!(RepoPath::parse(input).unwrap().as_str(), normalized, "{input:?}");
    }
}

#[test]
fn repo_path_rejects_git_directory_in_any_spelling() {
    let cases = [
        ".git",
        ".git/config",
        "vendor/lib/.git/hooks/pre-commit",
        ".GIT/config",
        ".Git/HEAD",
        ".git./config",
        ".git /config",
        ".git::$INDEX_ALLOCATION/config",
        "GIT~1/config",
        ".g\u{200c}it/config",
        "\u{feff}.git/config",
    ];

    for input in cases {
        assert_eq!(
            RepoPath::parse(input),
            Err(PathViolation::GitDirectory),
            "{input:?}"
        );
    }
}

#[test]
fn repo_path_resolves_inside_workdir() {
    let fixture = Fixture::new();

    assert_eq!(
        RepoPath::parse("src/main.rs")
            .unwrap()
            .resolve(&fixture.workdir())
            .unwrap(),
        fixture.root.join("repo/src/main.rs")
    );
    assert_eq!(
        RepoPath::parse("src/new.rs")
            .unwrap()
            .resolve(&fixture.workdir())
            .unwrap(),
        fixture.root.join("repo/src/new.rs")
    );
}

#[test]
fn repo_path_rejects_symlinks_into_git_dir_or_outside() {
    let fixture = Fixture::new();
    let cases = [
        ("git-alias/config", PathViolation::GitDirectory),
        ("git-alias", PathViolation::GitDirectory),
        ("escape/secret", PathViolation::OutsideRoot),
    ];

    for (input, expected) in cases {
        let resolved = RepoPath::parse(input).unwrap().resolve(&fixture.workdir());
        assert_eq!(path_violation(resolved), expected, "{input:?}");
    }
}

fn component() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(String::new()),
        Just(".".to_owned()),
        Just("..".to_owned()),
        Just(".git".to_owned()),
        Just(".GIT".to_owned()),
        Just("escape".to_owned()),
        Just("dangling".to_owned()),
        Just("root-link".to_owned()),
        Just("inside-link".to_owned()),
        Just("git-alias".to_owned()),
        Just("repo".to_owned()),
        Just("src".to_owned()),
        "[a-z]{1,6}",
    ]
}

fn user_path() -> impl Strategy<Value = String> {
    (any::<bool>(), prop::collection::vec(component(), 0..6)).prop_map(|(absolute, parts)| {
        let joined = parts.join("/");
        if absolute { format!("/{joined}") } else { joined }
    })
}

fn is_inside(path: &Path, base: &Path) -> bool {
    path.starts_with(base) && path != base
}

#[test]
fn sandbox_resolution_never_leaves_root() {
    let fixture = Fixture::new();
    proptest!(|(input in user_path())| {
        let components: Vec<&str> = input.split('/').collect();
        let traverses = components.contains(&"..") || input.starts_with('/');
        let crosses_unsafe_link = components
            .iter()
            .any(|part| matches!(*part, "escape" | "dangling" | "root-link"));

        match fixture.sandbox.resolve(&input) {
            Ok(resolved) => {
                prop_assert!(is_inside(&resolved, &fixture.root), "{input:?} -> {resolved:?}");
                prop_assert!(!traverses, "{input:?} -> {resolved:?}");
                prop_assert!(!crosses_unsafe_link, "{input:?} -> {resolved:?}");
            }
            Err(error) => prop_assert!(matches!(error, CoreError::PathViolation(_) | CoreError::Io(_))),
        }
    });
}

#[test]
fn repo_path_resolution_stays_in_workdir_and_out_of_git_dir() {
    let fixture = Fixture::new();
    let workdir = fixture.workdir();
    let git_dir = workdir.join(".git");
    proptest!(|(input in user_path())| {
        let names_git_dir = input
            .split('/')
            .any(|part| part.eq_ignore_ascii_case(".git"));
        match RepoPath::parse(&input) {
            Ok(path) => {
                prop_assert!(!names_git_dir, "{input:?}");
                if let Ok(resolved) = path.resolve(&workdir) {
                    prop_assert!(is_inside(&resolved, &workdir), "{input:?} -> {resolved:?}");
                    prop_assert!(!resolved.starts_with(&git_dir), "{input:?} -> {resolved:?}");
                }
            }
            Err(_) => {}
        }
    });
}
