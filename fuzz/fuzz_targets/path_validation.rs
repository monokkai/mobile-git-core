#![no_main]

use std::{fs, os::unix::fs::symlink, path::PathBuf, sync::LazyLock};

use gitcore_engine::{RepoPath, Sandbox};
use libfuzzer_sys::fuzz_target;
use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
    root: PathBuf,
    workdir: PathBuf,
    sandbox: Sandbox,
}

static FIXTURE: LazyLock<Fixture> = LazyLock::new(|| {
    let dir = TempDir::new().expect("temporary directory");
    let base = dir
        .path()
        .canonicalize()
        .expect("canonical temporary directory");
    let root = base.join("root");
    let outside = base.join("outside");
    let workdir = root.join("repo");
    fs::create_dir_all(workdir.join(".git")).expect("git directory");
    fs::create_dir_all(workdir.join("src")).expect("source directory");
    fs::create_dir_all(&outside).expect("outside directory");
    symlink(&outside, root.join("escape")).expect("escaping symlink");
    symlink(&root, root.join("root-link")).expect("root symlink");
    symlink(workdir.join(".git"), workdir.join("alias")).expect("git alias symlink");
    symlink(&outside, workdir.join("escape")).expect("workdir escaping symlink");
    let sandbox = Sandbox::new(&root).expect("sandbox");
    Fixture {
        _dir: dir,
        root,
        workdir,
        sandbox,
    }
});

fuzz_target!(|input: &str| {
    let fixture = &*FIXTURE;
    if let Ok(resolved) = fixture.sandbox.resolve(input) {
        assert!(resolved.starts_with(&fixture.root) && resolved != fixture.root);
    }
    if let Ok(path) = RepoPath::parse(input) {
        let normalized = path.as_str();
        assert!(!normalized.starts_with('/'));
        assert!(
            normalized
                .split('/')
                .all(|component| !matches!(component, "" | "." | ".."))
        );
        assert_eq!(RepoPath::parse(normalized).as_ref(), Ok(&path));
        if let Ok(resolved) = path.resolve(&fixture.workdir) {
            assert!(resolved.starts_with(&fixture.workdir) && resolved != fixture.workdir);
            assert!(!resolved.starts_with(fixture.workdir.join(".git")));
        }
    }
});
