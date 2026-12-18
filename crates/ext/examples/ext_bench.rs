//! Measures discovery and menu matching on a synthetic but realistic set of actions in a
//! temporary XDG root: `cargo run --release -p ext --example ext_bench`.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use ext::*;

fn write(p: &Path, s: &str, mode: u32) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

fn time<F: FnMut()>(n: usize, mut f: F) -> Duration {
    median((0..n).map(|_| {
        let t = Instant::now();
        f();
        t.elapsed()
    }).collect())
}

fn main() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    let dirs = XdgDirs { data_home: r.join("data"), config_home: r.join("config"), data_dirs: vec![r.join("sys")] };
    for e in 0..25 {
        let mut t = format!("name = \"Ext {e}\"\n");
        for a in 0..4 {
            t += &format!("[[action]]\nid = \"a{a}\"\nname = \"Action {e}.{a}\"\nexec = [\"echo\", \"{{files}}\"]\n[action.when]\nmime = [\"image/*\", \"text/plain\"]\nname = [\"*.png\", \"*.jpg\", \"*.txt\"]\nmax_count = 50\n");
        }
        write(&dirs.extensions_dir().join(format!("ext{e}/extension.toml")), &t, 0o644);
    }
    for s in 0..100 {
        write(&dirs.nautilus_scripts_dir().join(format!("Folder {}/Script {s}", s % 10)), "#!/bin/sh\n", 0o755);
    }
    let mut uca = String::from("<actions>");
    for a in 0..30 {
        uca += &format!("<action><name>T{a}</name><unique-id>{a}</unique-id><command>echo %F | cat</command><patterns>*.txt;*.md</patterns><text-files/><directories/></action>");
    }
    write(&dirs.thunar_uca_file(), &(uca + "</actions>"), 0o644);
    for d in 0..40 {
        write(&dirs.dolphin_dirs()[1].join(format!("m{d}.desktop")), &format!("[Desktop Entry]\nType=Service\nMimeType=image/*;video/*;\nX-KDE-Submenu=Sub\nActions=a;b\n[Desktop Action a]\nName=A{d}\nExec=app %F\n[Desktop Action b]\nName=B{d}\nExec=sh -c \"app2 %f\"\n"), 0o644);
    }
    let mut reg = Registry::with_dirs(dirs, Vec::new());
    let t = Instant::now();
    reg.refresh();
    let cold = t.elapsed();
    let total = reg.actions().count();
    std::thread::sleep(Duration::from_millis(2100)); // past the racy-clean window
    reg.refresh();
    let warm = time(200, || {
        assert!(!reg.refresh());
    });
    let folder = r.join("work");
    let mk = |n: usize| Context::selection(&folder, (0..n).map(|i| Item::new(folder.join(format!("p{i}.png")), false, "image/png")).collect());
    let (c1, c100, c1000, bg) = (mk(1), mk(100), mk(1000), Context::background(&folder));
    let a1 = time(2000, || assert!(!reg.actions_for(&c1).is_empty()));
    let a100 = time(500, || {
        reg.actions_for(&c100);
    });
    let a1000 = time(100, || {
        reg.actions_for(&c1000);
    });
    let abg = time(2000, || {
        reg.actions_for(&bg);
    });
    let menu = reg.actions_for(&c1);
    let prep = time(2000, || {
        prepare(menu[0], &c100, &Launcher::default()).unwrap();
    });
    println!("{total} actions ({} with problems)", reg.problems().count());
    println!("refresh, first scan (parse everything): {cold:?}");
    println!("refresh, nothing changed (stat only):   {warm:?}");
    println!("actions_for, 1 item:      {a1:?} ({} offered)", menu.len());
    println!("actions_for, 100 items:   {a100:?}");
    println!("actions_for, 1000 items:  {a1000:?}");
    println!("actions_for, background:  {abg:?}");
    println!("prepare, 100 items:       {prep:?}");
}
