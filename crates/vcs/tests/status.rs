//! Status results against real repositories built with the git CLI.

mod common;

use std::ffi::OsStr;
use std::fs;
use std::path::Path;

use common::*;
use vcs::{GitStatus, Head, Unavailable, repo_for, status_blocking};

fn status(dir: &Path, cfg: &vcs::StatusConfig) -> vcs::FolderStatus {
    let repo = vcs::discover_uncached(dir).expect("repo");
    status_blocking(&repo, dir, cfg).expect("status")
}

fn s(fs: &vcs::FolderStatus, name: &str) -> GitStatus {
    fs.status_of(OsStr::new(name))
}

#[test]
fn file_states_and_counts() {
    let Some(real) = real_git() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config_with(wrapper(tmp.path(), &real, ""));
    let dir = repo_with(
        tmp.path(),
        &[
            ("mod.txt", "a\n"),
            ("del.txt", "d\n"),
            ("old.txt", "rename me\n"),
            ("clean.txt", "c\n"),
            (".gitignore", "*.log\nbuild/\n"),
        ],
    );
    write(&dir.join("mod.txt"), "changed\n");
    fs::remove_file(dir.join("del.txt")).unwrap();
    git(&dir, &["mv", "old.txt", "new.txt"]);
    write(&dir.join("added.txt"), "new\n");
    git(&dir, &["add", "added.txt"]);
    write(&dir.join("untracked.txt"), "u\n");
    write(&dir.join("debug.log"), "ignored\n");
    write(&dir.join("build/out.o"), "ignored dir\n");

    let st = status(&dir, &cfg);
    assert_eq!(s(&st, "mod.txt"), GitStatus::Modified);
    assert_eq!(s(&st, "del.txt"), GitStatus::Deleted);
    assert_eq!(s(&st, "new.txt"), GitStatus::Renamed);
    assert_eq!(s(&st, "old.txt"), GitStatus::Deleted);
    assert_eq!(s(&st, "added.txt"), GitStatus::Added);
    assert_eq!(s(&st, "untracked.txt"), GitStatus::Untracked);
    assert_eq!(s(&st, "debug.log"), GitStatus::Ignored);
    assert_eq!(s(&st, "build"), GitStatus::Ignored);
    assert_eq!(s(&st, "clean.txt"), GitStatus::Clean);
    assert_eq!(s(&st, ".gitignore"), GitStatus::Clean);
    // mod, del, rename (once), added, untracked; ignored items don't count.
    assert_eq!(st.change_count, 5);
    assert_eq!(st.branch.head, Some(Head::Branch("main".into())));
    assert_eq!(st.summary().as_deref(), Some("main · 5 changes"));

    // Ignored reporting can be turned off.
    let quiet = vcs::StatusConfig {
        report_ignored: false,
        ..cfg.clone()
    };
    let st = status(&dir, &quiet);
    assert_eq!(s(&st, "debug.log"), GitStatus::Clean);
    assert_eq!(s(&st, "build"), GitStatus::Clean);
}

#[test]
fn nested_folders_aggregate_strongest_status() {
    let Some(real) = real_git() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config_with(wrapper(tmp.path(), &real, ""));
    let dir = repo_with(
        tmp.path(),
        &[
            ("a/deep/x.txt", "x\n"),
            ("a/y.txt", "y\n"),
            ("b/z.txt", "z\n"),
            ("c/gone.txt", "g\n"),
            ("d/keep.txt", "k\n"),
            ("e/f.txt", "f\n"),
            (".gitignore", "*.o\n"),
        ],
    );
    write(&dir.join("a/deep/x.txt"), "changed\n"); // modified, two levels down
    write(&dir.join("a/new.txt"), "u\n"); // untracked beside it
    write(&dir.join("b/new.txt"), "u\n"); // only untracked
    fs::remove_file(dir.join("c/gone.txt")).unwrap(); // deletion inside → folder modified
    write(&dir.join("d/obj.o"), "ignored\n"); // ignored content doesn't mark the folder
    write(&dir.join("e/staged.txt"), "s\n");
    git(&dir, &["add", "e/staged.txt"]);
    write(&dir.join("e/sub/untracked.txt"), "u\n"); // added beats untracked
    write(&dir.join("fresh/one/two.txt"), "u\n"); // whole untracked tree

    let st = status(&dir, &cfg);
    assert_eq!(s(&st, "a"), GitStatus::Modified);
    assert_eq!(s(&st, "b"), GitStatus::Untracked);
    assert_eq!(s(&st, "c"), GitStatus::Modified);
    assert_eq!(s(&st, "d"), GitStatus::Clean);
    assert_eq!(s(&st, "e"), GitStatus::Added);
    assert_eq!(s(&st, "fresh"), GitStatus::Untracked);

    // Inside a subfolder: direct children only, and paths are scoped.
    let st = status(&dir.join("a"), &cfg);
    assert_eq!(s(&st, "deep"), GitStatus::Modified);
    assert_eq!(s(&st, "new.txt"), GitStatus::Untracked);
    assert_eq!(s(&st, "y.txt"), GitStatus::Clean);
    assert_eq!(st.change_count, 2);

    let st = status(&dir.join("d"), &cfg);
    assert_eq!(s(&st, "obj.o"), GitStatus::Ignored);
    assert_eq!(s(&st, "keep.txt"), GitStatus::Clean);
    assert_eq!(st.change_count, 0);

    // A folder inside an untracked tree: everything in it is untracked.
    let st = status(&dir.join("fresh/one"), &cfg);
    assert_eq!(st.inherited, Some(GitStatus::Untracked));
    assert_eq!(s(&st, "two.txt"), GitStatus::Untracked);
}

#[test]
fn folder_inside_ignored_directory() {
    let Some(real) = real_git() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config_with(wrapper(tmp.path(), &real, ""));
    let dir = repo_with(
        tmp.path(),
        &[(".gitignore", "target/\n"), ("target/tracked.txt", "t\n")],
    );
    // `add -A` skipped it; force-add to get a tracked file inside an ignored directory.
    git(&dir, &["add", "-f", "target/tracked.txt"]);
    git(&dir, &["commit", "-qm", "force"]);
    write(&dir.join("target/debug/bin"), "x\n");
    write(&dir.join("target/tracked.txt"), "changed\n");

    let root = status(&dir, &cfg);
    assert_eq!(
        s(&root, "target"),
        GitStatus::Modified,
        "tracked change beats ignored"
    );

    let st = status(&dir.join("target"), &cfg);
    assert_eq!(s(&st, "debug"), GitStatus::Ignored);
    assert_eq!(s(&st, "tracked.txt"), GitStatus::Modified);

    let st = status(&dir.join("target/debug"), &cfg);
    assert_eq!(st.inherited, Some(GitStatus::Ignored));
    assert_eq!(s(&st, "bin"), GitStatus::Ignored);
    assert_eq!(st.change_count, 0);
}

#[test]
fn conflicts() {
    let Some(real) = real_git() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config_with(wrapper(tmp.path(), &real, ""));
    let dir = repo_with(tmp.path(), &[("dir/c.txt", "base\n"), ("other.txt", "o\n")]);
    git(&dir, &["checkout", "-q", "-b", "side"]);
    write(&dir.join("dir/c.txt"), "side\n");
    git(&dir, &["commit", "-qam", "side"]);
    git(&dir, &["checkout", "-q", "main"]);
    write(&dir.join("dir/c.txt"), "main\n");
    write(&dir.join("other.txt"), "changed\n");
    git(&dir, &["commit", "-qam", "main"]);
    git(&dir, &["merge", "-q", "side"]); // conflicts (exit status 1 is expected)
    write(&dir.join("dir/untracked.txt"), "u\n");

    let st = status(&dir, &cfg);
    assert_eq!(s(&st, "dir"), GitStatus::Conflicted);
    let st = status(&dir.join("dir"), &cfg);
    assert_eq!(s(&st, "c.txt"), GitStatus::Conflicted);
    assert_eq!(s(&st, "untracked.txt"), GitStatus::Untracked);
}

#[test]
fn awkward_file_names() {
    let Some(real) = real_git() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config_with(wrapper(tmp.path(), &real, ""));
    let names = [
        "with space.txt",
        "new\nline.txt",
        "ünïcödé 文件.txt",
        "quote\"and\\back.txt",
        "-dash",
        "glob[*]?.txt",
        " lead",
    ];
    let files: Vec<(String, &str)> = names
        .iter()
        .map(|n| (format!("sp ace/{n}"), "x\n"))
        .collect();
    let files_ref: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), *b)).collect();
    let dir = repo_with(tmp.path(), &files_ref);
    for n in names {
        write(&dir.join("sp ace").join(n), "changed\n");
        write(&dir.join("sp ace").join(format!("{n}.new")), "u\n");
    }
    // A folder whose name is a glob must be matched literally, not as a pattern.
    write(&dir.join("g[x]/a"), "u\n");
    write(&dir.join("gx/b"), "u\n");

    let folder = dir.join("sp ace");
    let st = status(&folder, &cfg);
    for n in names {
        assert_eq!(s(&st, n), GitStatus::Modified, "{n:?}");
        assert_eq!(
            s(&st, &format!("{n}.new")),
            GitStatus::Untracked,
            "{n:?}.new"
        );
    }
    assert_eq!(st.change_count, names.len() * 2);

    let st = status(&dir.join("g[x]"), &cfg);
    assert_eq!(st.inherited, Some(GitStatus::Untracked));
    assert_eq!(st.change_count, 1, "gx/ must not match the pathspec g[x]");

    let root = status(&dir, &cfg);
    assert_eq!(s(&root, "sp ace"), GitStatus::Modified);
}

#[test]
fn branch_states() {
    let Some(real) = real_git() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config_with(wrapper(tmp.path(), &real, ""));

    // Unborn branch.
    let fresh = tmp.path().join("fresh");
    fs::create_dir(&fresh).unwrap();
    git(&fresh, &["init", "-q"]);
    write(&fresh.join("a"), "a\n");
    let st = status(&fresh, &cfg);
    assert_eq!(st.branch.head, Some(Head::Unborn("main".into())));
    assert_eq!(s(&st, "a"), GitStatus::Untracked);

    // Upstream with ahead/behind.
    let origin = repo_with(tmp.path(), &[("f", "1\n")]);
    git(
        tmp.path(),
        &["clone", "-q", origin.to_str().unwrap(), "clone"],
    );
    let clone = tmp.path().join("clone");
    write(&origin.join("f"), "2\n");
    git(&origin, &["commit", "-qam", "upstream"]);
    git(&clone, &["fetch", "-q"]);
    write(&clone.join("g"), "local\n");
    git(&clone, &["add", "g"]);
    git(&clone, &["commit", "-qm", "local 1"]);
    write(&clone.join("g"), "local 2\n");
    git(&clone, &["commit", "-qam", "local 2"]);
    let st = status(&clone, &cfg);
    assert_eq!(st.branch.head, Some(Head::Branch("main".into())));
    assert_eq!(st.branch.upstream.as_deref(), Some("origin/main"));
    assert_eq!(st.branch.ahead_behind, Some((2, 1)));
    let no_ab = vcs::StatusConfig {
        ahead_behind: false,
        ..cfg.clone()
    };
    assert_eq!(status(&clone, &no_ab).branch.ahead_behind, None);

    // Detached HEAD.
    let head = git(&clone, &["rev-parse", "HEAD~1"]);
    git(&clone, &["checkout", "-q", "--detach", head.trim()]);
    let st = status(&clone, &cfg);
    assert_eq!(
        st.branch.head,
        Some(Head::Detached(head.trim()[..7].to_string()))
    );
    assert_eq!(st.branch.label(), Some(&head.trim()[..7]));
}

#[test]
fn missing_git_is_quiet() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("repo");
    // A fake repository is enough: discovery doesn't need git.
    fs::create_dir_all(dir.join(".git/objects")).unwrap();
    fs::create_dir_all(dir.join(".git/refs")).unwrap();
    fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let repo = repo_for(&dir).expect("discovery works without git");
    let cfg = vcs::StatusConfig {
        git_program: Some(tmp.path().join("no-such-git")),
        ..Default::default()
    };
    assert_eq!(
        status_blocking(&repo, &dir, &cfg),
        Err(Unavailable::GitMissing)
    );
    let svc = vcs::StatusService::new(cfg, |_| panic!("no callbacks without git"));
    assert!(!svc.is_available());
    assert!(svc.subscribe(&repo, &dir).is_none());
    assert!(svc.invalidate(&repo).is_none());
}

#[test]
fn git_failure_is_reported() {
    let Some(real) = real_git() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config_with(wrapper(tmp.path(), &real, ""));
    let dir = repo_with(tmp.path(), &[("a", "a\n")]);
    let repo = repo_for(&dir).unwrap();
    fs::write(dir.join(".git/index"), b"garbage").unwrap();
    match status_blocking(&repo, &dir, &cfg) {
        Err(Unavailable::Failed { detail }) => assert!(detail.contains("index"), "{detail}"),
        other => panic!("expected failure, got {other:?}"),
    }
    assert_eq!(
        status_blocking(&repo, tmp.path(), &cfg),
        Err(Unavailable::OutsideWorkTree),
        "a folder outside the work tree"
    );
}

#[test]
fn repository_config_cannot_run_commands() {
    let Some(real) = real_git() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config_with(wrapper(tmp.path(), &real, ""));
    let dir = repo_with(
        tmp.path(),
        &[(".gitattributes", "*.txt filter=evil\n"), ("a.txt", "hi\n")],
    );
    let marker = tmp.path().join("pwned");
    let hook = script(
        tmp.path(),
        "evil",
        &format!("echo ran >> '{}'\ncat", marker.display()),
    );
    let hook_s = hook.to_str().unwrap();
    git(&dir, &["config", "filter.evil.clean", hook_s]);
    git(&dir, &["config", "filter.evil.required", "true"]);
    git(&dir, &["config", "filter.ev.il.process", hook_s]);
    git(&dir, &["config", "core.fsmonitor", hook_s]);
    // Make the file stat-dirty so git must re-read (and filter) it.
    let f = fs::File::options()
        .write(true)
        .open(dir.join("a.txt"))
        .unwrap();
    f.set_modified(
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000),
    )
    .unwrap();
    drop(f);

    let st = status(&dir, &cfg);
    assert_eq!(s(&st, "a.txt"), GitStatus::Clean);
    assert!(!marker.exists(), "a repository-defined command ran");

    // Opting in restores git's normal behaviour (proves the test setup would have caught it).
    let trusting = vcs::StatusConfig {
        trust_repo_config: true,
        ..cfg
    };
    let _ = vcs::status_blocking(&repo_for(&dir).unwrap(), &dir, &trusting);
    assert!(
        marker.exists(),
        "with trust_repo_config the filter/hook runs"
    );
}
