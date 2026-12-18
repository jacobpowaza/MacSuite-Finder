//! "Open at line": builds the command that opens a file at a given line (and column) in the
//! user's editor, detected from the default `text/plain` handler's `Exec` line or from
//! `$VISUAL` / `$EDITOR`.

use std::path::{Path, PathBuf};

/// A command to run. When `terminal` is set the program must run inside a terminal emulator
/// (see [`wrap_in_terminal`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorCommand {
    pub program: String,
    pub args: Vec<String>,
    pub terminal: bool,
    /// The recognised editor (e.g. `code`, `nvim`), or `None` when the line cannot be passed.
    pub editor: Option<String>,
}

/// Inputs for editor detection (separated from the process environment for testing).
#[derive(Clone, Debug, Default)]
pub struct EditorEnv {
    pub visual: Option<String>,
    pub editor: Option<String>,
    /// Directories searched for `mimeapps.list`, highest priority first.
    pub mimeapps_dirs: Vec<PathBuf>,
    /// Directories searched for `.desktop` files (the `applications` subfolders), highest
    /// priority first.
    pub application_dirs: Vec<PathBuf>,
    pub current_desktops: Vec<String>,
}

impl EditorEnv {
    /// The real environment (XDG base directories).
    pub fn from_system() -> EditorEnv {
        let home = crate::paths::home();
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let config_home = var("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        let data_home = var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"));
        let config_dirs: Vec<PathBuf> = var("XDG_CONFIG_DIRS")
            .unwrap_or_else(|| "/etc/xdg".into())
            .split(':')
            .map(PathBuf::from)
            .collect();
        let data_dirs: Vec<PathBuf> = var("XDG_DATA_DIRS")
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into())
            .split(':')
            .map(PathBuf::from)
            .collect();
        let mut mimeapps_dirs = vec![config_home];
        mimeapps_dirs.extend(config_dirs);
        mimeapps_dirs.push(data_home.join("applications"));
        mimeapps_dirs.extend(data_dirs.iter().map(|d| d.join("applications")));
        let mut application_dirs = vec![data_home.join("applications")];
        application_dirs.extend(data_dirs.iter().map(|d| d.join("applications")));
        EditorEnv {
            visual: var("VISUAL"),
            editor: var("EDITOR"),
            mimeapps_dirs,
            application_dirs,
            current_desktops: var("XDG_CURRENT_DESKTOP")
                .map(|s| s.split(':').map(|d| d.to_lowercase()).collect())
                .unwrap_or_default(),
        }
    }
}

/// How an editor takes a line/column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    /// `-g path:line:col` (VS Code family).
    DashG,
    /// `path:line:col`.
    Colon,
    /// `+line path`.
    Plus,
    /// `+line:col path`.
    PlusColon,
    /// `+line,col path` (nano).
    PlusComma,
    /// `+call cursor(line,col) path` (Vim family).
    VimCursor,
    /// `--line N --column C path` (JetBrains).
    LongFlags,
    /// `-l N -c C path` (Kate).
    KateFlags,
    /// `-l N path` (Geany, Mousepad).
    DashL,
}

/// (names, style, runs in a terminal)
const EDITORS: &[(&[&str], Style, bool)] = &[
    (
        &[
            "code",
            "code-insiders",
            "codium",
            "vscodium",
            "code-oss",
            "cursor",
            "windsurf",
            "positron",
        ],
        Style::DashG,
        false,
    ),
    (
        &["subl", "sublime_text", "sublime-text"],
        Style::Colon,
        false,
    ),
    (
        &["zed", "zeditor", "zedit", "zed-editor"],
        Style::Colon,
        false,
    ),
    (
        &["gedit", "gnome-text-editor", "pluma", "xed", "kwrite-old"],
        Style::Plus,
        false,
    ),
    (&["kate", "kwrite"], Style::KateFlags, false),
    (&["geany", "mousepad"], Style::DashL, false),
    (
        &["nvim", "vim", "vi", "vim.basic", "vim.tiny", "lvim"],
        Style::VimCursor,
        true,
    ),
    (&["gvim", "nvim-qt", "neovide"], Style::VimCursor, false),
    (&["emacs"], Style::PlusColon, false),
    (&["emacsclient"], Style::PlusColon, false),
    (&["hx", "helix"], Style::Colon, true),
    (&["nano"], Style::PlusComma, true),
    (&["micro", "kak"], Style::PlusColon, true),
    (
        &[
            "idea",
            "idea.sh",
            "intellij-idea-ultimate",
            "intellij-idea-community",
            "intellij-idea-ultimate-edition",
            "pycharm",
            "pycharm-community",
            "pycharm-professional",
            "clion",
            "webstorm",
            "goland",
            "rustrover",
            "phpstorm",
            "rider",
            "rubymine",
            "android-studio",
            "studio",
        ],
        Style::LongFlags,
        false,
    ),
];

fn lookup(name: &str) -> Option<(Style, bool, &'static str)> {
    let base = name.rsplit('/').next().unwrap_or(name);
    let base = base.strip_suffix(".exe").unwrap_or(base);
    for (names, style, term) in EDITORS {
        if let Some(n) = names.iter().find(|n| **n == base) {
            return Some((*style, *term, n));
        }
    }
    None
}

fn line_args(style: Style, path: &str, line: u64, col: usize) -> Vec<String> {
    let line = line.max(1);
    let col = col.max(1);
    match style {
        Style::DashG => vec!["-g".into(), format!("{path}:{line}:{col}")],
        Style::Colon => vec![format!("{path}:{line}:{col}")],
        Style::Plus => vec![format!("+{line}"), path.into()],
        Style::PlusColon => vec![format!("+{line}:{col}"), path.into()],
        Style::PlusComma => vec![format!("+{line},{col}"), path.into()],
        Style::VimCursor => vec![format!("+call cursor({line},{col})"), path.into()],
        Style::LongFlags => vec![
            "--line".into(),
            line.to_string(),
            "--column".into(),
            col.to_string(),
            path.into(),
        ],
        Style::KateFlags => vec![
            "-l".into(),
            line.to_string(),
            "-c".into(),
            col.to_string(),
            path.into(),
        ],
        Style::DashL => vec!["-l".into(), line.to_string(), path.into()],
    }
}

/// Splits a desktop-entry `Exec` value or a shell-style command into words (quotes and
/// backslash escapes are honoured; field codes are dropped).
pub fn split_command(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    let mut any = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_quote = !in_quote;
                any = true;
            }
            '\\' if in_quote || chars.peek().is_some() => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            c if c.is_whitespace() && !in_quote => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out.into_iter()
        .filter(|w| !(w.len() == 2 && w.starts_with('%')))
        .map(|w| w.replace("%%", "%"))
        .collect()
}

/// Builds the command for a command line (e.g. `$EDITOR` or a desktop `Exec`). `terminal_hint`
/// forces terminal mode (desktop `Terminal=true`, or `$EDITOR` which is a terminal editor by
/// convention).
pub fn command_for(
    cmdline: &str,
    path: &Path,
    line: u64,
    column: usize,
    terminal_hint: bool,
) -> Option<EditorCommand> {
    let words = split_command(cmdline);
    let (program, rest) = words.split_first()?;
    let path_s = path.to_string_lossy().into_owned();
    // Flatpak: `flatpak run [opts] --command=X app.id [args]`.
    let mut key: Option<String> = None;
    if program.rsplit('/').next() == Some("flatpak") {
        for w in rest {
            if let Some(c) = w.strip_prefix("--command=") {
                key = Some(c.to_string());
            }
        }
        if key.is_none() {
            if let Some(app) = rest.iter().find(|w| !w.starts_with('-') && w.contains('.')) {
                let last = app.rsplit('.').next().unwrap_or(app).to_lowercase();
                key = Some(match last.as_str() {
                    "code" | "vscode" => "code".into(),
                    "vscodium" => "codium".into(),
                    "sublimetext" => "subl".into(),
                    "zed" => "zed".into(),
                    "gedit" => "gedit".into(),
                    "texteditor" => "gnome-text-editor".into(),
                    "kate" => "kate".into(),
                    "kwrite" => "kwrite".into(),
                    "geany" => "geany".into(),
                    "neovim" => "nvim".into(),
                    "emacs" => "emacs".into(),
                    other => other.to_string(),
                });
            }
        }
    }
    let key = key.unwrap_or_else(|| program.clone());
    let mut args: Vec<String> = rest.to_vec();
    match lookup(&key) {
        Some((style, term, name)) => {
            let mut terminal = term || terminal_hint;
            // emacsclient -c is graphical; -t / -nw are terminal.
            if name == "emacsclient" || name == "emacs" {
                terminal =
                    terminal_hint || rest.iter().any(|a| a == "-t" || a == "-nw" || a == "--tty");
            }
            if name == "gvim" || name == "nvim-qt" || name == "neovide" {
                terminal = false;
            }
            args.extend(line_args(style, &path_s, line, column));
            Some(EditorCommand {
                program: program.clone(),
                args,
                terminal,
                editor: Some(name.to_string()),
            })
        }
        None => {
            args.push(path_s);
            Some(EditorCommand {
                program: program.clone(),
                args,
                terminal: terminal_hint,
                editor: None,
            })
        }
    }
}

fn ini_value<'a>(text: &'a str, section: &str, key: &str) -> Option<&'a str> {
    let mut in_section = false;
    for l in text.lines() {
        let l = l.trim();
        if l.starts_with('[') {
            in_section = l == section;
            continue;
        }
        if in_section {
            if let Some((k, v)) = l.split_once('=') {
                if k.trim() == key {
                    return Some(v.trim());
                }
            }
        }
    }
    None
}

/// The desktop ids registered as default for `mime`.
fn default_handlers(env: &EditorEnv, mime: &str) -> Vec<String> {
    let mut files = Vec::new();
    for d in &env.mimeapps_dirs {
        for desk in &env.current_desktops {
            files.push(d.join(format!("{desk}-mimeapps.list")));
        }
        files.push(d.join("mimeapps.list"));
    }
    let mut out = Vec::new();
    for f in files {
        let Ok(text) = std::fs::read_to_string(&f) else {
            continue;
        };
        if let Some(v) = ini_value(&text, "[Default Applications]", mime) {
            out.extend(
                v.split(';')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
            );
        }
    }
    out
}

/// (Exec, Terminal) of a desktop id.
fn desktop_exec(env: &EditorEnv, id: &str) -> Option<(String, bool)> {
    let candidates = [id.to_string(), id.replace('-', "/")];
    for d in &env.application_dirs {
        for c in &candidates {
            let Ok(text) = std::fs::read_to_string(d.join(c)) else {
                continue;
            };
            let exec = ini_value(&text, "[Desktop Entry]", "Exec")?.to_string();
            let term = ini_value(&text, "[Desktop Entry]", "Terminal")
                .map(|v| v == "true")
                .unwrap_or(false);
            return Some((exec, term));
        }
    }
    None
}

/// Command that opens `path` at `line`/`column` (1-based) in the detected editor.
///
/// Preference: the default `text/plain` handler when it is a known editor, then `$VISUAL`, then
/// `$EDITOR` (both run in a terminal unless they are graphical editors), then the default handler
/// without a line number.
pub fn open_at_line_with(
    env: &EditorEnv,
    path: &Path,
    line: u64,
    column: usize,
) -> Option<EditorCommand> {
    let handler = default_handlers(env, "text/plain")
        .into_iter()
        .find_map(|id| desktop_exec(env, &id));
    if let Some((exec, term)) = &handler {
        if let Some(c) = command_for(exec, path, line, column, *term) {
            if c.editor.is_some() {
                return Some(c);
            }
        }
    }
    for (var, terminal_default) in [(&env.visual, false), (&env.editor, true)] {
        if let Some(v) = var {
            if let Some(c) = command_for(v, path, line, column, false) {
                if c.editor.is_some() {
                    return Some(c);
                }
                return Some(EditorCommand {
                    terminal: terminal_default,
                    ..c
                });
            }
        }
    }
    let (exec, term) = handler?;
    command_for(&exec, path, line, column, term)
}

/// [`open_at_line_with`] using the real environment.
pub fn open_at_line(path: &Path, line: u64, column: usize) -> Option<EditorCommand> {
    open_at_line_with(&EditorEnv::from_system(), path, line, column)
}

fn in_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
        .unwrap_or(false)
}

/// Wraps a terminal command for a terminal emulator: `$TERMINAL`, `xdg-terminal-exec`, or the
/// first known emulator on `$PATH`. Returns (program, args).
pub fn wrap_in_terminal(cmd: &EditorCommand) -> Option<(String, Vec<String>)> {
    let mut inner = vec![cmd.program.clone()];
    inner.extend(cmd.args.iter().cloned());
    let with = |term: &str| -> (String, Vec<String>) {
        let base = term.rsplit('/').next().unwrap_or(term);
        let mut a: Vec<String> = match base {
            "xdg-terminal-exec" | "kitty" | "foot" | "footclient" | "ghostty" => Vec::new(),
            "gnome-terminal" | "kgx" | "ptyxis" | "tilix" => vec!["--".into()],
            "wezterm" => vec!["start".into(), "--".into()],
            "xfce4-terminal" | "terminator" => vec!["-x".into()],
            _ => vec!["-e".into()],
        };
        a.extend(inner.iter().cloned());
        (term.to_string(), a)
    };
    if let Ok(t) = std::env::var("TERMINAL") {
        if !t.is_empty() {
            return Some(with(&t));
        }
    }
    for t in [
        "xdg-terminal-exec",
        "kitty",
        "foot",
        "alacritty",
        "wezterm",
        "ghostty",
        "gnome-terminal",
        "kgx",
        "ptyxis",
        "konsole",
        "xfce4-terminal",
        "tilix",
        "terminator",
        "xterm",
    ] {
        if in_path(t) {
            return Some(with(t));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p() -> &'static Path {
        Path::new("/tmp/x y.rs")
    }

    #[test]
    fn styles() {
        let c = command_for("code --unity-launch %F", p(), 12, 3, false).unwrap();
        assert_eq!(c.args, vec!["--unity-launch", "-g", "/tmp/x y.rs:12:3"]);
        assert!(!c.terminal);
        let v = command_for("nvim", p(), 5, 1, false).unwrap();
        assert_eq!(v.args, vec!["+call cursor(5,1)", "/tmp/x y.rs"]);
        assert!(v.terminal);
        let k = command_for("/usr/bin/kate -b %U", p(), 7, 2, false).unwrap();
        assert_eq!(k.args, vec!["-b", "-l", "7", "-c", "2", "/tmp/x y.rs"]);
        let e = command_for("emacsclient -t", p(), 4, 9, false).unwrap();
        assert!(e.terminal);
        assert_eq!(e.args, vec!["-t", "+4:9", "/tmp/x y.rs"]);
        assert!(!command_for("emacs", p(), 4, 9, false).unwrap().terminal);
        let j = command_for("idea", p(), 1, 1, false).unwrap();
        assert_eq!(j.args[..4], ["--line", "1", "--column", "1"]);
        let h = command_for("hx", p(), 2, 3, false).unwrap();
        assert_eq!(h.args, vec!["/tmp/x y.rs:2:3"]);
        let f = command_for("/usr/bin/flatpak run --branch=stable --command=code com.visualstudio.code --new-window %F", p(), 3, 1, false).unwrap();
        assert_eq!(f.editor.as_deref(), Some("code"));
        assert_eq!(f.program, "/usr/bin/flatpak");
        assert_eq!(f.args.last().unwrap(), "/tmp/x y.rs:3:1");
        let unknown = command_for("someeditor %f", p(), 3, 1, false).unwrap();
        assert_eq!(unknown.editor, None);
        assert_eq!(unknown.args, vec!["/tmp/x y.rs"]);
    }

    #[test]
    fn splits_exec() {
        assert_eq!(
            split_command(r#""/opt/My App/bin/app" --flag %U"#),
            vec!["/opt/My App/bin/app", "--flag"]
        );
        assert_eq!(split_command("a  b"), vec!["a", "b"]);
    }

    #[test]
    fn detection_order() {
        let t = tempfile::tempdir().unwrap();
        let cfg = t.path().join("config");
        let apps = t.path().join("apps");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(
            cfg.join("mimeapps.list"),
            "[Default Applications]\ntext/plain=org.example.Zed.desktop;\n",
        )
        .unwrap();
        std::fs::write(
            apps.join("org.example.Zed.desktop"),
            "[Desktop Entry]\nName=Zed\nExec=zeditor %U\nTerminal=false\n",
        )
        .unwrap();
        let env = EditorEnv {
            visual: None,
            editor: Some("vim".into()),
            mimeapps_dirs: vec![cfg.clone()],
            application_dirs: vec![apps.clone()],
            current_desktops: vec![],
        };
        let c = open_at_line_with(&env, p(), 10, 2).unwrap();
        assert_eq!(c.program, "zeditor");
        assert_eq!(c.args, vec!["/tmp/x y.rs:10:2"]);
        // Handler is not an editor we know: $EDITOR wins.
        std::fs::write(
            apps.join("org.example.Zed.desktop"),
            "[Desktop Entry]\nExec=viewer %f\n",
        )
        .unwrap();
        let c = open_at_line_with(&env, p(), 10, 2).unwrap();
        assert_eq!(c.program, "vim");
        assert!(c.terminal);
        // Nothing known at all: fall back to the handler without a line.
        let env2 = EditorEnv {
            editor: None,
            ..env
        };
        let c = open_at_line_with(&env2, p(), 10, 2).unwrap();
        assert_eq!(c.program, "viewer");
        assert_eq!(c.editor, None);
    }
}
