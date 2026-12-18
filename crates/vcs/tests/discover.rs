//! Repository discovery: plain repos, linked worktrees, submodules, separate git dirs.

mod common;

use std::fs;

use common::*;
use vcs::{GitStatus, RepoKind, discover_uncached, repo_for};

#[test]
fn plain_repository() {
    if real_git().is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo_with(tmp.path(), &[("src/lib.rs", "x\n")]);
    let canon = fs::canonicalize(&dir).unwrap();
    let r = repo_for(&dir.join("src")).unwrap();
    assert_eq!(r.work_tree(), canon);
    assert_eq!(r.git_dir(), canon.join(".git"));
    assert_eq!(r.common_dir(), canon.join(".git"));
    assert_eq!(r.kind(), RepoKind::Main);
    // A file path works too.
    assert_eq!(repo_for(&dir.join("src/lib.rs")).unwrap(), r);
    // Inside .git is not a work tree.
    assert!(discover_uncached(&dir.join(".git")).is_none());
    assert!(discover_uncached(&dir.join(".git/refs")).is_none());
    // Outside any repository / missing paths.
    assert!(discover_uncached(tmp.path()).is_none());
    assert!(discover_uncached(&tmp.path().join("missing")).is_none());
    // A symlink into the work tree resolves to the canonical repository.
    std::os::unix::fs::symlink(dir.join("src"), tmp.path().join("link")).unwrap();
    assert_eq!(discover_uncached(&tmp.path().join("link")).unwrap(), r);
    assert_eq!(
        r.relative_path(&canon.join("src")).unwrap(),
        std::path::Path::new("src")
    );
    assert!(r.relative_path(&canon.join(".git/x")).is_none());

    // Watch paths and event filtering.
    let dirs = r.watch_dirs();
    assert!(
        dirs.iter()
            .any(|d| d.path == canon.join(".git") && !d.recursive)
    );
    assert!(
        dirs.iter()
            .any(|d| d.path == canon.join(".git/refs/heads") && d.recursive)
    );
    assert!(r.is_relevant_change(&canon.join(".git/index")));
    assert!(r.is_relevant_change(&canon.join(".git/HEAD")));
    assert!(r.is_relevant_change(&canon.join(".git/refs/heads/feature/x")));
    assert!(!r.is_relevant_change(&canon.join(".git/index.lock")));
    assert!(!r.is_relevant_change(&canon.join(".git/objects/ab/cdef")));
}

#[test]
fn stray_dot_git_folder_is_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("p/.git")).unwrap(); // no HEAD: not a repository
    fs::create_dir_all(tmp.path().join("p/q")).unwrap();
    assert!(discover_uncached(&tmp.path().join("p/q")).is_none());
}

#[test]
fn cache_expires_and_can_be_cleared() {
    if real_git().is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let plain = tmp.path().join("later");
    fs::create_dir(&plain).unwrap();
    assert!(repo_for(&plain).is_none());
    git(&plain, &["init", "-q"]);
    assert!(repo_for(&plain).is_none(), "cached negative result");
    vcs::forget_cached_repos();
    assert!(repo_for(&plain).is_some());
}

#[test]
fn linked_worktree() {
    let Some(real) = real_git() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo_with(tmp.path(), &[("a.txt", "a\n")]);
    git(&dir, &["worktree", "add", "-q", "-b", "feature", "../wt"]);
    let wt = tmp.path().join("wt");
    let r = discover_uncached(&wt).unwrap();
    let canon_main = fs::canonicalize(&dir).unwrap();
    assert_eq!(r.kind(), RepoKind::LinkedWorktree);
    assert_eq!(r.work_tree(), fs::canonicalize(&wt).unwrap());
    assert_eq!(r.common_dir(), canon_main.join(".git"));
    assert_eq!(r.git_dir(), canon_main.join(".git/worktrees/wt"));
    assert!(
        r.watch_dirs()
            .iter()
            .any(|d| d.path == canon_main.join(".git"))
    );

    write(&wt.join("a.txt"), "changed in worktree\n");
    let cfg = config_with(wrapper(tmp.path(), &real, ""));
    let st = vcs::status_blocking(&r, &wt, &cfg).unwrap();
    assert_eq!(st.status_of("a.txt".as_ref()), GitStatus::Modified);
    assert_eq!(st.branch.label(), Some("feature"));
    // The main work tree is unaffected.
    let main = vcs::status_blocking(&discover_uncached(&dir).unwrap(), &dir, &cfg).unwrap();
    assert_eq!(main.status_of("a.txt".as_ref()), GitStatus::Clean);
}

#[test]
fn submodule() {
    let Some(real) = real_git() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let lib = tmp.path().join("lib");
    fs::create_dir(&lib).unwrap();
    git(&lib, &["init", "-q"]);
    write(&lib.join("l.txt"), "l\n");
    git(&lib, &["add", "-A"]);
    git(&lib, &["commit", "-qm", "lib"]);
    let dir = repo_with(tmp.path(), &[("top.txt", "t\n")]);
    git(
        &dir,
        &["submodule", "add", "-q", lib.to_str().unwrap(), "deps/lib"],
    );
    git(&dir, &["commit", "-qm", "add submodule"]);

    let sub = dir.join("deps/lib");
    let r = discover_uncached(&sub).unwrap();
    let canon = fs::canonicalize(&dir).unwrap();
    assert_eq!(r.kind(), RepoKind::Submodule);
    assert_eq!(r.work_tree(), fs::canonicalize(&sub).unwrap());
    assert_eq!(r.git_dir(), canon.join(".git/modules/deps/lib"));
    // The superproject is found for its own folders.
    assert_eq!(
        discover_uncached(&dir.join("deps")).unwrap().work_tree(),
        canon
    );

    let cfg = config_with(wrapper(tmp.path(), &real, ""));
    // Uncommitted edits inside the submodule show inside it...
    write(&sub.join("l.txt"), "edited\n");
    let st = vcs::status_blocking(&r, &sub, &cfg).unwrap();
    assert_eq!(st.status_of("l.txt".as_ref()), GitStatus::Modified);
    // ...but not in the superproject (`--ignore-submodules=dirty`): only a moved submodule
    // commit marks it there.
    let sup = discover_uncached(&dir).unwrap();
    let st = vcs::status_blocking(&sup, &dir.join("deps"), &cfg).unwrap();
    assert_eq!(st.status_of("lib".as_ref()), GitStatus::Clean);
    git(&sub, &["commit", "-qam", "move submodule"]);
    let st = vcs::status_blocking(&sup, &dir.join("deps"), &cfg).unwrap();
    assert_eq!(st.status_of("lib".as_ref()), GitStatus::Modified);
    let st = vcs::status_blocking(&sup, &dir, &cfg).unwrap();
    assert_eq!(st.status_of("deps".as_ref()), GitStatus::Modified);
}

#[test]
fn separate_git_dir() {
    if real_git().is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let wt = tmp.path().join("work");
    fs::create_dir(&wt).unwrap();
    git(
        &wt,
        &[
            "init",
            "-q",
            "--separate-git-dir",
            tmp.path().join("store.git").to_str().unwrap(),
        ],
    );
    let r = discover_uncached(&wt).unwrap();
    assert_eq!(r.kind(), RepoKind::SeparateGitDir);
    assert_eq!(
        r.git_dir(),
        fs::canonicalize(tmp.path().join("store.git")).unwrap()
    );
}
