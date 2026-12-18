//! Settings ▸ Actions items (the app's `prefs::CustomAction`), converted to the shared model.

use crate::conditions::{Conditions, Kinds};
use crate::model::{Action, Exec, Icon, Source};
use crate::template::{CommandTemplate, Cwd, Syntax};

/// Mirror of the app's `prefs::CustomAction` (same fields, same meaning), so the app can convert
/// its settings without this crate depending on it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CustomActionDef {
    pub name: String,
    /// "" (none), "symbol:<name>", "app:<desktop file id>" or the path of an image file.
    pub icon: String,
    /// Shell command; `%F` selected paths, `%f` first path, `%d` current folder, `%n` names,
    /// `%%` a literal %. With nothing selected, `%F`/`%f`/`%n` refer to the current folder.
    pub command: String,
    /// "items", "files", "folders", "background" or "all".
    pub show_for: String,
    pub terminal: bool,
    pub enabled: bool,
}

/// Convert Settings ▸ Actions item number `index` (its id becomes `own:<index>`). Fails with a
/// user-facing reason when it can't run (no name; no command outside a terminal; unbalanced
/// quotes). The semantics match the app's existing `actions.rs`, except that placeholders are
/// passed as positional parameters instead of being pasted quoted into the command, which also
/// makes `'%f'` and `"%f"` work as users expect.
pub fn from_custom(index: usize, def: &CustomActionDef) -> Result<Action, String> {
    if def.name.trim().is_empty() {
        return Err("The action has no name.".into());
    }
    let kinds = match def.show_for.as_str() {
        "all" => Kinds::ALL,
        "background" => Kinds { files: false, folders: false, background: true },
        "files" => Kinds { files: true, folders: false, background: false },
        "folders" => Kinds { files: false, folders: true, background: false },
        _ => Kinds::ITEMS,
    };
    let cmd = def.command.trim();
    let (text, cwd) = if def.terminal {
        // The shell stays open after the command so its output can be read (as before).
        (if cmd.is_empty() { "exec \"${SHELL:-sh}\"".to_string() } else { format!("{cmd}\nexec \"${{SHELL:-sh}}\"") }, Cwd::SingleFolderOrFolder)
    } else {
        if cmd.is_empty() {
            return Err(format!("“{}” has no command. Add one in Settings ▸ Actions.", def.name));
        }
        (cmd.to_string(), Cwd::Folder)
    };
    let mut t = CommandTemplate::command_line(&text, Syntax::Custom, cwd)?;
    t.caption = def.name.clone();
    Ok(Action {
        id: format!("own:{index}"),
        name: def.name.clone(),
        description: String::new(),
        icon: Icon::from_spec(&def.icon, None),
        source: Source::Own,
        submenu: Vec::new(),
        show_in_menu: true,
        conditions: Conditions { kinds, ..Default::default() }.compile()?,
        exec: Exec::Command(t),
        terminal: def.terminal,
        enabled: def.enabled,
        origin: None,
    })
}
