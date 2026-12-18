#![allow(dead_code)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use ext::*;

/// Temporary XDG roots plus a scratch folder for files the actions work on.
pub struct Env {
    pub tmp: tempfile::TempDir,
    pub dirs: XdgDirs,
    pub work: PathBuf,
}

impl Env {
    pub fn new() -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        let dirs = XdgDirs { data_home: r.join("data"), config_home: r.join("config"), data_dirs: vec![r.join("sys1"), r.join("sys2")] };
        let work = r.join("work dir");
        std::fs::create_dir_all(&work).unwrap();
        Env { tmp, dirs, work }
    }

    pub fn registry(&self) -> Registry {
        Registry::with_dirs(self.dirs.clone(), vec!["de_DE".into(), "de".into()])
    }

    pub fn root(&self) -> &Path {
        self.tmp.path()
    }
}

pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

pub fn write_exec(path: &Path, text: &str) {
    write(path, text);
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

pub fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

pub fn file(dir: &Path, name: &str, mime: &str) -> Item {
    let p = dir.join(name);
    std::fs::write(&p, b"x").unwrap();
    Item::new(p, false, mime)
}

pub fn folder(dir: &Path, name: &str) -> Item {
    let p = dir.join(name);
    std::fs::create_dir_all(&p).unwrap();
    Item::new(p, true, "inode/directory")
}

/// Run and wait (the API itself never blocks; tests do).
pub fn run_wait(a: &Action, ctx: &Context, launcher: &Launcher) -> RunOutcome {
    let (tx, rx) = mpsc::channel();
    run(a, ctx, launcher, move |o| tx.send(o).unwrap());
    rx.recv_timeout(Duration::from_secs(20)).expect("action finished")
}

pub fn ids(v: &[&Action]) -> Vec<String> {
    v.iter().map(|a| a.id.clone()).collect()
}

/// Names that try to break out of quoting.
pub const NASTY: &[&str] = &["a b.txt", "it's \"quoted\".txt", "new\nline.txt", "$(touch PWNED).txt", "`touch PWNED`.txt", "semi;colon $HOME.txt", "-n", "back\\slash.txt"];
