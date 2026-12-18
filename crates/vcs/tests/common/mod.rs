//! Test helpers: hermetic git repositories in temp dirs.
#![allow(dead_code)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use vcs::StatusConfig;

/// The real git, or `None` (tests then skip with a message).
pub fn real_git() -> Option<PathBuf> {
    let g = vcs::find_git();
    if g.is_none() {
        eprintln!("git not installed: skipping");
    }
    g
}

/// Runs git with no system/global config so the user's settings cannot affect tests.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .args([
            "-c",
            "init.defaultBranch=main",
            "-c",
            "protocol.file.allow=always",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success() || args[0] == "merge",
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub fn write(path: &Path, text: &str) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    fs::write(path, text).unwrap();
}

/// A fresh repository with one commit containing `files`.
pub fn repo_with(root: &Path, files: &[(&str, &str)]) -> PathBuf {
    let dir = root.join("repo");
    fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q"]);
    for (name, text) in files {
        write(&dir.join(name), text);
    }
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "initial"]);
    dir
}

/// Writes an executable shell script `name` into `dir`.
pub fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    p
}

/// A git wrapper that ignores system/global config, so status results do not depend on the
/// user's `~/.gitconfig`. `pre` runs before git (with `$1` = the git subcommand when no global
/// options precede it).
pub fn wrapper(dir: &Path, real: &Path, pre: &str) -> PathBuf {
    script(
        dir,
        "git-wrapper",
        &format!(
            "export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null\n{pre}\nexec '{}' \"$@\"",
            real.display()
        ),
    )
}

pub fn config_with(git: PathBuf) -> StatusConfig {
    StatusConfig {
        git_program: Some(git),
        ..StatusConfig::default()
    }
}
