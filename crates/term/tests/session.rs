//! End-to-end tests: a real `/bin/sh` in a PTY, inside temp dirs, with `HOME` pointed at a temp
//! dir so no user configuration or history file is read or written.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use term::{CdStatus, Key, Mods, Palette, Rgb, SelectionKind, Session, SessionOptions, TermEvent};

const PROMPT_PS1: &str = "PROMPT$ ";
/// What the prompt looks like in trimmed screen text.
const PROMPT: &str = "PROMPT$";
const TIMEOUT: Duration = Duration::from_secs(10);

struct Harness {
    session: Session,
    rx: mpsc::Receiver<()>,
    notifies: Arc<AtomicUsize>,
    events: Vec<TermEvent>,
    markers: usize,
    home: tempfile::TempDir,
}

fn opts(cwd: &Path, home: &Path) -> SessionOptions {
    let mut o = SessionOptions::new(cwd);
    o.program = Some(std::env::var_os("MACSUITE_TEST_SHELL").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/bin/sh")));
    o.env = vec![
        ("PS1".into(), PROMPT_PS1.into()),
        ("HOME".into(), home.as_os_str().to_owned()),
        ("HISTFILE".into(), home.join("hist").into_os_string()),
        ("PROMPT_COMMAND".into(), "".into()),
    ];
    o.env_remove = vec!["ENV".into(), "BASH_ENV".into(), "PS0".into()];
    o.size = term::GridSize::new(80, 24, 8.0, 16.0);
    o.palette = Palette::light();
    o
}

impl Harness {
    fn start(cwd: &Path) -> Harness {
        let home = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let notifies = Arc::new(AtomicUsize::new(0));
        let n2 = notifies.clone();
        let session = Session::spawn(opts(cwd, home.path()), move || {
            n2.fetch_add(1, Ordering::SeqCst);
            let _ = tx.send(());
        })
        .expect("spawn /bin/sh");
        let mut h = Harness { session, rx, notifies, events: Vec::new(), markers: 0, home };
        h.wait_screen(|s| s.contains(PROMPT), "first prompt");
        h
    }

    fn screen(&self) -> String {
        let snap = self.session.snapshot();
        snap.lines
            .iter()
            .map(|r| r.cells.iter().map(|c| c.ch).collect::<String>().trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn pump(&mut self) {
        self.events.extend(self.session.take_events());
    }

    /// Waits (driven by `notify`, with a slow fallback tick) until `pred` holds.
    fn wait<F: FnMut(&mut Harness) -> bool>(&mut self, mut pred: F, what: &str) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.pump();
            if pred(self) {
                return;
            }
            if Instant::now() > deadline {
                panic!("timed out waiting for {what}; screen:\n{}\nevents: {:?}", self.screen(), self.events);
            }
            let _ = self.rx.recv_timeout(Duration::from_millis(50));
        }
    }

    fn wait_screen<F: Fn(&str) -> bool>(&mut self, pred: F, what: &str) {
        self.wait(|h| pred(&h.screen()), what)
    }

    fn type_line(&self, line: &str) {
        self.session.write_input(line.as_bytes());
        self.session.write_input(b"\r");
    }

    /// Runs a command and waits until its output and following prompt have arrived.
    /// Send the marker in the same command line so canonical-mode shells cannot echo
    /// the second command before printing their own prompt for it.
    fn run(&mut self, line: &str) {
        self.markers += 1;
        let marker = format!("__done_{}", self.markers);
        self.type_line(&format!("{line}; printf '\\n__done_%s\\n' {}", self.markers));
        self.wait(|h| {
            let screen = h.screen();
            screen.lines().any(|l| l == marker)
                && screen.lines().filter(|l| !l.is_empty()).last() == Some(PROMPT)
        }, &format!("`{line}` to finish"));
    }
}

fn canon(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap()
}

fn proc_gone(pid: i32) -> bool {
    // A zombie still has /proc/<pid>; only a reaped process is gone.
    !Path::new(&format!("/proc/{pid}")).exists()
}

fn wait_gone(pid: i32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !proc_gone(pid) {
        assert!(Instant::now() < deadline, "process {pid} still exists (zombie or alive)");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn echo_and_environment_show_in_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::start(dir.path());
    h.run("echo hel''lo-term");
    assert!(h.screen().lines().any(|l| l == "hello-term"), "{}", h.screen());
    h.run("echo \"$TERM:$COLORTERM:$MACSUITE_FINDER\"");
    assert!(h.screen().contains("\nxterm-256color:truecolor:1\n"), "{}", h.screen());
    let snap = h.session.snapshot();
    assert_eq!((snap.cols, snap.rows), (80, 24));
    assert!(snap.cursor.visible);
    assert!(!snap.alt_screen);
    assert_eq!(snap.background, Palette::light().background);
}

#[test]
fn resize_reaches_grid_and_shell() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::start(dir.path());
    h.session.resize(50, 10, 9.0, 18.0);
    let snap = h.session.snapshot();
    assert_eq!((snap.cols, snap.rows), (50, 10));
    assert!(snap.lines.iter().all(|r| r.cells.len() == 50));
    h.run("stty size");
    assert!(h.screen().lines().any(|l| l == "10 50"), "{}", h.screen());
    // Degenerate sizes are clamped, not rejected.
    h.session.resize(0, 0, 0.0, f32::NAN);
    let snap = h.session.snapshot();
    assert_eq!((snap.cols, snap.rows), (2, 1));
}

#[test]
fn cd_when_idle_is_sent_and_reported_as_ours() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("sub dir");
    std::fs::create_dir(&target).unwrap();
    let mut h = Harness::start(dir.path());
    assert!(h.session.foreground_is_shell());
    assert_eq!(h.session.cd(&target).unwrap(), CdStatus::Sent);
    let want = canon(&target);
    h.wait(|h| h.session.shell_cwd().as_deref() == Some(&want), "shell cwd = target");
    h.wait(
        |h| h.events.iter().any(|e| matches!(e, TermEvent::CwdChanged { path, by_user: false } if *path == want)),
        "CwdChanged(by_user: false)",
    );
    assert!(!h.events.iter().any(|e| matches!(e, TermEvent::CwdChanged { by_user: true, .. })));
    // The command went out with a leading space and quoting.
    assert!(h.screen().contains(" cd -- '"), "{}", h.screen());
    // Same folder again: nothing is typed.
    h.run("true");
    assert_eq!(h.session.cd(&want).unwrap(), CdStatus::AlreadyThere);
    // Relative paths and control characters are refused.
    assert!(h.session.cd(Path::new("rel")).is_err());
    assert!(h.session.cd(Path::new("/tmp/a\nb")).is_err());
}

#[test]
fn cd_is_deferred_while_a_job_runs() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("later");
    std::fs::create_dir(&target).unwrap();
    let mut h = Harness::start(dir.path());
    h.type_line("sleep 1");
    let deadline = Instant::now() + TIMEOUT;
    while h.session.foreground_is_shell() {
        assert!(Instant::now() < deadline, "sleep never took the foreground");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(h.session.cd(&target).unwrap(), CdStatus::Deferred);
    assert_eq!(h.session.pending_cd().as_deref(), Some(target.as_path()));
    // While `sleep` owns the terminal nothing is typed into it.
    while !h.session.foreground_is_shell() {
        assert!(!h.screen().contains("cd --"), "cd sent while busy:\n{}", h.screen());
        std::thread::sleep(Duration::from_millis(20));
    }
    let want = canon(&target);
    h.wait(|h| h.session.shell_cwd().as_deref() == Some(&want), "deferred cd applied");
    assert_eq!(h.session.pending_cd(), None);
    h.wait(
        |h| h.events.iter().any(|e| matches!(e, TermEvent::CwdChanged { path, by_user: false } if *path == want)),
        "CwdChanged for deferred cd",
    );
}

#[test]
fn cd_waits_for_partially_typed_line() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("t");
    std::fs::create_dir(&target).unwrap();
    let mut h = Harness::start(dir.path());
    h.session.write_input(b"echo partial");
    h.wait_screen(|s| s.contains("echo partial"), "typed text echoed");
    assert_eq!(h.session.cd(&target).unwrap(), CdStatus::Deferred);
    // Ctrl+C cancels the line; the cd goes out after the shell acknowledges the interrupt.
    h.session.send_key(Key::Char('c'), Mods::CTRL);
    let want = canon(&target);
    h.wait(|h| h.session.shell_cwd().as_deref() == Some(&want), "cd after ^C");
}

#[test]
fn user_cd_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("mine");
    std::fs::create_dir(&target).unwrap();
    let mut h = Harness::start(dir.path());
    h.run("true"); // establishes the initial directory
    h.run(&format!("cd '{}'", target.display()));
    let want = canon(&target);
    h.wait(
        |h| h.events.iter().any(|e| matches!(e, TermEvent::CwdChanged { path, by_user: true } if *path == want)),
        "CwdChanged(by_user: true)",
    );
}

#[test]
fn osc7_takes_precedence_over_proc() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let mut h = Harness::start(dir.path());
    h.run(&format!("cd '{}' && printf '\\033]7;file://localhost%s\\007' \"$PWD\"", link.display()));
    // OSC 7 keeps the logical (symlinked) path; /proc would give the resolved one.
    h.wait(|h| h.session.shell_cwd().as_deref() == Some(link.as_path()), "OSC 7 cwd");
}

#[test]
fn quoting_survives_awkward_names() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::start(dir.path());
    for name in ["with space", "it's", "q\"uote $HOME `x` \\ *", "  lead", "-dash", "ünï"] {
        let target = dir.path().join(name);
        std::fs::create_dir(&target).unwrap();
        let want = canon(&target);
        let status = h.session.cd(&target).unwrap();
        assert_ne!(status, CdStatus::AlreadyThere);
        h.wait(|h| h.session.shell_cwd().as_deref() == Some(&want), &format!("cd into {name:?}"));
    }
}

#[test]
fn exit_is_detected_reaped_and_restartable() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::start(dir.path());
    let pid = h.session.pid();
    h.type_line("exit 3");
    h.wait(|h| h.events.contains(&TermEvent::Exited(3)), "Exited(3)");
    assert_eq!(h.session.exited(), Some(3));
    assert!(!h.session.foreground_is_shell());
    assert!(matches!(h.session.cd(Path::new("/")), Err(term::TermError::Exited)));
    wait_gone(pid);

    h.session.restart().unwrap();
    assert_ne!(h.session.pid(), pid);
    assert_eq!(h.session.exited(), None);
    h.wait_screen(|s| s.contains(PROMPT), "prompt after restart");
    h.run("echo again");
    assert!(h.screen().lines().any(|l| l == "again"));
}

#[test]
fn drop_hangs_up_shell_and_foreground_job() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path());
    let pid = h.session.pid();
    h.type_line("sleep 100");
    let deadline = Instant::now() + TIMEOUT;
    while h.session.foreground_is_shell() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let children = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap_or_default();
    let sleep_pid: Option<i32> = children.split_whitespace().next().and_then(|s| s.parse().ok());
    let Harness { session, home, .. } = h;
    drop(session);
    wait_gone(pid);
    if let Some(sp) = sleep_pid {
        wait_gone(sp);
    }
    drop(home);
}

#[test]
fn scrollback_and_scrolling() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::start(dir.path());
    h.run("i=1; while [ $i -le 300 ]; do echo line$i; i=$((i+1)); done");
    let snap = h.session.snapshot();
    assert!(snap.history_size >= 250, "history {}", snap.history_size);
    h.session.scroll(100);
    let snap = h.session.snapshot();
    assert_eq!(snap.display_offset, 100);
    assert!(!snap.cursor.visible, "cursor scrolled out of view");
    let text = h.screen();
    assert!(text.contains("line200") && !text.contains("line300"), "{text}");
    // Typing returns to the bottom.
    h.session.write_input(b" ");
    assert_eq!(h.session.snapshot().display_offset, 0);
}

#[test]
fn colours_and_attributes_resolve() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::start(dir.path());
    h.run(r"printf 'A\033[31mR\033[1mB\033[0m\033[38;5;196mI\033[38;2;1;2;3mT\033[7mV\033[0m\033[4;3mU\033[0m\n'");
    let snap = h.session.snapshot();
    let row = snap
        .lines
        .iter()
        .find(|r| r.cells.iter().map(|c| c.ch).collect::<String>().starts_with("ARBITVU"))
        .expect("output row");
    let p = Palette::light();
    let c = &row.cells;
    assert_eq!(c[0].fg, p.foreground);
    assert!(c[0].flags.contains(term::CellFlags::DEFAULT_BG));
    assert_eq!(c[1].fg, p.ansi[1]);
    assert_eq!(c[2].fg, p.ansi[9], "bold red draws bright red");
    assert!(c[2].flags.contains(term::CellFlags::BOLD));
    assert_eq!(c[3].fg, Rgb::new(255, 0, 0));
    assert_eq!(c[4].fg, Rgb::new(1, 2, 3));
    assert_eq!((c[5].fg, c[5].bg), (p.background, Rgb::new(1, 2, 3)), "inverse swaps");
    assert!(c[5].flags.contains(term::CellFlags::INVERSE));
    assert!(c[6].flags.contains(term::CellFlags::UNDERLINE) && c[6].flags.contains(term::CellFlags::ITALIC));
    // Palette switch applies on the next snapshot.
    h.session.set_palette(Palette::dark());
    assert_eq!(h.session.snapshot().background, Palette::dark().background);
}

#[test]
fn modes_title_and_selection() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::start(dir.path());
    h.run(r"printf '\033]2;My Title\007\033[?1h\033[?2004h'; echo sel-me-please");
    h.wait(|h| h.events.contains(&TermEvent::TitleChanged(Some("My Title".into()))), "title event");
    assert_eq!(h.session.title().as_deref(), Some("My Title"));
    assert!(h.session.key_mode().app_cursor);
    let snap = h.session.snapshot();
    assert!(snap.app_cursor && snap.bracketed_paste);
    assert_eq!(snap.title.as_deref(), Some("My Title"));

    let row = snap
        .lines
        .iter()
        .position(|r| r.cells.iter().map(|c| c.ch).collect::<String>().trim_end() == "sel-me-please")
        .expect("output row");
    let y = row as f32 * 16.0 + 8.0;
    h.session.select_start(1.0, y, SelectionKind::Simple);
    h.session.select_extend(6.0 * 8.0 + 7.0, y);
    assert_eq!(h.session.selection_text().as_deref(), Some("sel-me-"));
    let snap = h.session.snapshot();
    assert!(snap.has_selection && snap.lines[row].cells[0].flags.contains(term::CellFlags::SELECTED));
    assert!(!snap.lines[row].cells[8].flags.contains(term::CellFlags::SELECTED));
    h.session.select_start(20.0, y, SelectionKind::Line);
    assert_eq!(h.session.selection_text().as_deref().map(str::trim_end), Some("sel-me-please"));
    h.session.select_clear();
    assert_eq!(h.session.selection_text(), None);
}

#[test]
fn bracketed_paste_and_dropped_paths() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::start(dir.path());
    // Readline (bash ≥ 5.1) turns bracketed paste on: then a pasted newline doesn't run the
    // line and Return is needed; without it the newline runs it.
    h.session.paste("echo pas''ted\n");
    if h.session.snapshot().bracketed_paste {
        h.session.write_input(b"\r");
    }
    h.wait_screen(|s| s.lines().any(|l| l == "pasted"), "pasted command ran");
    let file = dir.path().join("it's a file");
    std::fs::write(&file, b"dropped-ok\n").unwrap();
    h.session.write_input(b"cat -- ");
    h.session.insert_paths(&[&file]);
    h.session.write_input(b"\r");
    h.wait_screen(|s| s.lines().any(|l| l == "dropped-ok"), "cat of dropped path");
}

#[test]
fn notify_is_coalesced_until_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::start(dir.path());
    let _ = h.session.snapshot();
    let _ = h.session.take_events();
    while h.rx.try_recv().is_ok() {}
    let before = h.notifies.load(Ordering::SeqCst);
    h.type_line("i=0; while [ $i -lt 3000 ]; do echo $i; i=$((i+1)); done; echo DONE");
    // Wait without snapshotting: output keeps arriving, but notify fires once.
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let st = std::fs::read_to_string(format!("/proc/{}/stat", h.session.pid())).unwrap();
        // Busy loop in the shell finished once it is sleeping again at the prompt.
        if h.session.is_dirty() && st.split_whitespace().nth(2) == Some("S") {
            std::thread::sleep(Duration::from_millis(200));
            if std::fs::read_to_string(format!("/proc/{}/stat", h.session.pid()))
                .unwrap()
                .split_whitespace()
                .nth(2)
                == Some("S")
            {
                break;
            }
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    let fired = h.notifies.load(Ordering::SeqCst) - before;
    assert!(fired <= 2, "notify fired {fired} times without a snapshot");
    h.wait_screen(|s| s.contains("\nDONE\n"), "loop finished");
    let _ = &h.home;
}
