//! `org.freedesktop.FileManager1`: lets other applications ("Show in folder" in browsers,
//! download managers, IDEs) ask the file manager to open folders, reveal items or show their
//! properties.

use std::sync::Arc;

use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::{Connection, interface};

use crate::{Bus, PortalError, request_name};

/// The well-known name of the service.
pub const FILE_MANAGER_BUS_NAME: &str = "org.freedesktop.FileManager1";
/// The object path of the service.
pub const FILE_MANAGER_OBJECT_PATH: &str = "/org/freedesktop/FileManager1";

/// Receives FileManager1 calls. Called on a D-Bus worker thread: hand the work to the UI thread
/// and return promptly.
///
/// `uris` are as sent by the caller, usually `file://` URIs (use [`crate::file_uri_to_path`]);
/// callers sometimes send plain absolute paths, which should be accepted too. `startup_id` is a
/// startup-notification id (X11) or xdg-activation token (Wayland) to activate the window with;
/// it may be empty.
pub trait FileManagerHandler: Send + Sync + 'static {
    /// Open each folder in a window.
    fn show_folders(&self, uris: Vec<String>, startup_id: String);
    /// Open the containing folder of each item and select the item.
    fn show_items(&self, uris: Vec<String>, startup_id: String);
    /// Show the Get Info window of each item.
    fn show_item_properties(&self, uris: Vec<String>, startup_id: String);
}

impl<T: FileManagerHandler + ?Sized> FileManagerHandler for Arc<T> {
    fn show_folders(&self, uris: Vec<String>, startup_id: String) {
        (**self).show_folders(uris, startup_id)
    }
    fn show_items(&self, uris: Vec<String>, startup_id: String) {
        (**self).show_items(uris, startup_id)
    }
    fn show_item_properties(&self, uris: Vec<String>, startup_id: String) {
        (**self).show_item_properties(uris, startup_id)
    }
}

/// When to claim `org.freedesktop.FileManager1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileManagerClaim {
    /// The user made Finder the default file manager (configuration flag): replace the current
    /// owner if it allows replacement, otherwise wait in the bus queue and take over when it
    /// exits.
    OptedIn,
    /// Claim only if nobody owns the name (`DO_NOT_QUEUE`), and hand it over to any file manager
    /// that later asks to replace us.
    IfUnowned,
}

/// The outcome of the claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileManagerStatus {
    /// We own the name and serve calls.
    Owner,
    /// Another process owns the name; we are queued and get it when it leaves
    /// ([`FileManagerClaim::OptedIn`] only).
    Queued,
    /// Another process owns the name and we did not queue; nothing is served.
    OwnedElsewhere,
}

/// A FileManager1 service. Dropping it disconnects and releases the name.
#[derive(Debug)]
pub struct FileManagerHandle {
    conn: Option<Connection>,
    status: FileManagerStatus,
}

impl FileManagerHandle {
    /// The claim result at start-up. (With [`FileManagerClaim::IfUnowned`] the name can later
    /// be taken over by another file manager.)
    pub fn status(&self) -> FileManagerStatus {
        self.status
    }

    /// The connection, unless the name was owned elsewhere.
    pub fn connection(&self) -> Option<&Connection> {
        self.conn.as_ref()
    }
}

/// Starts the FileManager1 service. Must not be called from a D-Bus worker thread.
pub fn run_file_manager_service<H: FileManagerHandler>(
    handler: H,
    claim: FileManagerClaim,
    bus: Bus,
) -> Result<FileManagerHandle, PortalError> {
    zbus::block_on(serve_file_manager_service(handler, claim, bus))
}

/// Async form of [`run_file_manager_service`].
pub async fn serve_file_manager_service<H: FileManagerHandler>(
    handler: H,
    claim: FileManagerClaim,
    bus: Bus,
) -> Result<FileManagerHandle, PortalError> {
    let conn = bus
        .builder()?
        .serve_at(
            FILE_MANAGER_OBJECT_PATH,
            FileManagerIface {
                handler: Arc::new(handler),
            },
        )
        .build()
        .await?;
    let flags = match claim {
        FileManagerClaim::OptedIn => RequestNameFlags::REPLACE_EXISTING,
        FileManagerClaim::IfUnowned => {
            RequestNameFlags::DO_NOT_QUEUE | RequestNameFlags::ALLOW_REPLACEMENT
        }
    };
    let status = match request_name(&conn, FILE_MANAGER_BUS_NAME, flags).await? {
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => FileManagerStatus::Owner,
        RequestNameReply::InQueue => FileManagerStatus::Queued,
        RequestNameReply::Exists => FileManagerStatus::OwnedElsewhere,
    };
    log::info!("portal: {FILE_MANAGER_BUS_NAME} claim ({claim:?}): {status:?}");
    let conn = match status {
        FileManagerStatus::OwnedElsewhere => {
            let _ = conn.close().await;
            None
        }
        _ => Some(conn),
    };
    Ok(FileManagerHandle { conn, status })
}

struct FileManagerIface {
    handler: Arc<dyn FileManagerHandler>,
}

#[interface(name = "org.freedesktop.FileManager1")]
impl FileManagerIface {
    fn show_folders(&self, uris: Vec<String>, startup_id: String) {
        self.handler.show_folders(uris, startup_id);
    }

    fn show_items(&self, uris: Vec<String>, startup_id: String) {
        self.handler.show_items(uris, startup_id);
    }

    fn show_item_properties(&self, uris: Vec<String>, startup_id: String) {
        self.handler.show_item_properties(uris, startup_id);
    }
}
