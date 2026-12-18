//! Parent window identifiers (the `parent_window` argument of portal calls).
//!
//! See the "Window identifiers" chapter of the XDG Desktop Portal documentation. Two forms
//! exist:
//!
//! * `wayland:<handle>` — a handle the application obtained from the compositor with
//!   `zxdg_exporter_v2.export_toplevel` (xdg-foreign). The chooser window can call
//!   `zxdg_importer_v2.import_toplevel(handle)` and then `zxdg_imported_v2.set_parent_of(surface)`
//!   to become a transient child of the application window, and additionally use
//!   `xdg_wm_dialog_v1` to mark itself modal when [`ChooserOptions::modal`] is set.
//! * `x11:<XID>` — a hexadecimal X11 window id. An X11 chooser sets `WM_TRANSIENT_FOR` to this
//!   window (and `_NET_WM_STATE_MODAL` when modal). A native Wayland chooser cannot be parented
//!   to an XWayland window; for it the id is informational only.
//!
//! An empty string means the application did not give a parent.
//!
//! Whether parenting works depends on the compositor offering xdg-foreign *and* on the
//! application exporting a handle. Many compositors do not implement xdg-foreign, so a UI must
//! treat the import as best effort: if the importer global is missing or the import fails (the
//! `destroyed` event of `zxdg_imported_v2`), it shows the chooser as an ordinary centred window.
//! This crate never talks to the display server; it only parses the string.
//!
//! [`ChooserOptions::modal`]: crate::ChooserOptions::modal

use std::fmt;

/// A parsed `parent_window` identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum ParentWindow {
    /// No parent was given (empty string).
    #[default]
    None,
    /// An xdg-foreign exported toplevel handle.
    Wayland {
        /// The opaque handle to pass to `zxdg_importer_v2.import_toplevel`.
        handle: String,
    },
    /// An X11 window id (`x11:` prefix, hexadecimal).
    X11 {
        /// The window id, as used by `WM_TRANSIENT_FOR`.
        xid: u32,
    },
    /// Something this crate does not understand, kept verbatim.
    Unknown(String),
}

impl ParentWindow {
    /// Parses a `parent_window` string. Never fails: unrecognized input becomes
    /// [`ParentWindow::Unknown`].
    pub fn parse(s: &str) -> Self {
        if s.is_empty() {
            return Self::None;
        }
        if let Some(handle) = s.strip_prefix("wayland:") {
            if handle.is_empty() || handle.chars().any(char::is_control) {
                return Self::Unknown(s.to_owned());
            }
            return Self::Wayland {
                handle: handle.to_owned(),
            };
        }
        if let Some(id) = s.strip_prefix("x11:") {
            let digits = id
                .strip_prefix("0x")
                .or_else(|| id.strip_prefix("0X"))
                .unwrap_or(id);
            return match u32::from_str_radix(digits, 16) {
                Ok(xid) if xid != 0 && !digits.starts_with('+') => Self::X11 { xid },
                _ => Self::Unknown(s.to_owned()),
            };
        }
        Self::Unknown(s.to_owned())
    }

    /// Whether any parent was given.
    pub fn is_some(&self) -> bool {
        !matches!(self, Self::None)
    }

    /// The xdg-foreign handle, for a Wayland parent.
    pub fn wayland_handle(&self) -> Option<&str> {
        match self {
            Self::Wayland { handle } => Some(handle),
            _ => None,
        }
    }

    /// The X11 window id, for an X11 parent.
    pub fn x11_window(&self) -> Option<u32> {
        match self {
            Self::X11 { xid } => Some(*xid),
            _ => None,
        }
    }
}

impl fmt::Display for ParentWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => Ok(()),
            Self::Wayland { handle } => write!(f, "wayland:{handle}"),
            Self::X11 { xid } => write!(f, "x11:{xid:x}"),
            Self::Unknown(s) => f.write_str(s),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ParentWindow;

    #[test]
    fn parses_identifiers() {
        assert_eq!(ParentWindow::parse(""), ParentWindow::None);
        assert_eq!(
            ParentWindow::parse("wayland:abc-123"),
            ParentWindow::Wayland {
                handle: "abc-123".into()
            }
        );
        assert_eq!(
            ParentWindow::parse("wayland:abc-123").wayland_handle(),
            Some("abc-123")
        );
        assert_eq!(
            ParentWindow::parse("x11:1e00007"),
            ParentWindow::X11 { xid: 0x1e00007 }
        );
        assert_eq!(
            ParentWindow::parse("x11:0x1e00007").x11_window(),
            Some(0x1e00007)
        );
        for bad in [
            "x11:zz",
            "x11:",
            "x11:0",
            "x11:+12",
            "x11:1ffffffff",
            "wayland:",
            "mir:1",
        ] {
            assert!(
                matches!(ParentWindow::parse(bad), ParentWindow::Unknown(_)),
                "{bad}"
            );
        }
        assert_eq!(
            ParentWindow::parse("x11:1e00007").to_string(),
            "x11:1e00007"
        );
        assert_eq!(ParentWindow::parse("wayland:h").to_string(), "wayland:h");
        assert!(!ParentWindow::parse("").is_some());
    }
}
