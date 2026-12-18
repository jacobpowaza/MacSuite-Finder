//! The `org.freedesktop.impl.portal.FileChooser` and `org.freedesktop.impl.portal.Request`
//! D-Bus objects.

use std::collections::HashMap;
use std::sync::Arc;

use futures_lite::StreamExt;
use zbus::fdo::{self, DBusProxy, RequestNameFlags, RequestNameReply};
use zbus::message::Header;
use zbus::{Connection, OwnedObjectPath, OwnedVariant, interface};

use crate::chooser::{
    ChooserKind, ChooserOptions, ChooserReply, ChooserRequest, ChooserUi, Outcome, RequestId,
    validate,
};
use crate::window::ParentWindow;
use crate::{Bus, PortalError, request_name};

/// The bus name the backend claims; `macsuite.portal` refers to it.
pub const PORTAL_BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.macsuite";
/// The object path portal backends serve.
pub const PORTAL_OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
/// The well-known name of the xdg-desktop-portal frontend.
pub const PORTAL_FRONTEND_NAME: &str = "org.freedesktop.portal.Desktop";
/// The FileChooser interface version implemented.
pub const FILE_CHOOSER_VERSION: u32 = 4;

/// Portal response code: success.
pub const RESPONSE_SUCCESS: u32 = 0;
/// Portal response code: the user cancelled.
pub const RESPONSE_CANCELLED: u32 = 1;
/// Portal response code: the interaction ended some other way.
pub const RESPONSE_OTHER: u32 = 2;

/// Configuration of [`run_portal_backend_with`].
#[derive(Debug, Clone)]
pub struct BackendOptions {
    /// Which bus to connect to.
    pub bus: Bus,
    /// The name to claim (default [`PORTAL_BUS_NAME`]).
    pub bus_name: String,
    /// Only accept calls from the current owner of `org.freedesktop.portal.Desktop` (the
    /// xdg-desktop-portal frontend), rejecting everyone else with `AccessDenied`. The frontend is
    /// what identifies the calling application and enforces sandbox rules; letting other peers
    /// call the backend directly would let them spoof `app_id`. Default `true`.
    pub require_frontend_caller: bool,
}

impl Default for BackendOptions {
    fn default() -> Self {
        Self {
            bus: Bus::Session,
            bus_name: PORTAL_BUS_NAME.to_owned(),
            require_frontend_caller: true,
        }
    }
}

/// A running portal backend. Dropping it (or [`shutdown`](Self::shutdown)) disconnects from the
/// bus, which releases the name and ends any open requests.
#[derive(Debug)]
pub struct PortalHandle {
    conn: Connection,
    name: String,
}

impl PortalHandle {
    /// The underlying connection.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// The claimed bus name.
    pub fn bus_name(&self) -> &str {
        &self.name
    }

    /// Blocks the calling thread until the bus connection closes (for a dedicated backend
    /// process). Must not be called from a D-Bus worker thread.
    pub fn wait(&self) {
        zbus::block_on(self.conn.closed());
    }

    /// Releases the name and closes the connection. Must not be called from a D-Bus worker
    /// thread; use [`close`](Self::close) from async code.
    pub fn shutdown(self) {
        zbus::block_on(self.close());
    }

    /// Async form of [`shutdown`](Self::shutdown).
    pub async fn close(self) {
        let _ = self.conn.release_name(self.name.as_str()).await;
        let _ = self.conn.close().await;
    }
}

/// Starts the FileChooser backend on the session bus with default options.
///
/// Claims [`PORTAL_BUS_NAME`] and serves [`PORTAL_OBJECT_PATH`]. Fails with
/// [`PortalError::NameTaken`] if another process already owns the name. Must not be called from
/// a D-Bus worker thread (it uses `zbus::block_on`); see [`serve_portal_backend`].
pub fn run_portal_backend<U: ChooserUi>(ui: U) -> Result<PortalHandle, PortalError> {
    run_portal_backend_with(ui, BackendOptions::default())
}

/// [`run_portal_backend`] with explicit options.
pub fn run_portal_backend_with<U: ChooserUi>(
    ui: U,
    options: BackendOptions,
) -> Result<PortalHandle, PortalError> {
    zbus::block_on(serve_portal_backend(ui, options))
}

/// Async form of [`run_portal_backend_with`].
pub async fn serve_portal_backend<U: ChooserUi>(
    ui: U,
    options: BackendOptions,
) -> Result<PortalHandle, PortalError> {
    let shared = Arc::new(Shared {
        ui: Arc::new(ui),
        require_frontend_caller: options.require_frontend_caller,
    });
    let conn = options
        .bus
        .builder()?
        .serve_at(PORTAL_OBJECT_PATH, FileChooserIface { shared })
        .build()
        .await?;
    let flags = RequestNameFlags::DO_NOT_QUEUE;
    match request_name(&conn, &options.bus_name, flags).await? {
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => {}
        RequestNameReply::Exists | RequestNameReply::InQueue => {
            return Err(PortalError::NameTaken(options.bus_name));
        }
    }
    log::info!(
        "portal: FileChooser backend serving as {}",
        options.bus_name
    );
    Ok(PortalHandle {
        conn,
        name: options.bus_name,
    })
}

struct Shared {
    ui: Arc<dyn ChooserUi>,
    require_frontend_caller: bool,
}

struct FileChooserIface {
    shared: Arc<Shared>,
}

type Response = (u32, HashMap<String, OwnedVariant>);

#[interface(name = "org.freedesktop.impl.portal.FileChooser")]
impl FileChooserIface {
    /// Ask the user to pick files to open.
    #[allow(clippy::too_many_arguments)]
    #[zbus(out_args("response", "results"))]
    async fn open_file(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: HashMap<String, OwnedVariant>,
    ) -> fdo::Result<Response> {
        let call = Call::new(
            ChooserKind::Open,
            handle,
            app_id,
            parent_window,
            title,
            options,
        );
        self.shared.run(&hdr, conn, call).await
    }

    /// Ask the user for a location to save one file.
    #[allow(clippy::too_many_arguments)]
    #[zbus(out_args("response", "results"))]
    async fn save_file(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: HashMap<String, OwnedVariant>,
    ) -> fdo::Result<Response> {
        let call = Call::new(
            ChooserKind::Save,
            handle,
            app_id,
            parent_window,
            title,
            options,
        );
        self.shared.run(&hdr, conn, call).await
    }

    /// Ask the user for a folder to save several files into.
    #[allow(clippy::too_many_arguments)]
    #[zbus(out_args("response", "results"))]
    async fn save_files(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: HashMap<String, OwnedVariant>,
    ) -> fdo::Result<Response> {
        let call = Call::new(
            ChooserKind::SaveFiles,
            handle,
            app_id,
            parent_window,
            title,
            options,
        );
        self.shared.run(&hdr, conn, call).await
    }

    /// The implemented interface version.
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        FILE_CHOOSER_VERSION
    }
}

struct Call {
    kind: ChooserKind,
    handle: OwnedObjectPath,
    app_id: String,
    parent_window: String,
    title: String,
    options: HashMap<String, OwnedVariant>,
}

impl Call {
    fn new(
        kind: ChooserKind,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: HashMap<String, OwnedVariant>,
    ) -> Self {
        Self {
            kind,
            handle,
            app_id,
            parent_window,
            title,
            options,
        }
    }
}

impl Shared {
    async fn run(&self, hdr: &Header<'_>, conn: &Connection, call: Call) -> fdo::Result<Response> {
        let caller = hdr
            .sender()
            .map(|s| s.to_string())
            .ok_or_else(|| fdo::Error::AccessDenied("call has no sender".into()))?;
        let dbus = DBusProxy::new(conn).await?;
        if self.require_frontend_caller {
            let frontend = dbus
                .get_name_owner(PORTAL_FRONTEND_NAME.try_into()?)
                .await
                .map(|o| o.to_string())
                .ok();
            if frontend.as_deref() != Some(caller.as_str()) {
                log::warn!(
                    "portal: rejecting {} from {caller}, which is not {PORTAL_FRONTEND_NAME}",
                    call.kind.method_name()
                );
                return Err(fdo::Error::AccessDenied(format!(
                    "only {PORTAL_FRONTEND_NAME} may call this backend"
                )));
            }
        }

        let id = RequestId(call.handle.as_str().to_owned());
        let request = ChooserRequest {
            id: id.clone(),
            kind: call.kind,
            app_id: call.app_id,
            parent: ParentWindow::parse(&call.parent_window),
            options: ChooserOptions::parse(call.kind, &call.options),
            title: call.title,
        };
        log::debug!(
            "portal: {} {id} for {:?}",
            call.kind.method_name(),
            request.app_id
        );

        let (tx, rx) = async_channel::bounded(1);
        let request_object = RequestIface {
            caller: caller.clone(),
            id: id.clone(),
            tx: tx.clone(),
            ui: self.ui.clone(),
        };
        let server = conn.object_server();
        if server.at(&call.handle, request_object).await?.is_some() {
            return Err(fdo::Error::Failed(format!("request {id} is already open")));
        }
        let response = self.serve(&dbus, &caller, request, tx, rx).await;
        // Unexport the Request object however the request ended.
        if let Err(e) = server.remove::<RequestIface, _>(&call.handle).await {
            log::warn!("portal: could not unexport {id}: {e}");
        }
        response
    }

    async fn serve(
        &self,
        dbus: &DBusProxy<'_>,
        caller: &str,
        request: ChooserRequest,
        tx: async_channel::Sender<Outcome>,
        rx: async_channel::Receiver<Outcome>,
    ) -> fdo::Result<Response> {
        let id = request.id.clone();
        // Watch for the caller leaving the bus: subscribe first, then check it is still there,
        // so a disconnect cannot slip between the two.
        let mut gone = dbus
            .receive_name_owner_changed_with_args(&[(0, caller)])
            .await?;
        if !dbus.name_has_owner(caller.try_into()?).await? {
            return Ok((RESPONSE_OTHER, HashMap::new()));
        }

        self.ui
            .open(request.clone(), ChooserReply::new(id.clone(), tx));

        let outcome = futures_lite::future::or(
            async { rx.recv().await.unwrap_or(Outcome::Failed) },
            async {
                match gone.next().await {
                    Some(_) => Outcome::CallerGone,
                    None => std::future::pending().await,
                }
            },
        )
        .await;
        // Anything the UI answers from now on is ignored.
        rx.close();

        let response = match outcome {
            Outcome::Picked(picked) => match validate(&request, picked) {
                Ok(results) => (RESPONSE_SUCCESS, results.into_wire()),
                Err(why) => {
                    log::error!("portal: rejecting chooser result for {id}: {why}");
                    (RESPONSE_OTHER, HashMap::new())
                }
            },
            Outcome::Cancelled | Outcome::Closed => (RESPONSE_CANCELLED, HashMap::new()),
            Outcome::Failed => (RESPONSE_OTHER, HashMap::new()),
            Outcome::CallerGone => {
                log::debug!("portal: caller of {id} left the bus");
                self.ui.cancel(&id);
                (RESPONSE_OTHER, HashMap::new())
            }
        };
        Ok(response)
    }
}

struct RequestIface {
    caller: String,
    id: RequestId,
    tx: async_channel::Sender<Outcome>,
    ui: Arc<dyn ChooserUi>,
}

#[interface(name = "org.freedesktop.impl.portal.Request")]
impl RequestIface {
    /// Ends the request without a result; the chooser is closed.
    async fn close(&self, #[zbus(header)] hdr: Header<'_>) -> fdo::Result<()> {
        let sender = hdr.sender().map(|s| s.to_string());
        if sender.as_deref() != Some(self.caller.as_str()) {
            return Err(fdo::Error::AccessDenied(
                "only the caller that opened the request may close it".into(),
            ));
        }
        if self.tx.try_send(Outcome::Closed).is_ok() {
            self.ui.cancel(&self.id);
        }
        Ok(())
    }
}

impl<T: ChooserUi + ?Sized> ChooserUi for Arc<T> {
    fn open(&self, request: ChooserRequest, reply: ChooserReply) {
        (**self).open(request, reply)
    }

    fn cancel(&self, id: &RequestId) {
        (**self).cancel(id)
    }
}

impl ChooserUi for Box<dyn ChooserUi> {
    fn open(&self, request: ChooserRequest, reply: ChooserReply) {
        (**self).open(request, reply)
    }

    fn cancel(&self, id: &RequestId) {
        (**self).cancel(id)
    }
}
