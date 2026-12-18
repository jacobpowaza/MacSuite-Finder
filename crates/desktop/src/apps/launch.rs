//! Starting applications: detached processes, terminal wrapping and D-Bus activation.
//!
//! Everything here blocks briefly (fork/exec, a `$PATH` search, a D-Bus round trip of up to
//! 25 seconds for activation); call it from a worker thread, or use
//! [`crate::apps::AppDatabase::launch_async`].

use std::collections::HashMap;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use super::entry::{AppInfo, EntryType};
use super::exec::{ExpandContext, expand, parse_exec};
use crate::error::{Error, ErrorKind, Result};

/// Options for a launch.
#[derive(Debug, Clone, Default)]
pub struct LaunchOptions {
    /// An XDG activation token (Wayland) or startup notification ID (X11) obtained by the
    /// caller; passed as `XDG_ACTIVATION_TOKEN`/`DESKTOP_STARTUP_ID` and in D-Bus platform data.
    pub activation_token: Option<String>,
    /// Working directory when the entry has no `Path` key (defaults to the home directory).
    pub working_dir: Option<PathBuf>,
    /// Extra environment variables.
    pub env: Vec<(String, String)>,
    /// Run one of the entry's [`super::AppAction`]s instead of the main command.
    pub action: Option<String>,
}

/// A terminal emulator command: `program args… COMMAND…`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terminal {
    pub program: PathBuf,
    /// Arguments placed between the program and the command to run (e.g. `-e`).
    pub exec_args: Vec<String>,
}

impl Terminal {
    /// Wrap `argv` so it runs inside this terminal.
    pub fn wrap(&self, argv: &[String]) -> Vec<String> {
        let mut v = vec![self.program.to_string_lossy().into_owned()];
        v.extend(self.exec_args.iter().cloned());
        v.extend(argv.iter().cloned());
        v
    }
}

/// Known terminals and the arguments that make them run the rest of the command line.
const TERMINALS: &[(&str, &[&str])] = &[
    ("kgx", &["--"]),
    ("gnome-terminal", &["--"]),
    ("ptyxis", &["--"]),
    ("konsole", &["-e"]),
    ("xfce4-terminal", &["-x"]),
    ("mate-terminal", &["-x"]),
    ("qterminal", &["-e"]),
    ("lxterminal", &["-e"]),
    ("foot", &[]),
    ("alacritty", &["-e"]),
    ("kitty", &[]),
    ("wezterm", &["start", "--"]),
    ("ghostty", &["-e"]),
    ("terminator", &["-x"]),
    ("tilix", &["-e"]),
    ("terminology", &["-e"]),
    ("urxvt", &["-e"]),
    ("st", &["-e"]),
    ("xterm", &["-e"]),
];

/// Find a terminal emulator: `xdg-terminal-exec`, then `$TERMINAL`, then the native terminal of
/// the current desktop, then a list of common terminals. Blocking (`$PATH` search).
pub fn detect_terminal(desktops: &[String]) -> Option<Terminal> {
    if let Some(p) = crate::xdg::find_executable("xdg-terminal-exec") {
        return Some(Terminal { program: p, exec_args: Vec::new() });
    }
    if let Ok(t) = std::env::var("TERMINAL") {
        let mut words = t.split_whitespace();
        if let Some(prog) = words.next()
            && let Some(p) = crate::xdg::find_executable(prog)
        {
            let base = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
            let mut args: Vec<String> = words.map(String::from).collect();
            match TERMINALS.iter().find(|(n, _)| *n == base) {
                Some((_, a)) => args.extend(a.iter().map(|s| s.to_string())),
                None => args.push("-e".into()),
            }
            return Some(Terminal { program: p, exec_args: args });
        }
    }
    let preferred: &[&str] = match desktops.first().map(|d| d.to_ascii_uppercase()).as_deref() {
        Some("GNOME") | Some("UNITY") | Some("PANTHEON") | Some("BUDGIE") => &["kgx", "ptyxis", "gnome-terminal"],
        Some("KDE") => &["konsole"],
        Some("XFCE") => &["xfce4-terminal"],
        Some("MATE") => &["mate-terminal"],
        Some("LXQT") => &["qterminal"],
        Some("LXDE") => &["lxterminal"],
        _ => &[],
    };
    preferred.iter().chain(TERMINALS.iter().map(|(n, _)| n)).find_map(|name| {
        let p = crate::xdg::find_executable(name)?;
        let args = TERMINALS.iter().find(|(n, _)| n == name).map(|(_, a)| a.iter().map(|s| s.to_string()).collect()).unwrap_or_default();
        Some(Terminal { program: p, exec_args: args })
    })
}

fn launch_error(name: &str, detail: impl Into<String>) -> Error {
    Error::new(ErrorKind::Launch, format!("The application “{name}” can’t be opened.")).with_detail(detail)
}

/// Spawn `argv` fully detached: in a new session, reparented to init (double fork, so no
/// zombie is left behind and no thread waits for it), stdin from `/dev/null`. Errors from
/// `exec` (missing program, permissions) are reported.
pub fn spawn_detached(argv: &[String], cwd: Option<&Path>, env: &[(String, String)]) -> std::io::Result<()> {
    let (prog, args) = argv.split_first().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "empty command"))?;
    let mut cmd = Command::new(prog);
    cmd.args(args).stdin(Stdio::null());
    if let Some(d) = cwd.filter(|d| d.is_dir()) {
        cmd.current_dir(d);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    // SAFETY: only async-signal-safe calls (setsid, fork, _exit) run between fork and exec.
    // The grandchild inherits std's CLOEXEC error pipe, so a failing exec is still reported
    // to `spawn` below; the intermediate child exits at once.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            match libc::fork() {
                -1 => Err(std::io::Error::last_os_error()),
                0 => Ok(()),
                _ => libc::_exit(0),
            }
        });
    }
    let mut child = cmd.spawn()?;
    // Reap the intermediate process (it has already exited or is about to).
    let _ = child.wait();
    Ok(())
}

fn activation_env(opts: &LaunchOptions, app: &AppInfo) -> Vec<(String, String)> {
    let mut env = opts.env.clone();
    if let Some(t) = &opts.activation_token {
        env.push(("XDG_ACTIVATION_TOKEN".into(), t.clone()));
        env.push(("DESKTOP_STARTUP_ID".into(), t.clone()));
    }
    env.push(("GIO_LAUNCHED_DESKTOP_FILE".into(), app.path.to_string_lossy().into_owned()));
    env.push(("GIO_LAUNCHED_DESKTOP_FILE_PID".into(), std::process::id().to_string()));
    env
}

/// Launch the application `app` with target URIs (`file://` or remote). See the module docs on
/// blocking.
///
/// `DBusActivatable` applications are activated over the session bus
/// (`org.freedesktop.Application.Open`/`Activate`/`ActivateAction`); if that fails the `Exec`
/// line is used. `Terminal=true` entries run inside [`detect_terminal`]'s terminal.
pub fn launch(app: &AppInfo, uris: &[String], opts: &LaunchOptions, desktops: &[String]) -> Result<()> {
    if app.entry_type != EntryType::Application {
        // `Type=Link` entries are resolved by `AppDatabase::launch`, which knows the handlers.
        return Err(launch_error(&app.name, "not an application"));
    }
    let action = match &opts.action {
        Some(id) => Some(app.actions.iter().find(|a| &a.id == id).ok_or_else(|| launch_error(&app.name, format!("unknown action {id}")))?),
        None => None,
    };
    if app.dbus_activatable {
        match dbus_activate(app, uris, action.map(|a| a.id.as_str()), opts) {
            Ok(()) => return Ok(()),
            Err(e) => log::info!("D-Bus activation of {} failed, falling back to Exec: {e:?}", app.id),
        }
    }
    let exec = match action {
        Some(a) => a.exec.as_deref(),
        None => app.exec.as_deref(),
    }
    .ok_or_else(|| launch_error(&app.name, "no command line"))?;
    let args = parse_exec(exec).map_err(|e| launch_error(&app.name, e.detail.unwrap_or_default()))?;
    let ctx = ExpandContext { icon: app.icon.as_deref(), name: &app.name, desktop_file: Some(&app.path) };
    let invocations = expand(&args, uris, &ctx)?;
    let terminal = if app.terminal {
        Some(detect_terminal(desktops).ok_or_else(|| {
            Error::new(ErrorKind::Launch, format!("The application “{}” can’t be opened because no terminal application was found.", app.name))
        })?)
    } else {
        None
    };
    let cwd = app.working_dir.clone().or_else(|| opts.working_dir.clone()).unwrap_or_else(crate::xdg::home_dir);
    let env = activation_env(opts, app);
    for argv in invocations {
        if crate::xdg::find_executable(&argv[0]).is_none() {
            return Err(launch_error(&app.name, format!("the program “{}” was not found", argv[0])));
        }
        let argv = match &terminal {
            Some(t) => t.wrap(&argv),
            None => argv,
        };
        spawn_detached(&argv, Some(&cwd), &env).map_err(|e| launch_error(&app.name, e.to_string()))?;
    }
    Ok(())
}

fn platform_data(opts: &LaunchOptions) -> HashMap<String, zbus::OwnedVariant> {
    let mut m = HashMap::new();
    if let Some(t) = &opts.activation_token {
        m.insert("activation-token".to_string(), zbus::OwnedVariant::from(zbus::Str::from(t.clone())));
        m.insert("desktop-startup-id".to_string(), zbus::OwnedVariant::from(zbus::Str::from(t.clone())));
    }
    m
}

/// Activate a `DBusActivatable` application through `org.freedesktop.Application`.
pub fn dbus_activate(app: &AppInfo, uris: &[String], action: Option<&str>, opts: &LaunchOptions) -> Result<()> {
    let name = app.dbus_name().ok_or_else(|| launch_error(&app.name, "desktop file ID is not a valid bus name"))?;
    let path = app.dbus_object_path().unwrap_or_default();
    let pd = platform_data(opts);
    zbus::block_on(async move {
        let conn = zbus::connection::Builder::session().method_timeout(Duration::from_secs(25)).build().await?;
        let iface = Some("org.freedesktop.Application");
        match action {
            Some(a) => {
                let params: Vec<zbus::OwnedVariant> = Vec::new();
                conn.call_method(Some(name.as_str()), path.as_str(), iface, "ActivateAction", &(a, params, pd)).await?;
            }
            None if uris.is_empty() => {
                conn.call_method(Some(name.as_str()), path.as_str(), iface, "Activate", &(pd,)).await?;
            }
            None => {
                conn.call_method(Some(name.as_str()), path.as_str(), iface, "Open", &(uris, pd)).await?;
            }
        }
        Ok::<(), zbus::Error>(())
    })
    .map_err(|e| launch_error(&app.name, e.to_string()))
}
