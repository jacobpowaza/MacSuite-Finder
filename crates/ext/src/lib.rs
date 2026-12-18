//! Quick Actions for MacSuite Finder: discovery, conditions and execution.
//!
//! Sources (see `README.md` for formats and the compatibility table):
//! 1. Settings ▸ Actions items ([`CustomActionDef`], converted with [`from_custom`]).
//! 2. Extensions: `$XDG_DATA_HOME/macsuite-finder/extensions/<id>/extension.toml`.
//! 3. Nautilus scripts: `$XDG_DATA_HOME/nautilus/scripts`.
//! 4. Thunar custom actions: `$XDG_CONFIG_HOME/Thunar/uca.xml`.
//! 5. Dolphin service menus: `kio/servicemenus/*.desktop` in `$XDG_DATA_HOME` and
//!    `$XDG_DATA_DIRS`.
//!
//! Typical use:
//! ```no_run
//! # use ext::*;
//! let mut reg = Registry::new();
//! reg.refresh(); // blocking stat()s / parsing: call from a worker
//! let ctx = Context::selection("/home/me/Pictures", vec![Item::new("/home/me/Pictures/a.png", false, "image/png")]);
//! let menu: Vec<&Action> = reg.actions_for(&ctx); // pure, microseconds
//! reg.run_tests(&ctx, |passed| { /* wake the UI, rebuild the menu with actions_for */ });
//! let launcher = Launcher { terminal: Some(vec!["xdg-terminal-exec".into()]) };
//! let handle = run(menu[0], &ctx, &launcher, |outcome| {
//!     if let Some(err) = outcome.error() { /* show err.message, err.detail */ }
//! });
//! # handle.cancel();
//! ```

pub mod conditions;
pub mod exec;
pub mod model;
pub mod registry;
pub mod sources;
pub mod template;
pub mod uri;
pub mod xdg;

mod keyfile;

pub use conditions::{Conditions, FileClasses, Kinds};
pub use exec::{ActionError, Launcher, RunHandle, RunOutcome, RunStatus, STDERR_CAP, prepare, run};
pub use model::{Action, Context, Exec, Geometry, Icon, Item, Problem, Source};
pub use registry::{Registry, TEST_BUDGET};
pub use sources::ExtensionInfo;
pub use sources::custom::{CustomActionDef, from_custom};
pub use sources::extension::SCHEMA;
pub use template::{CommandTemplate, Invocation, Syntax};
pub use xdg::XdgDirs;
