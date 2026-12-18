//! Execution: errors, stderr capture, cancellation, terminals and `test` commands.

mod common;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::*;
use ext::*;

/// A registry with one extension whose actions are given as TOML `[[action]]` tables.
fn registry_with(env: &Env, actions: &str) -> Registry {
    write(&env.dirs.extensions_dir().join("t/extension.toml"), actions);
    let mut r = env.registry();
    r.refresh();
    assert_eq!(r.problems().count(), 0, "{:?}", r.problems().collect::<Vec<_>>());
    r
}

fn action<'a>(r: &'a Registry, id: &str) -> &'a Action {
    r.action(&format!("ext:t/{id}")).unwrap()
}

fn alive(pid: i32) -> bool {
    // A zombie still answers kill(0); look at /proc state instead.
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(s) => !s.rsplit(')').next().unwrap_or("").trim_start().starts_with('Z'),
        Err(_) => false,
    }
}

#[test]
fn failures_report_stderr_and_status() {
    let env = Env::new();
    let r = registry_with(
        &env,
        r#"
[[action]]
id = "fail"
name = "Fail"
exec = ["sh", "-c", "echo first line >&2; echo second >&2; exit 3"]
[[action]]
id = "quiet"
name = "Quiet"
exec = ["sh", "-c", "exit 4"]
[[action]]
id = "signal"
name = "Signal"
exec = ["sh", "-c", "kill -9 $$"]
[[action]]
id = "missing"
name = "Missing"
exec = ["definitely-not-a-program-xyz", "{files}"]
[[action]]
id = "flood"
name = "Flood"
exec = ["sh", "-c", "head -c 200000 /dev/zero | tr '\\000' x >&2; exit 2"]
[[action]]
id = "term"
name = "Term"
terminal = true
exec = ["printf", "<%s>", "{files}"]
"#,
    );
    let ctx = Context::selection(&env.work, vec![file(&env.work, "a", "text/plain")]);
    let l = Launcher::default();
    let o = run_wait(action(&r, "fail"), &ctx, &l);
    assert_eq!(o.status, RunStatus::Exited(3));
    let e = o.error().unwrap();
    assert_eq!(e.message, "The action “Fail” couldn’t be completed.");
    assert_eq!(e.detail, "first line\nsecond");
    assert_eq!(run_wait(action(&r, "quiet"), &ctx, &l).error().unwrap().detail, "The command exited with status 4.");
    assert_eq!(run_wait(action(&r, "signal"), &ctx, &l).status, RunStatus::Signaled(9));
    let o = run_wait(action(&r, "missing"), &ctx, &l);
    assert_eq!(o.error().unwrap().detail, "The program “definitely-not-a-program-xyz” wasn’t found.");
    let o = run_wait(action(&r, "flood"), &ctx, &l);
    assert_eq!(o.status, RunStatus::Exited(2));
    assert_eq!(o.stderr.len(), STDERR_CAP);
    assert!(o.stderr_truncated);
    // Terminal: no launcher → a clear error; with one, the argv is appended to it.
    let o = run_wait(action(&r, "term"), &ctx, &l);
    assert!(o.error().unwrap().detail.starts_with("No terminal application was found"));
    let out = env.root().join("term-out");
    let term = Launcher { terminal: Some(vec!["sh".into(), "-c".into(), format!("printf '[%s]' \"$@\" > '{}'", out.display()).into(), "fake-terminal".into()]) };
    let o = run_wait(action(&r, "term"), &ctx, &term);
    assert!(o.success(), "{o:?}");
    assert_eq!(std::fs::read_to_string(&out).unwrap(), format!("[printf][<%s>][{}]", env.work.join("a").display()));
    // The window's folder disappeared.
    let gone = env.root().join("gone");
    let o = run_wait(action(&r, "quiet"), &Context::background(&gone), &l);
    assert_eq!(o.error().unwrap().detail, format!("The folder “{}” no longer exists.", gone.display()));
}

#[test]
fn cancel_kills_the_whole_process_group() {
    let env = Env::new();
    let r = registry_with(
        &env,
        r#"
[[action]]
id = "slow"
name = "Slow"
exec = ["sh", "-c", "sleep 30 & echo $! > pid; echo started > ready; wait"]
[action.when]
kinds = ["background"]
"#,
    );
    for _ in 0..3 {
        let _ = std::fs::remove_file(env.work.join("ready"));
        let ctx = Context::background(&env.work);
        let (tx, rx) = mpsc::channel();
        let h = run(action(&r, "slow"), &ctx, &Launcher::default(), move |o| tx.send(o).unwrap());
        // Deterministic trigger: wait until the script has started its child.
        let t = Instant::now();
        while !env.work.join("ready").exists() {
            assert!(t.elapsed() < Duration::from_secs(10), "script never started");
            std::thread::sleep(Duration::from_millis(5));
        }
        let pid: i32 = std::fs::read_to_string(env.work.join("pid")).unwrap().trim().parse().unwrap();
        assert!(alive(pid));
        assert!(!h.is_finished());
        let t = Instant::now();
        h.cancel();
        let o = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(o.status, RunStatus::Cancelled);
        assert!(o.error().is_none());
        assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
        assert!(h.is_finished());
        let t = Instant::now();
        while alive(pid) {
            assert!(t.elapsed() < Duration::from_secs(5), "background child {pid} survived cancel");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn run_returns_immediately() {
    let env = Env::new();
    let r = registry_with(&env, "[[action]]\nid = \"s\"\nname = \"S\"\nexec = [\"sleep\", \"1\"]\n[action.when]\nkinds = [\"background\"]\n");
    let (tx, rx) = mpsc::channel();
    let t = Instant::now();
    run(action(&r, "s"), &Context::background(&env.work), &Launcher::default(), move |o| tx.send(o).unwrap());
    assert!(t.elapsed() < Duration::from_millis(100), "run blocked for {:?}", t.elapsed());
    assert!(rx.recv_timeout(Duration::from_secs(10)).unwrap().success());
}

#[test]
fn test_commands_run_async_with_a_budget_and_are_cached() {
    let env = Env::new();
    let r = registry_with(
        &env,
        r#"
[[action]]
id = "plain"
name = "Plain"
exec = ["true"]

[[action]]
id = "pass"
name = "Pass"
exec = ["true"]
[action.when]
test = ["sh", "-c", "case {name} in *.ok) exit 0;; *) exit 1;; esac"]

[[action]]
id = "fail"
name = "Fail"
exec = ["true"]
[action.when]
test = ["false"]

[[action]]
id = "slow"
name = "Slow"
exec = ["true"]
[action.when]
test = ["sleep", "5"]

[[action]]
id = "missing"
name = "Missing"
exec = ["true"]
[action.when]
test = ["definitely-not-a-program-xyz"]
"#,
    );
    for round in 0..3 {
        let name = format!("x{round} $(touch PWNED).ok");
        let ctx = Context::selection(&env.work, vec![file(&env.work, &name, "text/plain")]);
        assert_eq!(ids(&r.actions_for(&ctx)), ["ext:t/plain"]);
        assert_eq!(r.pending_tests(&ctx).len(), 4);
        let (tx, rx) = mpsc::channel();
        let t = Instant::now();
        assert!(r.run_tests(&ctx, move |passed| tx.send((passed, t.elapsed())).unwrap()));
        assert!(t.elapsed() < Duration::from_millis(50), "run_tests blocked");
        let (passed, took) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(passed, ["ext:t/pass"]);
        assert!(took >= TEST_BUDGET && took < Duration::from_millis(1000), "took {took:?}");
        assert_eq!(ids(&r.actions_for(&ctx)), ["ext:t/plain", "ext:t/pass"]);
        assert!(r.pending_tests(&ctx).is_empty());
        assert!(!r.run_tests(&ctx, |_| panic!("nothing pending")));
        // Another selection is tested on its own.
        let other = Context::selection(&env.work, vec![file(&env.work, &format!("y{round}.no"), "text/plain")]);
        assert_eq!(r.pending_tests(&other).len(), 4);
    }
    assert!(!env.work.join("PWNED").exists());
}
