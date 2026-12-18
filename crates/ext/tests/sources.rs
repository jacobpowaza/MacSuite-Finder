//! Each source parsed from fixture files in temporary XDG roots, matched and run.

mod common;

use std::path::{Path, PathBuf};

use common::*;
use ext::*;

const EXTENSION: &str = r#"
schema = 1
name = "Image Tools"
description = "Things for images"
version = "1.2"

[[action]]
id = "list"
name = "List Files"
description = "Writes the selection to out.txt"
icon = "symbol:photo"
submenu = "Images/Tools"
show_in_menu = true
exec = ["sh", "-c", "printf '<%s>' {files} > {folder}/ext-out.txt"]
[action.when]
kinds = ["files"]
mime = ["image/*", "text/*"]

[[action]]
id = "script"
name = "Run Script"
icon = "icons/run.svg"
script = "run.sh"
[action.when]
name = ["*.TXT"]
git = true

[[action]]
id = "typo"
name = "Typo"
exec = ["true"]
foo = 1

[[action]]
id = "both"
name = "Both"
exec = ["true"]
script = "run.sh"

[[action]]
id = "escape"
name = "Escape"
script = "../escape.sh"

[[action]]
id = "list"
name = "Duplicate id"
exec = ["true"]

[[action]]
id = "bg"
name = "Background Only"
exec = ["true"]
[action.when]
kinds = ["background"]
remote = false
"#;

#[test]
fn extensions_parse_match_and_run() {
    let env = Env::new();
    let ext_root = env.dirs.extensions_dir();
    write(&ext_root.join("images/extension.toml"), EXTENSION);
    write_exec(&ext_root.join("images/run.sh"), "#!/bin/sh\nfor a in \"$@\"; do printf '[%s]' \"$a\"; done > script-out\n");
    write(&ext_root.join("broken/extension.toml"), "name = \"x\"\n[[action]\nid=");
    write(&ext_root.join("future/extension.toml"), "schema = 99\n[[action]]\nid=\"a\"\nname=\"A\"\nexec=[\"true\"]\n");
    write(&ext_root.join("empty/README"), "no manifest");
    let mut reg = env.registry();
    assert!(reg.actions_for(&Context::background(&env.work)).is_empty(), "nothing is read before refresh");
    assert!(reg.refresh());
    let all: Vec<&Action> = reg.actions().collect();
    assert_eq!(ids(&all), ["ext:images/list", "ext:images/script", "ext:images/bg"]);
    let list = reg.action("ext:images/list").unwrap();
    assert_eq!(list.submenu, ["Images", "Tools"]);
    assert!(list.show_in_menu);
    assert_eq!(list.icon, Icon::Symbol("photo".into()));
    assert_eq!(list.source, Source::Extension("images".into()));
    assert_eq!(reg.action("ext:images/script").unwrap().icon, Icon::Image(ext_root.join("images/icons/run.svg")));
    assert_eq!(reg.extensions().len(), 1);
    assert_eq!(reg.extensions()[0].name, "Image Tools");
    let problems: Vec<String> = reg.problems().map(|p| format!("{} {}", p.path.display(), p.item.clone().unwrap_or_default())).collect();
    assert_eq!(problems.len(), 7, "{problems:#?}");
    for needle in ["broken", "future", "empty", "Typo", "Both", "Escape", "Duplicate id"] {
        assert!(problems.iter().any(|p| p.contains(needle)), "{needle} not reported: {problems:#?}");
    }

    // Conditions.
    let items: Vec<Item> = NASTY.iter().map(|n| file(&env.work, n, "text/plain")).collect();
    let mut ctx = Context::selection(&env.work, items.clone());
    assert_eq!(ids(&reg.actions_for(&ctx)), ["ext:images/list"]);
    ctx.in_git_repo = true;
    assert_eq!(ids(&reg.actions_for(&ctx)), ["ext:images/list"], "names must all match *.TXT");
    let txt = Context { items: vec![file(&env.work, "Upper.txt", "text/plain")], in_git_repo: true, ..Context::background(&env.work) };
    assert_eq!(ids(&reg.actions_for(&txt)), ["ext:images/list", "ext:images/script"], "case-insensitive *.TXT");
    assert_eq!(ids(&reg.actions_for(&Context::background(&env.work))), ["ext:images/bg"]);
    let mut remote = Context::background(&env.work);
    remote.on_remote = true;
    assert!(reg.actions_for(&remote).is_empty());
    assert!(reg.actions_for(&Context::selection(&env.work, vec![folder(&env.work, "sub")])).is_empty());

    // Run with hostile names: argv with a nested sh -c.
    let out = run_wait(list, &ctx, &Launcher::default());
    assert!(out.success(), "{out:?}");
    let expect: String = items.iter().map(|i| format!("<{}>", i.path.display())).collect();
    assert_eq!(std::fs::read_to_string(env.work.join("ext-out.txt")).unwrap(), expect);
    let out = run_wait(reg.action("ext:images/script").unwrap(), &ctx, &Launcher::default());
    assert!(out.success(), "{out:?}");
    let expect: String = items.iter().map(|i| format!("[{}]", i.path.display())).collect();
    assert_eq!(std::fs::read_to_string(env.work.join("script-out")).unwrap(), expect);
    assert!(!env.work.join("PWNED").exists());
}

#[test]
fn nautilus_scripts_run_like_nautilus() {
    let env = Env::new();
    let root = env.dirs.nautilus_scripts_dir();
    let out = env.root().join("nautilus-out");
    let script = format!(
        "#!/bin/sh\n{{ printf 'argc=%s\\n' \"$#\"; for a in \"$@\"; do printf 'arg=<%s>\\n' \"$a\"; done; printf 'pwd=%s\\n' \"$PWD\"; printf 'paths=<%s>\\n' \"$NAUTILUS_SCRIPT_SELECTED_FILE_PATHS\"; printf 'uris=<%s>\\n' \"$NAUTILUS_SCRIPT_SELECTED_URIS\"; printf 'cur=<%s>\\n' \"$NAUTILUS_SCRIPT_CURRENT_URI\"; printf 'geom=<%s>\\n' \"${{NAUTILUS_SCRIPT_WINDOW_GEOMETRY-unset}}\"; }} > '{}'\n",
        out.display()
    );
    write_exec(&root.join("Hello World"), &script);
    write_exec(&root.join("Sub/Deep/Inner"), "#!/bin/sh\n");
    write(&root.join("not executable"), "#!/bin/sh\n");
    write_exec(&root.join(".hidden"), "#!/bin/sh\n");
    let mut reg = env.registry();
    reg.refresh();
    let all: Vec<&Action> = reg.actions().collect();
    assert_eq!(ids(&all), ["nautilus:Hello World", "nautilus:Sub/Deep/Inner"]);
    assert_eq!(all[1].submenu, ["Sub", "Deep"]);
    assert_eq!(all[1].name, "Inner");
    assert_eq!(all[0].source.section(), "From Other File Managers");

    let a = file(&env.work, "a b.txt", "text/plain");
    let b = file(&env.work, "new\nline", "text/plain");
    let elsewhere = file(env.root(), "outside", "text/plain");
    let mut ctx = Context::selection(&env.work, vec![a.clone(), b.clone(), elsewhere.clone()]);
    ctx.window_geometry = Some(Geometry { x: 10, y: 20, width: 800, height: 600 });
    assert_eq!(reg.actions_for(&ctx).len(), 2);
    let o = run_wait(all[0], &ctx, &Launcher::default());
    assert!(o.success(), "{o:?}");
    let got = std::fs::read_to_string(&out).unwrap();
    let w = env.work.display().to_string();
    let wu = uri::file_uri(&env.work);
    let expect = format!(
        "argc=3\narg=<a b.txt>\narg=<new\nline>\narg=<{}>\npwd={w}\npaths=<{w}/a b.txt\n{w}/new\nline\n{}\n>\nuris=<{wu}/a%20b.txt\n{wu}/new%0Aline\n{}\n>\ncur=<{wu}>\ngeom=<800x600+10+20>\n",
        elsewhere.path.display(),
        elsewhere.path.display(),
        uri::file_uri(&elsewhere.path)
    );
    assert_eq!(got, expect);
    // Background: no arguments, empty lists, no geometry.
    let o = run_wait(all[0], &Context::background(&env.work), &Launcher::default());
    assert!(o.success());
    let got = std::fs::read_to_string(&out).unwrap();
    assert_eq!(got, format!("argc=0\npwd={w}\npaths=<>\nuris=<>\ncur=<{wu}>\ngeom=<unset>\n"));
}

const UCA: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<actions>
<action>
	<icon>utilities-terminal</icon>
	<name>Open Terminal Here</name>
	<name xml:lang="de">Terminal hier öffnen</name>
	<submenu></submenu>
	<unique-id>1-1</unique-id>
	<command>exo-open --working-directory %f --launch TerminalEmulator</command>
	<description>Example for a custom action</description>
	<range></range>
	<patterns>*</patterns>
	<startup-notify/>
	<directories/>
</action>
<action>
	<icon>/opt/icons/dump.png</icon>
	<name>Dump</name>
	<unique-id>2-2</unique-id>
	<command>for f in %F; do printf '[%s]' "$f"; done &gt; %d/thunar-out; echo '%n' 100%% &gt;&gt; %d/thunar-out</command>
	<patterns>*.txt;-n</patterns>
	<submenu>Dev/Tools</submenu>
	<range>1-*</range>
	<text-files/>
	<other-files/>
</action>
<action>
	<name>Images only</name>
	<command>echo %f</command>
	<patterns>*</patterns>
	<image-files/>
</action>
<action>
	<name></name>
	<command>true</command>
	<other-files/>
</action>
<action>
	<name>Bad quote</name>
	<command>echo 'x</command>
	<other-files/>
</action>
<action>
	<name>No types</name>
	<command>true</command>
</action>
</actions>
"#;

#[test]
fn thunar_custom_actions() {
    let env = Env::new();
    write(&env.dirs.thunar_uca_file(), UCA);
    let mut reg = env.registry();
    reg.refresh();
    let all: Vec<&Action> = reg.actions().collect();
    assert_eq!(ids(&all), ["thunar:1-1", "thunar:2-2", "thunar:#3"]);
    assert_eq!(all[0].name, "Terminal hier öffnen");
    assert_eq!(all[0].description, "Example for a custom action");
    assert_eq!(all[0].icon, Icon::Themed("utilities-terminal".into()));
    assert_eq!(all[1].icon, Icon::Image("/opt/icons/dump.png".into()));
    assert_eq!(all[1].submenu, ["Dev", "Tools"]);
    assert!(all[1].exec.uses_shell());
    assert_eq!(reg.problems().count(), 3);

    let d1 = folder(&env.work, "d1");
    let d2 = folder(&env.work, "d2");
    assert_eq!(ids(&reg.actions_for(&Context::selection(&env.work, vec![d1.clone()]))), ["thunar:1-1"]);
    assert!(reg.actions_for(&Context::selection(&env.work, vec![d1, d2])).is_empty(), "%f: one item only");
    assert_eq!(ids(&reg.actions_for(&Context::background(&env.work))), ["thunar:1-1"]);
    let img = file(&env.work, "p.png", "image/png");
    assert_eq!(ids(&reg.actions_for(&Context::selection(&env.work, vec![img.clone()]))), ["thunar:#3"]);
    assert!(reg.actions_for(&Context::selection(&env.work, vec![img.clone(), img])).is_empty());

    let items: Vec<Item> = NASTY.iter().map(|n| file(&env.work, n, "text/plain")).collect();
    let ctx = Context::selection(&env.work, items.clone());
    assert_eq!(ids(&reg.actions_for(&ctx)), ["thunar:2-2"]);
    let o = run_wait(all[1], &ctx, &Launcher::default());
    assert!(o.success(), "{o:?}");
    let mut expect: String = items.iter().map(|i| format!("[{}]", i.path.display())).collect();
    expect.push_str("a b.txt 100%\n");
    assert_eq!(std::fs::read_to_string(env.work.join("thunar-out")).unwrap(), expect);
    assert!(!env.work.join("PWNED").exists());
}

fn desktop(path: &Path, text: &str, exec: bool) {
    write(path, text);
    chmod(path, if exec { 0o755 } else { 0o644 });
}

#[test]
fn dolphin_service_menus() {
    let env = Env::new();
    let [user, sys1, sys2]: [PathBuf; 3] = env.dirs.dolphin_dirs().try_into().unwrap();
    desktop(
        &user.join("user.desktop"),
        "[Desktop Entry]\nType=Service\nMimeType=text/plain;inode/directory;\nActions=dump;_SEPARATOR_;per;hidden\nX-KDE-Submenu=Tools\nX-KDE-Submenu[de]=Werkzeuge\nX-KDE-MaxNumberOfUrls=10\nX-KDE-Priority=TopLevel\nIcon=utilities-terminal\n\n[Desktop Action dump]\nName=Dump\nName[de]=Ausgeben\nExec=sh -c \"printf '<%%s>' %F > out-dolphin\"\n\n[Desktop Action per]\nName=Per File\nIcon=document-new\nExec=touch %f.per\n\n[Desktop Action hidden]\nName=Hidden\nNoDisplay=true\nExec=true\n",
        true,
    );
    desktop(&user.join("noexec.desktop"), "[Desktop Entry]\nType=Service\nMimeType=all/all;\nActions=a\n[Desktop Action a]\nName=A\nExec=true\n", false);
    desktop(&user.join("smb.desktop"), "[Desktop Entry]\nType=Service\nMimeType=all/all;\nX-KDE-Protocols=smb,sftp\nActions=a\n[Desktop Action a]\nName=A\nExec=true\n", true);
    desktop(&user.join("running.desktop"), "[Desktop Entry]\nType=Service\nMimeType=all/all;\nX-KDE-ShowIfRunning=org.kde.konsole\nActions=a\n[Desktop Action a]\nName=A\nExec=true\n", true);
    desktop(&user.join("shadow.desktop"), "[Desktop Entry]\nType=Service\nMimeType=all/all;\nActions=a\n[Desktop Action a]\nName=User Shadow\nExec=true\n", true);
    desktop(&sys1.join("shadow.desktop"), "[Desktop Entry]\nType=Service\nMimeType=all/all;\nActions=a\n[Desktop Action a]\nName=System Shadow\nExec=true\n", false);
    desktop(&sys1.join("sys.desktop"), "[Desktop Entry]\nType=Service\nServiceTypes=KonqPopupMenu/Plugin\nMimeType=image/*;\nX-KDE-MinNumberOfUrls=2\nActions=gimp\n[Desktop Action gimp]\nName=Open in GIMP\nExec=gimp %U\n", false);
    desktop(&sys1.join("other.desktop"), "[Desktop Entry]\nType=Application\nName=App\nExec=app\n", false);
    desktop(&sys2.join("tryexec.desktop"), "[Desktop Entry]\nType=Service\nTryExec=definitely-not-installed-xyz-123\nMimeType=all/all;\nActions=a\n[Desktop Action a]\nName=A\nExec=true\n", false);
    desktop(&sys2.join("files.desktop"), "[Desktop Entry]\nType=Service\nMimeType=all/allfiles;\nX-KDE-RequiredNumberOfUrls=1;3\nX-KDE-ExcludeMimeTypes=image/*\nActions=echo\n[Desktop Action echo]\nName=Echo\nExec=echo %u %k\n", false);
    let mut reg = env.registry();
    reg.refresh();
    let all: Vec<&Action> = reg.actions().collect();
    assert_eq!(ids(&all), ["dolphin:shadow.desktop#a", "dolphin:user.desktop#dump", "dolphin:user.desktop#per", "dolphin:sys.desktop#gimp", "dolphin:files.desktop#echo"]);
    assert_eq!(all[0].name, "User Shadow");
    assert_eq!(all[1].name, "Ausgeben");
    assert_eq!(all[1].submenu, ["Werkzeuge"]);
    assert_eq!(all[1].icon, Icon::Themed("utilities-terminal".into()));
    assert_eq!(all[2].icon, Icon::Themed("document-new".into()));
    let problems: Vec<String> = reg.problems().map(|p| p.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(problems, ["noexec.desktop", "running.desktop", "smb.desktop", "other.desktop", "tryexec.desktop"]);

    let txt = |n: &str| file(&env.work, n, "text/plain");
    let one = Context::selection(&env.work, vec![txt("a.txt")]);
    assert_eq!(ids(&reg.actions_for(&one)), ["dolphin:shadow.desktop#a", "dolphin:user.desktop#dump", "dolphin:user.desktop#per", "dolphin:files.desktop#echo"]);
    let two = Context::selection(&env.work, vec![txt("a.txt"), txt("b.txt")]);
    assert_eq!(ids(&reg.actions_for(&two)), ["dolphin:shadow.desktop#a", "dolphin:user.desktop#dump", "dolphin:user.desktop#per"], "RequiredNumberOfUrls=1;3");
    let imgs = Context::selection(&env.work, vec![file(&env.work, "a.png", "image/png"), file(&env.work, "b.png", "image/png")]);
    assert_eq!(ids(&reg.actions_for(&imgs)), ["dolphin:shadow.desktop#a", "dolphin:sys.desktop#gimp"]);
    assert_eq!(ids(&reg.actions_for(&Context::background(&env.work))), ["dolphin:shadow.desktop#a", "dolphin:user.desktop#dump", "dolphin:user.desktop#per"], "background = the folder (inode/directory)");
    let eleven = Context::selection(&env.work, (0..11).map(|i| txt(&format!("{i}.txt"))).collect());
    assert!(!ids(&reg.actions_for(&eleven)).contains(&"dolphin:user.desktop#dump".to_string()), "MaxNumberOfUrls=10");

    // %F inside sh -c "…" and per-file %f, with hostile names.
    let items: Vec<Item> = NASTY.iter().map(|n| txt(n)).collect();
    let ctx = Context::selection(&env.work, items.clone());
    let o = run_wait(all[1], &ctx, &Launcher::default());
    assert!(o.success(), "{o:?}");
    let expect: String = items.iter().map(|i| format!("<{}>", i.path.display())).collect();
    assert_eq!(std::fs::read_to_string(env.work.join("out-dolphin")).unwrap(), expect);
    let inv = prepare(all[2], &ctx, &Launcher::default()).unwrap();
    assert_eq!(inv.len(), NASTY.len(), "one process per file for %f");
    let o = run_wait(all[2], &ctx, &Launcher::default());
    assert!(o.success(), "{o:?}");
    for i in &items {
        let mut p = i.path.clone().into_os_string();
        p.push(".per");
        assert!(Path::new(&p).exists(), "{p:?}");
    }
    let inv = prepare(all[4], &one, &Launcher::default()).unwrap();
    assert_eq!(inv[0].argv[1], uri::file_uri(&env.work.join("a.txt")).as_str());
    assert_eq!(inv[0].argv[2], sys2.join("files.desktop").as_os_str());
    assert!(!env.work.join("PWNED").exists());
}

#[test]
fn custom_actions_convert_and_keep_their_meaning() {
    let env = Env::new();
    // The app's own "Compress as .tar.gz" preset, verbatim.
    let compress = CustomActionDef {
        name: "Compress as .tar.gz".into(),
        icon: "symbol:archivebox".into(),
        command: "f=\"$(basename %f).tar.gz\"; if [ -e \"$f\" ]; then echo \"$f already exists.\" >&2; exit 1; fi; tar -czf \"$f\" -- %n".into(),
        show_for: "items".into(),
        terminal: false,
        enabled: true,
    };
    let chmod_x = CustomActionDef { name: "Make Executable".into(), icon: "symbol:lock.fill".into(), command: "chmod +x %F".into(), show_for: "files".into(), terminal: false, enabled: true };
    let off = CustomActionDef { enabled: false, ..chmod_x.clone() };
    let bad = CustomActionDef { name: "Broken".into(), command: String::new(), ..chmod_x.clone() };
    let term = CustomActionDef { name: "Open in Terminal".into(), icon: "app:org.gnome.Console.desktop".into(), command: String::new(), show_for: "all".into(), terminal: true, enabled: true };
    let mut reg = env.registry();
    reg.set_own(&[compress, chmod_x, off, bad, term]);
    assert_eq!(reg.problems().count(), 1);
    let all: Vec<&Action> = reg.actions().collect();
    assert_eq!(ids(&all), ["own:0", "own:1", "own:2", "own:4"]);
    assert_eq!(all[0].icon, Icon::Symbol("archivebox".into()));
    assert_eq!(all[3].icon, Icon::App("org.gnome.Console.desktop".into()));
    let item = file(&env.work, "it's \"quoted\" $x.txt", "text/plain");
    let ctx = Context::selection(&env.work, vec![item.clone()]);
    assert_eq!(ids(&reg.actions_for(&ctx)), ["own:0", "own:1", "own:4"], "disabled item hidden");
    let o = run_wait(all[0], &ctx, &Launcher::default());
    assert!(o.success(), "{o:?}");
    assert!(env.work.join("it's \"quoted\" $x.txt.tar.gz").exists());
    let o = run_wait(all[0], &ctx, &Launcher::default());
    let err = o.error().expect("second run fails");
    assert_eq!(err.message, "The action “Compress as .tar.gz” couldn’t be completed.");
    assert_eq!(err.detail, "it's \"quoted\" $x.txt.tar.gz already exists.");
    let o = run_wait(all[1], &ctx, &Launcher::default());
    assert!(o.success());
    use std::os::unix::fs::PermissionsExt;
    assert_ne!(std::fs::metadata(&item.path).unwrap().permissions().mode() & 0o111, 0);
    // Terminal: runs in the selected folder, keeps the shell open (as the app did).
    let sub = folder(&env.work, "sub dir");
    let ctx = Context::selection(&env.work, vec![sub.clone()]);
    let inv = prepare(all[3], &ctx, &Launcher { terminal: Some(vec!["term".into(), "-e".into()]) }).unwrap();
    assert_eq!(inv[0].cwd, sub.path);
    assert_eq!(&inv[0].argv[..4], &["term", "-e", "/bin/sh", "-c"].map(std::ffi::OsString::from)[..]);
    assert_eq!(inv[0].argv[4], "exec \"${SHELL:-sh}\"");
    reg.set_enabled("own:1", false);
    assert_eq!(ids(&reg.actions_for(&Context::selection(&env.work, vec![file(&env.work, "z", "text/plain")]))), ["own:0", "own:4"]);
}

#[test]
fn mtime_cache_invalidates() {
    let env = Env::new();
    let mut reg = env.registry();
    assert!(reg.refresh(), "first refresh discovers");
    let root = env.dirs.nautilus_scripts_dir();
    write_exec(&root.join("One"), "#!/bin/sh\n");
    assert!(reg.refresh(), "a created folder is noticed");
    assert_eq!(reg.actions().count(), 1);
    // Racy-clean: changes within a second of a scan are re-read once more, then settle.
    std::thread::sleep(std::time::Duration::from_millis(2100));
    reg.refresh();
    assert!(!reg.refresh(), "unchanged");
    let g = reg.generation();
    chmod(&root.join("One"), 0o644);
    assert!(reg.refresh(), "chmod -x changes ctime");
    assert_eq!(reg.actions().count(), 0);
    assert!(reg.generation() > g);
    write_exec(&root.join("Sub/Two"), "#!/bin/sh\n");
    assert!(reg.refresh());
    assert_eq!(ids(&reg.actions().collect::<Vec<_>>()), ["nautilus:Sub/Two"]);
    // In-place edit of uca.xml and of an extension manifest.
    write(&env.dirs.thunar_uca_file(), "<actions><action><name>A</name><command>true</command><other-files/></action></actions>");
    assert!(reg.refresh());
    assert_eq!(reg.actions().count(), 2);
    write(&env.dirs.thunar_uca_file(), "<actions><action><name>B</name><command>true</command><other-files/></action></actions>");
    assert!(reg.refresh());
    assert_eq!(reg.actions().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Two", "B"]);
    let m = env.dirs.extensions_dir().join("e/extension.toml");
    write(&m, "[[action]]\nid=\"a\"\nname=\"Ext A\"\nexec=[\"true\"]\n");
    assert!(reg.refresh());
    write(&m, "[[action]]\nid=\"a\"\nname=\"Ext B\"\nexec=[\"true\"]\n");
    assert!(reg.refresh());
    assert_eq!(reg.action("ext:e/a").unwrap().name, "Ext B");
    let d = env.dirs.dolphin_dirs()[1].join("x.desktop");
    write(&d, "[Desktop Entry]\nType=Service\nMimeType=all/all\nActions=a\n[Desktop Action a]\nName=D1\nExec=true\n");
    assert!(reg.refresh());
    write(&d, "[Desktop Entry]\nType=Service\nMimeType=all/all\nActions=a\n[Desktop Action a]\nName=D2\nExec=true\n");
    assert!(reg.refresh());
    assert_eq!(reg.action("dolphin:x.desktop#a").unwrap().name, "D2");
    std::fs::remove_file(&d).unwrap();
    assert!(reg.refresh());
    assert!(reg.action("dolphin:x.desktop#a").is_none());
}
