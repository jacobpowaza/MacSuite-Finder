//! StatusService: delivery, debounce/throttle, generations, timeout, cancellation, priority.

mod common;

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use common::*;
use vcs::{GitStatus, StatusConfig, StatusService, StatusUpdate, Unavailable, discover_uncached};

/// Records every `git status` start (ns timestamp) in `log`, then runs `extra`.
fn logging_wrapper(dir: &Path, real: &Path, log: &Path, extra: &str) -> PathBuf {
    wrapper(
        dir,
        real,
        &format!(
            "case \" $* \" in *\" status \"*) date +%s%N >> '{}'; {extra} ;; esac",
            log.display()
        ),
    )
}

fn runs(log: &Path) -> Vec<u128> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().parse().unwrap())
        .collect()
}

fn service(cfg: StatusConfig) -> (StatusService, Receiver<StatusUpdate>) {
    let (tx, rx) = channel();
    let svc = StatusService::new(cfg, move |u| {
        let _ = tx.send(u);
    });
    (svc, rx)
}

fn recv(rx: &Receiver<StatusUpdate>) -> StatusUpdate {
    rx.recv_timeout(Duration::from_secs(10))
        .expect("status update")
}

#[test]
fn delivers_and_refreshes_after_invalidate() {
    let Some(real) = real_git() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("runs");
    let dir = repo_with(tmp.path(), &[("a.txt", "a\n")]);
    let repo = discover_uncached(&dir).unwrap();
    let (svc, rx) = service(config_with(logging_wrapper(tmp.path(), &real, &log, "")));
    assert!(svc.is_available());

    let sub = svc.subscribe(&repo, &dir).unwrap();
    let first = recv(&rx);
    assert_eq!(first.folder, dir);
    let st = first.outcome.unwrap();
    assert_eq!(st.status_of(OsStr::new("a.txt")), GitStatus::Clean);
    assert_eq!(st.change_count, 0);

    write(&dir.join("a.txt"), "changed\n");
    let g = sub.invalidate().unwrap();
    let next = recv(&rx);
    assert!(next.generation >= g, "{} < {g}", next.generation);
    assert!(next.generation > first.generation);
    assert_eq!(
        next.outcome.unwrap().status_of(OsStr::new("a.txt")),
        GitStatus::Modified
    );
    assert_eq!(runs(&log).len(), 2);
    drop(sub);
    assert!(
        svc.invalidate(&repo).is_none(),
        "nothing subscribed any more"
    );
}

#[test]
fn invalidation_bursts_are_coalesced() {
    let Some(real) = real_git() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("runs");
    let dir = repo_with(tmp.path(), &[("a.txt", "a\n")]);
    let repo = discover_uncached(&dir).unwrap();
    let (svc, rx) = service(config_with(logging_wrapper(tmp.path(), &real, &log, "")));
    let _sub = svc.subscribe(&repo, &dir).unwrap();
    recv(&rx);

    // 50 events in a burst right after a run: one trailing run answers all of them.
    let mut last = 0;
    for i in 0..50 {
        write(&dir.join(format!("new{i}")), "x\n");
        last = svc.invalidate(&repo).unwrap();
    }
    let u = recv(&rx);
    assert_eq!(
        u.generation, last,
        "the coalesced run covers the last invalidation"
    );
    assert_eq!(u.outcome.unwrap().change_count, 50);
    std::thread::sleep(Duration::from_millis(700));
    assert!(rx.try_recv().is_err(), "no extra runs after the burst");
    assert_eq!(runs(&log).len(), 2);

    // A steady stream of events for ~1.2 s: runs start at least min_interval apart.
    let start = Instant::now();
    let before = runs(&log).len();
    while start.elapsed() < Duration::from_millis(1200) {
        svc.invalidate(&repo);
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(700));
    let times = runs(&log);
    let stream = &times[before - 1..];
    assert!(
        stream.len() - 1 <= 6,
        "{} runs for a 1.2 s stream",
        stream.len() - 1
    );
    for w in stream.windows(2) {
        let gap_ms = (w[1] - w[0]) / 1_000_000;
        assert!(gap_ms >= 250, "runs only {gap_ms} ms apart");
    }
    while rx.try_recv().is_ok() {}
}

#[test]
fn folders_of_one_repo_share_a_run() {
    let Some(real) = real_git() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("runs");
    let dir = repo_with(
        tmp.path(),
        &[("a/x", "x\n"), ("b/y", "y\n"), ("c/z", "z\n")],
    );
    write(&dir.join("b/y"), "changed\n");
    write(&dir.join("c/new"), "u\n");
    let repo = discover_uncached(&dir).unwrap();
    let (svc, rx) = service(config_with(logging_wrapper(tmp.path(), &real, &log, "")));
    let a = svc.subscribe(&repo, &dir.join("a")).unwrap();
    assert_eq!(recv(&rx).folder, dir.join("a"));
    // Both land inside the throttle window after the first run: one run answers both
    // (plus `a`, which is still subscribed).
    let b = svc.subscribe(&repo, &dir.join("b")).unwrap();
    let c = svc.subscribe(&repo, &dir.join("c")).unwrap();
    let mut got: Vec<(PathBuf, vcs::FolderStatus)> = (0..3)
        .map(|_| recv(&rx))
        .map(|u| (u.folder, u.outcome.unwrap()))
        .collect();
    got.sort_by(|x, y| x.0.cmp(&y.0));
    assert_eq!(got[0].0, dir.join("a"));
    assert_eq!(got[1].1.status_of(OsStr::new("y")), GitStatus::Modified);
    assert_eq!(got[1].1.change_count, 1);
    assert_eq!(got[2].1.status_of(OsStr::new("new")), GitStatus::Untracked);
    assert_eq!(got[2].1.change_count, 1);
    assert_eq!(runs(&log).len(), 2);
    drop((a, b, c));
}

#[test]
fn timeout_kills_git_and_cools_down() {
    let Some(real) = real_git() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("runs");
    let pidfile = tmp.path().join("sleep.pid");
    let dir = repo_with(tmp.path(), &[("a/x", "x\n")]);
    let repo = discover_uncached(&dir).unwrap();
    let slow = logging_wrapper(
        tmp.path(),
        &real,
        &log,
        &format!("sleep 30 & echo $! > '{}'; wait", pidfile.display()),
    );
    let budget = Duration::from_millis(400);
    let cfg = StatusConfig {
        time_budget: budget,
        ..config_with(slow)
    };
    let (svc, rx) = service(cfg);

    let t = Instant::now();
    let _sub = svc.subscribe(&repo, &dir).unwrap();
    let u = recv(&rx);
    let waited = t.elapsed();
    assert_eq!(u.outcome, Err(Unavailable::TimedOut { budget }));
    assert!(waited < Duration::from_millis(1500), "took {waited:?}");
    assert!(u.elapsed >= budget);

    // The whole process group was killed, including the grandchild `sleep`.
    let pid: i32 = fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let gone = (0..200).any(|_| {
        let state = fs::read_to_string(format!("/proc/{pid}/stat")).ok();
        let dead = state.as_deref().is_none_or(|s| {
            s.rsplit(')')
                .next()
                .unwrap_or("")
                .trim_start()
                .starts_with('Z')
        });
        if !dead {
            std::thread::sleep(Duration::from_millis(10));
        }
        dead
    });
    assert!(gone, "sleep {pid} still running after the timeout");

    // During the cooldown new folders are answered at once, without running git.
    let t = Instant::now();
    let _sub2 = svc.subscribe(&repo, &dir.join("a")).unwrap();
    let u = recv(&rx);
    assert!(t.elapsed() < Duration::from_millis(200));
    assert_eq!(u.folder, dir.join("a"));
    assert_eq!(u.outcome, Err(Unavailable::TimedOut { budget }));
    assert_eq!(u.elapsed, Duration::ZERO);
    svc.invalidate(&repo);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(runs(&log).len(), 1, "no git runs during the cooldown");
}

#[test]
fn released_and_dropped_work_is_not_delivered() {
    let Some(real) = real_git() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("runs");
    let dir = repo_with(tmp.path(), &[("a", "a\n")]);
    let repo = discover_uncached(&dir).unwrap();
    let slow = logging_wrapper(tmp.path(), &real, &log, "sleep 0.4");
    let (svc, rx) = service(config_with(slow));

    // Released while git runs: the run is cancelled and nothing is delivered.
    let sub = svc.subscribe(&repo, &dir).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    drop(sub);
    assert!(rx.recv_timeout(Duration::from_millis(800)).is_err());
    assert_eq!(runs(&log).len(), 1);

    // Service dropped while git runs: no callback afterwards.
    let _sub = svc.subscribe(&repo, &dir).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    drop(svc);
    assert!(rx.recv_timeout(Duration::from_millis(800)).is_err());
}

#[test]
fn git_runs_at_idle_priority() {
    let Some(real) = real_git() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("prio");
    let dir = repo_with(tmp.path(), &[("a", "a\n")]);
    let repo = discover_uncached(&dir).unwrap();
    let pre = format!(
        "case \" $* \" in *\" status \"*) awk '{{print $19}}' /proc/$$/stat > '{o}'; \
         command -v ionice >/dev/null && ionice -p $$ >> '{o}' ;; esac",
        o = out.display()
    );
    let (svc, rx) = service(config_with(wrapper(tmp.path(), &real, &pre)));
    let _sub = svc.subscribe(&repo, &dir).unwrap();
    recv(&rx).outcome.unwrap();
    let text = fs::read_to_string(&out).unwrap();
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("19"), "nice value");
    if let Some(io) = lines.next() {
        assert_eq!(io.trim(), "idle", "I/O class");
    }
}
