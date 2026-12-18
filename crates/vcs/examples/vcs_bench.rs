//! Measures discovery and status cost on a generated medium-size repository.
//!
//! `cargo run --release -p vcs --example vcs_bench [-- <tracked files> [<scratch dir>]]`
//!
//! Builds, in a fresh temp dir: `<tracked files>` (default 20,000) tracked files in 400 folders
//! three levels deep, 50 modified + 20 untracked + 10 staged files, 5,000 in-tree ignored `*.o`
//! files and an ignored `target/` with 40,000 files. git runs with system/global config
//! disabled so results don't depend on the machine's `~/.gitconfig`. Warm cache only (dropping
//! the page cache needs root).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use vcs::{StatusConfig, discover_uncached, repo_for, status_blocking};

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Bench")
        .env("GIT_AUTHOR_EMAIL", "bench@example.invalid")
        .env("GIT_COMMITTER_NAME", "Bench")
        .env("GIT_COMMITTER_EMAIL", "bench@example.invalid")
        .args([
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .status()
        .expect("git")
        .success();
    assert!(ok, "git {args:?}");
}

fn stats(mut v: Vec<Duration>) -> String {
    v.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    format!(
        "median {:7.2} ms  p90 {:7.2} ms  min {:7.2} ms  (n={})",
        ms(v[v.len() / 2]),
        ms(v[v.len() * 9 / 10]),
        ms(v[0]),
        v.len()
    )
}

fn stats_us(mut v: Vec<Duration>) -> String {
    v.sort();
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    format!(
        "median {:7.1} µs  p90 {:7.1} µs  (n={})",
        us(v[v.len() / 2]),
        us(v[v.len() * 9 / 10]),
        v.len()
    )
}

fn time<T>(n: usize, mut f: impl FnMut() -> T) -> Vec<Duration> {
    f(); // warm-up
    (0..n)
        .map(|_| {
            let t = Instant::now();
            std::hint::black_box(f());
            t.elapsed()
        })
        .collect()
}

fn main() {
    let mut args = std::env::args().skip(1);
    let tracked: usize = args
        .next()
        .map(|a| a.parse().expect("file count"))
        .unwrap_or(20_000);
    let base = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let Some(real_git) = vcs::find_git() else {
        eprintln!("git not installed");
        return;
    };
    let tmp = fs::canonicalize(&base)
        .expect("scratch dir")
        .join(format!("vcs-bench-{}", std::process::id()));
    let repo_dir = tmp.join("repo");
    fs::create_dir_all(&repo_dir).unwrap();

    let t = Instant::now();
    let folders = 400;
    let per = tracked / folders;
    let mut paths = Vec::new();
    for d in 0..folders {
        let dir = repo_dir.join(format!("src/m{}/p{}/d{d}", d / 100, d / 10));
        fs::create_dir_all(&dir).unwrap();
        for f in 0..per {
            let p = dir.join(format!("file{f}.c"));
            fs::write(&p, format!("// {d} {f}\nint x{f} = {d};\n")).unwrap();
            paths.push(p);
        }
    }
    fs::write(repo_dir.join(".gitignore"), "/target/\n*.o\n").unwrap();
    git(&repo_dir, &["init", "-q"]);
    git(&repo_dir, &["add", "-A"]);
    git(&repo_dir, &["commit", "-qm", "initial"]);
    for (i, p) in paths.iter().step_by(paths.len() / 50).take(50).enumerate() {
        fs::write(p, format!("modified {i}\n")).unwrap();
    }
    for i in 0..20 {
        fs::write(
            repo_dir.join(format!("src/m{}/untracked{i}.c", i % 4)),
            "u\n",
        )
        .unwrap();
    }
    for i in 0..10 {
        let p = format!("src/m0/staged{i}.c");
        fs::write(repo_dir.join(&p), "s\n").unwrap();
        git(&repo_dir, &["add", &p]);
    }
    for d in (0..folders).step_by(4) {
        let dir = repo_dir.join(format!("src/m{}/p{}/d{d}", d / 100, d / 10));
        for f in 0..50 {
            fs::write(dir.join(format!("obj{f}.o")), "o").unwrap();
        }
    }
    for d in 0..400 {
        let dir = repo_dir.join(format!("target/debug/deps{d}"));
        fs::create_dir_all(&dir).unwrap();
        for f in 0..100 {
            fs::write(dir.join(format!("a{f}.rlib")), "r").unwrap();
        }
    }
    // Make the index's stat info clean once (a normal user `git status` would do this).
    git(&repo_dir, &["update-index", "-q", "--refresh"]);
    println!(
        "setup: {} tracked files, 5,000 ignored *.o, 40,000 ignored target/ files ({:.1} s)",
        tracked + 1,
        t.elapsed().as_secs_f32()
    );

    let wrapper = tmp.join("git-hermetic");
    fs::write(
        &wrapper,
        format!("#!/bin/sh\nexport GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null\nexec '{}' \"$@\"\n", real_git.display()),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    let cfg = StatusConfig {
        git_program: Some(wrapper.clone()),
        idle_priority: false,
        ..StatusConfig::default()
    };

    let deep = repo_dir.join("src/m1/p12/d125");
    let repo = discover_uncached(&deep).unwrap();
    println!(
        "\nmachine: {} cores, {}",
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(0),
        cpu_name()
    );
    println!(
        "git: {}",
        String::from_utf8_lossy(
            &Command::new(&real_git)
                .arg("--version")
                .output()
                .unwrap()
                .stdout
        )
        .trim()
    );

    println!("\nrepo_for (discovery, folder 4 levels below the work tree)");
    println!(
        "  uncached       {}",
        stats_us(time(2000, || discover_uncached(&deep)))
    );
    println!(
        "  cached         {}",
        stats_us(time(2000, || repo_for(&deep)))
    );
    let outside = std::env::temp_dir();
    println!(
        "  not a repo     {}",
        stats_us(time(2000, || discover_uncached(&outside)))
    );

    let st = status_blocking(&repo, &repo_dir, &cfg).unwrap();
    println!("\nstatus_blocking (warm cache; includes the repo-config safety query)");
    println!(
        "  root: {} changes, {} badged children",
        st.change_count,
        st.children.len()
    );
    let n = 30;
    let root = time(n, || status_blocking(&repo, &repo_dir, &cfg).unwrap());
    println!("  work-tree root             {}", stats(root));
    let sub = repo_dir.join("src/m1");
    println!(
        "  src/m1 (1/4 of the tree)   {}",
        stats(time(n, || status_blocking(&repo, &sub, &cfg).unwrap()))
    );
    println!(
        "  src/m1/p12/d125 (leaf)     {}",
        stats(time(n, || status_blocking(&repo, &deep, &cfg).unwrap()))
    );
    let no_ign = StatusConfig {
        report_ignored: false,
        ..cfg.clone()
    };
    println!(
        "  root, report_ignored=false {}",
        stats(time(n, || status_blocking(&repo, &repo_dir, &no_ign).unwrap()))
    );
    let trusting = StatusConfig {
        trust_repo_config: true,
        ..cfg.clone()
    };
    println!(
        "  root, no safety query      {}",
        stats(time(n, || status_blocking(&repo, &repo_dir, &trusting).unwrap()))
    );

    // Raw git with the same flags (through the same wrapper) to compare --ignored modes.
    let raw = |extra: &[&str]| {
        let mut c = Command::new(&wrapper);
        c.current_dir(&repo_dir)
            .args([
                "--no-optional-locks",
                "status",
                "--porcelain=v2",
                "-z",
                "--branch",
                "--untracked-files=normal",
            ])
            .args(extra)
            .args(["--", "."]);
        c.output().unwrap().stdout.len()
    };
    println!("\nraw git status at the root");
    println!(
        "  --ignored=matching         {}",
        stats(time(n, || raw(&["--ignored=matching"])))
    );
    println!(
        "  no --ignored               {}",
        stats(time(n, || raw(&[])))
    );
    println!(
        "  --ignored=traditional      {}",
        stats(time(n, || raw(&["--ignored=traditional"])))
    );
    println!(
        "  -uall --ignored=matching   {}",
        stats(time(n, || raw(&[
            "--untracked-files=all",
            "--ignored=matching"
        ])))
    );

    // Worst realistic case: every tracked file stat-dirty (e.g. after `touch -r` or a checkout
    // by another tool). With optional locks off git cannot refresh the index, so every run
    // re-hashes all files until some other git command refreshes it.
    let later = std::time::SystemTime::now() + Duration::from_secs(5);
    for p in &paths {
        fs::File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(later)
            .unwrap();
    }
    println!(
        "\nall {} tracked files stat-dirty (index not refreshable)",
        paths.len()
    );
    println!(
        "  work-tree root             {}",
        stats(time(10, || status_blocking(&repo, &repo_dir, &cfg).unwrap()))
    );
    println!(
        "  src/m1/p12/d125 (leaf)     {}",
        stats(time(10, || status_blocking(&repo, &deep, &cfg).unwrap()))
    );

    fs::remove_dir_all(&tmp).unwrap();
}

fn cpu_name() -> String {
    fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("model name"))
                .map(|l| l.split(':').nth(1).unwrap_or("").trim().to_string())
        })
        .unwrap_or_default()
}
