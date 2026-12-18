//! Single-instance activation through `org.freedesktop.Application`.
//!
//! The first process owns `dev.macsuite.Finder` and serves `org.freedesktop.Application` at
//! `/dev/macsuite/Finder`. A later launch finds the name taken, forwards its request (open these
//! URIs, activate, or run an action) to the running instance, and exits. The same interface is
//! what D-Bus activation from a `.desktop` file with `DBusActivatable=true` uses. Without a
//! session bus the application simply runs on its own.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::{Connection, OwnedVariant, Variant, interface};

use crate::dbusval::as_str;
use crate::uri::path_to_file_uri;
use crate::{Bus, PortalError, request_name};

/// The application id and bus name.
pub const APP_ID: &str = "dev.macsuite.Finder";
/// The object path derived from [`APP_ID`].
pub const APP_OBJECT_PATH: &str = "/dev/macsuite/Finder";

const APPLICATION_IFACE: &str = "org.freedesktop.Application";
const FORWARD_TIMEOUT: Duration = Duration::from_secs(10);

/// Window-activation data passed along with a launch (`platform-data`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlatformData {
    /// Wayland xdg-activation token (`activation-token`).
    pub activation_token: Option<String>,
    /// X11 startup-notification id (`desktop-startup-id`).
    pub desktop_startup_id: Option<String>,
}

impl PlatformData {
    /// Reads `XDG_ACTIVATION_TOKEN` and `DESKTOP_STARTUP_ID` from the environment, as a launcher
    /// sets them for the new process.
    pub fn from_env() -> Self {
        let get = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        Self {
            activation_token: get("XDG_ACTIVATION_TOKEN"),
            desktop_startup_id: get("DESKTOP_STARTUP_ID"),
        }
    }

    /// The token to activate the window with: the xdg-activation token if present, else the
    /// startup id (on Wayland, many launchers pass the token in both).
    pub fn token(&self) -> Option<&str> {
        self.activation_token
            .as_deref()
            .or(self.desktop_startup_id.as_deref())
    }

    fn to_wire(&self) -> HashMap<&'static str, Variant<'_>> {
        let mut map = HashMap::new();
        if let Some(t) = &self.activation_token {
            map.insert("activation-token", Variant::from(t.as_str()));
        }
        if let Some(t) = &self.desktop_startup_id {
            map.insert("desktop-startup-id", Variant::from(t.as_str()));
        }
        map
    }

    fn from_wire(map: &HashMap<String, OwnedVariant>) -> Self {
        let get = |k: &str| map.get(k).and_then(|v| as_str(v)).map(str::to_owned);
        Self {
            activation_token: get("activation-token"),
            desktop_startup_id: get("desktop-startup-id"),
        }
    }
}

/// What a launch asks the application to do.
#[derive(Debug, PartialEq)]
pub enum LaunchRequest {
    /// Bring a window to the front (open a new one if there is none).
    Activate,
    /// Open these URIs (folders open in a window, files are revealed or opened).
    Open(Vec<String>),
    /// Run a named action, with an optional parameter.
    Action {
        /// The action name, e.g. `new-window`.
        name: String,
        /// The parameter, if any.
        parameter: Option<OwnedVariant>,
    },
}

/// Receives requests forwarded from other launches. Called on a D-Bus worker thread: hand the
/// work to the UI thread and return promptly.
pub trait ApplicationHandler: Send + Sync + 'static {
    /// Handle a forwarded launch.
    fn launch(&self, request: LaunchRequest, platform: PlatformData);
}

impl<T: ApplicationHandler + ?Sized> ApplicationHandler for Arc<T> {
    fn launch(&self, request: LaunchRequest, platform: PlatformData) {
        (**self).launch(request, platform)
    }
}

/// Keeps the primary instance's name. Dropping it releases the name.
#[derive(Debug)]
pub struct PrimaryHandle {
    conn: Connection,
}

impl PrimaryHandle {
    /// The connection owning the application name; other services (such as
    /// FileManager1) may use their own connections.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }
}

/// The result of [`SingleInstance::acquire`].
#[derive(Debug)]
pub enum Instance {
    /// This process is the primary instance and should run; keep the handle alive.
    Primary(PrimaryHandle),
    /// The request was handed to the running instance; this process should exit.
    Forwarded,
    /// D-Bus is unavailable or the running instance did not answer; run without
    /// single-instance support.
    Standalone(PortalError),
}

/// Single-instance configuration.
#[derive(Debug, Clone)]
pub struct SingleInstance {
    app_id: String,
    bus: Bus,
}

impl Default for SingleInstance {
    fn default() -> Self {
        Self {
            app_id: APP_ID.to_owned(),
            bus: Bus::Session,
        }
    }
}

impl SingleInstance {
    /// Uses [`APP_ID`] on the session bus.
    pub fn new() -> Self {
        Self::default()
    }

    /// Overrides the application id (bus name; the object path is derived from it).
    pub fn app_id(mut self, app_id: impl Into<String>) -> Self {
        self.app_id = app_id.into();
        self
    }

    /// Overrides the bus.
    pub fn bus(mut self, bus: Bus) -> Self {
        self.bus = bus;
        self
    }

    /// The object path for the application id: dots become slashes, dashes underscores.
    pub fn object_path(&self) -> String {
        format!("/{}", self.app_id.replace('.', "/").replace('-', "_"))
    }

    /// Becomes the primary instance (serving `handler`) or forwards `request` to the running
    /// one. The primary does not receive its own `request` through `handler`; it handles its
    /// launch arguments itself. Must not be called from a D-Bus worker thread.
    pub fn acquire<H: ApplicationHandler>(
        &self,
        handler: H,
        request: LaunchRequest,
        platform: PlatformData,
    ) -> Instance {
        zbus::block_on(self.acquire_async(handler, request, platform))
    }

    /// Async form of [`acquire`](Self::acquire).
    pub async fn acquire_async<H: ApplicationHandler>(
        &self,
        handler: H,
        request: LaunchRequest,
        platform: PlatformData,
    ) -> Instance {
        match self.try_acquire(handler, request, platform).await {
            Ok(instance) => instance,
            Err(e) => {
                log::warn!("single instance unavailable, running standalone: {e}");
                Instance::Standalone(e)
            }
        }
    }

    async fn try_acquire<H: ApplicationHandler>(
        &self,
        handler: H,
        request: LaunchRequest,
        platform: PlatformData,
    ) -> Result<Instance, PortalError> {
        let path = self.object_path();
        let conn = self
            .bus
            .builder()?
            .method_timeout(FORWARD_TIMEOUT)
            .serve_at(
                path.as_str(),
                ApplicationIface {
                    handler: Arc::new(handler),
                },
            )
            .build()
            .await?;
        match request_name(&conn, &self.app_id, RequestNameFlags::DO_NOT_QUEUE).await? {
            RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => {
                return Ok(Instance::Primary(PrimaryHandle { conn }));
            }
            RequestNameReply::Exists | RequestNameReply::InQueue => {}
        }
        let _ = conn
            .object_server()
            .remove::<ApplicationIface, _>(path.as_str())
            .await;
        let pd = platform.to_wire();
        let dest = Some(self.app_id.as_str());
        let iface = Some(APPLICATION_IFACE);
        match request {
            LaunchRequest::Activate => {
                conn.call_method(dest, path.as_str(), iface, "Activate", &(pd,))
                    .await?;
            }
            LaunchRequest::Open(uris) => {
                conn.call_method(dest, path.as_str(), iface, "Open", &(uris, pd))
                    .await?;
            }
            LaunchRequest::Action { name, parameter } => {
                let params: Vec<Variant<'_>> = parameter.into_iter().map(Variant::from).collect();
                conn.call_method(
                    dest,
                    path.as_str(),
                    iface,
                    "ActivateAction",
                    &(name, params, pd),
                )
                .await?;
            }
        }
        let _ = conn.close().await;
        Ok(Instance::Forwarded)
    }
}

struct ApplicationIface {
    handler: Arc<dyn ApplicationHandler>,
}

#[interface(name = "org.freedesktop.Application")]
impl ApplicationIface {
    fn activate(&self, platform_data: HashMap<String, OwnedVariant>) {
        self.handler.launch(
            LaunchRequest::Activate,
            PlatformData::from_wire(&platform_data),
        );
    }

    fn open(&self, uris: Vec<String>, platform_data: HashMap<String, OwnedVariant>) {
        self.handler.launch(
            LaunchRequest::Open(uris),
            PlatformData::from_wire(&platform_data),
        );
    }

    fn activate_action(
        &self,
        action_name: String,
        parameter: Vec<OwnedVariant>,
        platform_data: HashMap<String, OwnedVariant>,
    ) {
        self.handler.launch(
            LaunchRequest::Action {
                name: action_name,
                parameter: parameter.into_iter().next(),
            },
            PlatformData::from_wire(&platform_data),
        );
    }
}

/// Converts command-line arguments into URIs to forward: arguments that already are URIs
/// (`scheme:...` with a valid scheme followed by `//`, or `file:`) are kept; anything else is a
/// path, made absolute against `cwd` (the *launching* process's working directory, which the
/// primary instance does not share), resolved through symlinks when it exists and cleaned
/// lexically otherwise. Arguments that cannot be converted are skipped with a warning.
pub fn args_to_uris(args: &[OsString], cwd: &Path) -> Vec<String> {
    args.iter()
        .filter_map(|arg| {
            if let Some(s) = arg.to_str()
                && looks_like_uri(s)
            {
                return Some(s.to_owned());
            }
            let joined = cwd.join(arg);
            let path = std::fs::canonicalize(&joined).unwrap_or_else(|_| lexical_clean(&joined));
            match path_to_file_uri(&path) {
                Ok(uri) => Some(uri),
                Err(e) => {
                    log::warn!("ignoring argument {arg:?}: {e}");
                    None
                }
            }
        })
        .collect()
}

fn looks_like_uri(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    let valid_scheme = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid_scheme
        && scheme.len() > 1
        && (rest.starts_with("//") || scheme.eq_ignore_ascii_case("file"))
}

fn lexical_clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::from("/");
    for comp in path.components() {
        match comp {
            Component::Normal(p) => out.push(p),
            Component::ParentDir => {
                out.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_path_from_app_id() {
        assert_eq!(SingleInstance::new().object_path(), APP_OBJECT_PATH);
        assert_eq!(
            SingleInstance::new()
                .app_id("org.ex-ample.App")
                .object_path(),
            "/org/ex_ample/App"
        );
    }

    #[test]
    fn converts_arguments() {
        let cwd = Path::new("/nonexistent-base/dir");
        let args: Vec<OsString> = vec![
            "sftp://host/x".into(),
            "file:///tmp/a%20b".into(),
            "rel/name".into(),
            "../up".into(),
            "/abs/x".into(),
            "C:weird".into(),
        ];
        assert_eq!(
            args_to_uris(&args, cwd),
            vec![
                "sftp://host/x",
                "file:///tmp/a%20b",
                "file:///nonexistent-base/dir/rel/name",
                "file:///nonexistent-base/up",
                "file:///abs/x",
                "file:///nonexistent-base/dir/C:weird",
            ]
        );
    }

    #[test]
    fn platform_data_round_trip() {
        let pd = PlatformData {
            activation_token: Some("tok".into()),
            desktop_startup_id: None,
        };
        let wire: HashMap<String, OwnedVariant> = pd
            .to_wire()
            .into_iter()
            .map(|(k, v)| (k.to_owned(), OwnedVariant::try_from(v).unwrap()))
            .collect();
        assert_eq!(PlatformData::from_wire(&wire), pd);
        assert_eq!(pd.token(), Some("tok"));
    }
}
