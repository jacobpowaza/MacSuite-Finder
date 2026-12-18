//! D-Bus integration for MacSuite Finder.
//!
//! * [`run_portal_backend`] — an `org.freedesktop.impl.portal.FileChooser` (version 4) backend
//!   for xdg-desktop-portal. The UI is abstract: the application implements [`ChooserUi`].
//! * [`run_file_manager_service`] — `org.freedesktop.FileManager1` (ShowFolders, ShowItems,
//!   ShowItemProperties), claimed only when opted in or unowned.
//! * [`SingleInstance`] — owns `dev.macsuite.Finder` with `org.freedesktop.Application` so a
//!   second launch forwards its arguments to the running instance and exits.
//!
//! Synchronous entry points use `zbus::block_on` and must not be called from a D-Bus worker
//! thread (such as from inside a [`ChooserUi`] callback). Each has an async twin.

#![warn(missing_docs)]

mod backend;
mod chooser;
mod dbusval;
mod file_manager;
mod glob;
mod single_instance;
mod uri;
mod window;

pub use backend::{
    BackendOptions, FILE_CHOOSER_VERSION, PORTAL_BUS_NAME, PORTAL_FRONTEND_NAME,
    PORTAL_OBJECT_PATH, PortalHandle, RESPONSE_CANCELLED, RESPONSE_OTHER, RESPONSE_SUCCESS,
    run_portal_backend, run_portal_backend_with, serve_portal_backend,
};
pub use chooser::{
    ChannelUi, Choice, ChooserEvent, ChooserKind, ChooserOptions, ChooserReply, ChooserRequest,
    ChooserUi, FileFilter, FilterPattern, Picked, RequestId, encode_file_names,
};
pub use file_manager::{
    FILE_MANAGER_BUS_NAME, FILE_MANAGER_OBJECT_PATH, FileManagerClaim, FileManagerHandle,
    FileManagerHandler, FileManagerStatus, run_file_manager_service, serve_file_manager_service,
};
pub use glob::glob_match_ci;
pub use single_instance::{
    APP_ID, APP_OBJECT_PATH, ApplicationHandler, Instance, LaunchRequest, PlatformData,
    PrimaryHandle, SingleInstance, args_to_uris,
};
pub use uri::{
    UriError, decode_byte_path, encode_byte_path, file_uri_to_path, normalize_absolute,
    path_to_file_uri,
};
pub use window::ParentWindow;

/// Which message bus to connect to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Bus {
    /// The user's session bus (`DBUS_SESSION_BUS_ADDRESS`).
    #[default]
    Session,
    /// A bus at an explicit D-Bus address, e.g. a private test bus.
    Address(String),
}

impl Bus {
    pub(crate) fn builder(&self) -> Result<zbus::connection::Builder<'static>, PortalError> {
        Ok(match self {
            Self::Session => zbus::connection::Builder::session(),
            Self::Address(addr) => zbus::connection::Builder::address(addr.as_str()),
        })
    }
}

/// Requests a name, reporting an existing owner as `Exists` rather than an error.
pub(crate) async fn request_name(
    conn: &zbus::Connection,
    name: &str,
    flags: zbus::fdo::RequestNameFlags,
) -> Result<zbus::fdo::RequestNameReply, PortalError> {
    match conn.request_name_with_flags(name, flags).await {
        Ok(reply) => Ok(reply),
        Err(zbus::Error::NameTaken) => Ok(zbus::fdo::RequestNameReply::Exists),
        Err(e) => Err(e.into()),
    }
}

/// Errors of this crate.
#[derive(Debug, thiserror::Error)]
pub enum PortalError {
    /// A D-Bus failure (no bus, connection lost, call failed).
    #[error("D-Bus error: {0}")]
    DBus(#[from] zbus::Error),
    /// Another process owns the bus name.
    #[error("the D-Bus name {0} is owned by another process")]
    NameTaken(String),
}

impl From<zbus::fdo::Error> for PortalError {
    fn from(e: zbus::fdo::Error) -> Self {
        Self::DBus(e.into())
    }
}
