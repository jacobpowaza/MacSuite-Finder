//! The Secret Service client against a minimal mock service on a private `dbus-daemon`
//! (skipped when `dbus-daemon` is missing). The real keyring is never contacted.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use zbus::object_server::SignalEmitter;
use zbus::{ObjectServer, OwnedObjectPath, OwnedVariant, Variant};

use crate::secrets::*;
use crate::volumes::Bus;
use crate::volumes::mock_tests::PrivateBus;

const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.DBus.Error")]
enum MockErr {
    #[zbus(error)]
    ZBus(zbus::Error),
    NotSupported(String),
    InvalidArgs(String),
}

#[derive(Clone)]
struct Item {
    path: String,
    attrs: HashMap<String, String>,
    secret: Vec<u8>,
}

#[derive(Default)]
struct State {
    dh: bool,
    locked: bool,
    items: Vec<Item>,
    sessions: HashMap<String, Option<[u8; 16]>>,
    algorithms: Vec<String>,
    /// Raw `value` bytes received by CreateItem (to check they were encrypted).
    wire_values: Vec<Vec<u8>>,
    prompts: usize,
    next: u32,
}

type Shared = Arc<Mutex<State>>;

fn path(s: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(s.to_string()).unwrap()
}

fn decrypt(st: &State, s: &(OwnedObjectPath, Vec<u8>, Vec<u8>, String)) -> Result<Vec<u8>, MockErr> {
    match st.sessions.get(s.0.as_str()) {
        Some(None) => Ok(s.2.clone()),
        Some(Some(k)) => aes128_cbc_decrypt(k, &s.1.as_slice().try_into().map_err(|_| MockErr::InvalidArgs("iv".into()))?, &s.2).ok_or_else(|| MockErr::InvalidArgs("decrypt".into())),
        None => Err(MockErr::InvalidArgs("no session".into())),
    }
}

struct Service(Shared);

#[zbus::interface(name = "org.freedesktop.Secret.Service")]
impl Service {
    async fn open_session(&self, algorithm: String, input: OwnedVariant, #[zbus(object_server)] server: &ObjectServer) -> Result<(OwnedVariant, OwnedObjectPath), MockErr> {
        let (p, out) = {
            let mut st = self.0.lock().unwrap();
            st.next += 1;
            let p = format!("/org/freedesktop/secrets/session/s{}", st.next);
            let out = match algorithm.as_str() {
                ALGORITHM_PLAIN => {
                    st.sessions.insert(p.clone(), None);
                    OwnedVariant::try_from(Variant::from("")).unwrap()
                }
                ALGORITHM_DH if st.dh => {
                    let peer: Vec<u8> = Vec::<u8>::try_from(input).map_err(|e| MockErr::InvalidArgs(e.to_string()))?;
                    let mine = DhKey::generate();
                    st.sessions.insert(p.clone(), Some(mine.aes_key(&peer).ok_or_else(|| MockErr::InvalidArgs("key".into()))?));
                    OwnedVariant::try_from(Variant::from(mine.public.clone())).unwrap()
                }
                other => return Err(MockErr::NotSupported(format!("{other} not supported"))),
            };
            st.algorithms.push(algorithm.clone());
            (p, out)
        };
        server.at(p.as_str(), Session).await?;
        Ok((out, path(&p)))
    }

    fn search_items(&self, attributes: HashMap<String, String>) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
        let st = self.0.lock().unwrap();
        let found: Vec<OwnedObjectPath> = st.items.iter().filter(|i| attributes.iter().all(|(k, v)| i.attrs.get(k) == Some(v))).map(|i| path(&i.path)).collect();
        if st.locked { (Vec::new(), found) } else { (found, Vec::new()) }
    }

    async fn unlock(&self, objects: Vec<OwnedObjectPath>, #[zbus(object_server)] server: &ObjectServer) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
        if !self.0.lock().unwrap().locked {
            return (objects, path("/"));
        }
        let p = {
            let mut st = self.0.lock().unwrap();
            st.next += 1;
            format!("/org/freedesktop/secrets/prompt/p{}", st.next)
        };
        server.at(p.as_str(), Prompt { state: self.0.clone(), objects }).await.unwrap();
        (Vec::new(), path(&p))
    }

    fn read_alias(&self, name: String) -> OwnedObjectPath {
        path(if name == "default" { COLLECTION } else { "/" })
    }
}

struct Session;

#[zbus::interface(name = "org.freedesktop.Secret.Session")]
impl Session {
    fn close(&self) {}
}

struct Prompt {
    state: Shared,
    objects: Vec<OwnedObjectPath>,
}

#[zbus::interface(name = "org.freedesktop.Secret.Prompt")]
impl Prompt {
    async fn prompt(&self, _window_id: String, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        {
            let mut st = self.state.lock().unwrap();
            st.locked = false;
            st.prompts += 1;
        }
        let v = OwnedVariant::try_from(Variant::from(self.objects.clone())).unwrap();
        let _ = Prompt::completed(&emitter, false, v).await;
    }

    fn dismiss(&self) {}

    #[zbus(signal)]
    async fn completed(emitter: &SignalEmitter<'_>, dismissed: bool, result: OwnedVariant) -> zbus::Result<()>;
}

struct Collection(Shared);

#[zbus::interface(name = "org.freedesktop.Secret.Collection")]
impl Collection {
    async fn create_item(
        &self,
        properties: HashMap<String, OwnedVariant>,
        secret: (OwnedObjectPath, Vec<u8>, Vec<u8>, String),
        replace: bool,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> Result<(OwnedObjectPath, OwnedObjectPath), MockErr> {
        let attrs: HashMap<String, String> = properties
            .get("org.freedesktop.Secret.Item.Attributes")
            .and_then(|v| HashMap::<String, String>::try_from(v.try_clone().unwrap()).ok())
            .ok_or_else(|| MockErr::InvalidArgs("attributes".into()))?;
        let p = {
            let mut st = self.0.lock().unwrap();
            if st.locked {
                return Err(MockErr::InvalidArgs("locked".into()));
            }
            let plain = decrypt(&st, &secret)?;
            st.wire_values.push(secret.2.clone());
            if let Some(i) = st.items.iter_mut().find(|i| replace && i.attrs == attrs) {
                i.secret = plain;
                return Ok((path(&i.path), path("/")));
            }
            st.next += 1;
            let p = format!("{COLLECTION}/i{}", st.next);
            st.items.push(Item { path: p.clone(), attrs: attrs.clone(), secret: plain });
            p
        };
        server.at(p.as_str(), ItemObj { state: self.0.clone(), path: p.clone() }).await?;
        Ok((path(&p), path("/")))
    }
}

struct ItemObj {
    state: Shared,
    path: String,
}

#[zbus::interface(name = "org.freedesktop.Secret.Item")]
impl ItemObj {
    fn get_secret(&self, session: OwnedObjectPath) -> Result<(OwnedObjectPath, Vec<u8>, Vec<u8>, String), MockErr> {
        let st = self.state.lock().unwrap();
        let item = st.items.iter().find(|i| i.path == self.path).ok_or_else(|| MockErr::InvalidArgs("gone".into()))?;
        match st.sessions.get(session.as_str()) {
            Some(None) => Ok((session, Vec::new(), item.secret.clone(), "text/plain".into())),
            Some(Some(k)) => {
                let iv = [7u8; 16];
                Ok((session, iv.to_vec(), aes128_cbc_encrypt(k, &iv, &item.secret), "text/plain".into()))
            }
            None => Err(MockErr::InvalidArgs("no session".into())),
        }
    }

    fn delete(&self) -> OwnedObjectPath {
        self.state.lock().unwrap().items.retain(|i| i.path != self.path);
        path("/")
    }

    #[zbus(property)]
    fn attributes(&self) -> HashMap<String, String> {
        self.state.lock().unwrap().items.iter().find(|i| i.path == self.path).map(|i| i.attrs.clone()).unwrap_or_default()
    }
}

fn start(bus: &PrivateBus, state: Shared) -> zbus::Connection {
    let address = bus.address.clone();
    zbus::block_on(async move {
        zbus::connection::Builder::address(address.as_str())
            .serve_at("/org/freedesktop/secrets", Service(state.clone()))
            .serve_at(COLLECTION, Collection(state))
            .name("org.freedesktop.secrets")
            .build()
            .await
    })
    .expect("mock secret service")
}

#[test]
fn dh_session_store_lookup_replace_delete() {
    let Some(bus) = PrivateBus::start() else {
        eprintln!("dbus-daemon not available; skipping");
        return;
    };
    let state: Shared = Arc::new(Mutex::new(State { dh: true, ..Default::default() }));
    let _svc = start(&bus, state.clone());
    let store = SecretStore::on(Bus::Address(bus.address.clone()));
    assert!(store.available());

    store.store("smb://bob@NAS/share/", None, Some("WORKGROUP"), "hunter2").unwrap();
    {
        let st = state.lock().unwrap();
        assert_eq!(st.algorithms, [ALGORITHM_DH]);
        assert_eq!(st.items.len(), 1);
        assert_eq!(st.items[0].secret, b"hunter2");
        assert_ne!(st.wire_values[0], b"hunter2", "the secret must travel encrypted");
        let a = &st.items[0].attrs;
        assert_eq!(a["xdg:schema"], SCHEMA);
        assert_eq!(a["uri"], "smb://nas/share");
        assert_eq!((a["protocol"].as_str(), a["server"].as_str(), a["user"].as_str(), a["domain"].as_str()), ("smb", "nas", "bob", "WORKGROUP"));
    }
    let c = store.lookup("smb://nas/share", None).unwrap().unwrap();
    assert_eq!((c.user.as_deref(), c.domain.as_deref(), c.password.as_str()), (Some("bob"), Some("WORKGROUP"), "hunter2"));
    // Another share on the same server falls back to the server's password.
    assert_eq!(store.lookup("smb://nas/other", None).unwrap().unwrap().password.as_str(), "hunter2");
    assert!(store.lookup("smb://nas/share", Some("alice")).unwrap().is_none());
    assert!(store.lookup("smb://elsewhere/", None).unwrap().is_none());
    assert!(store.lookup("sftp://nas/share", None).unwrap().is_none());
    // Replace.
    store.store("smb://nas/share", Some("bob"), Some("WORKGROUP"), "correct horse").unwrap();
    assert_eq!(state.lock().unwrap().items.len(), 1);
    assert_eq!(store.lookup("smb://bob@nas/share", None).unwrap().unwrap().password.as_str(), "correct horse");
    assert_eq!(store.delete("smb://nas/share", Some("bob")).unwrap(), 1);
    assert!(store.lookup("smb://nas/share", None).unwrap().is_none());
}

#[test]
fn plain_fallback_and_locked_keychain() {
    let Some(bus) = PrivateBus::start() else { return };
    let state: Shared = Arc::new(Mutex::new(State { dh: false, ..Default::default() }));
    let _svc = start(&bus, state.clone());
    let store = SecretStore::on(Bus::Address(bus.address.clone()));
    store.store("sftp://pi@raspberry/", None, None, "raspberry").unwrap();
    assert_eq!(state.lock().unwrap().algorithms, [ALGORITHM_PLAIN]);
    // Lock the keychain: lookup unlocks it through a prompt and still finds the item.
    state.lock().unwrap().locked = true;
    let c = store.lookup("sftp://raspberry", Some("pi")).unwrap().unwrap();
    assert_eq!(c.password.as_str(), "raspberry");
    assert_eq!(c.domain, None);
    assert_eq!(state.lock().unwrap().prompts, 1);
}

#[test]
fn no_secret_service_degrades_cleanly() {
    let Some(bus) = PrivateBus::start() else { return };
    let store = SecretStore::on(Bus::Address(bus.address.clone()));
    assert!(!store.available());
    assert_eq!(store.lookup("smb://nas/x", None).unwrap_err().kind, crate::ErrorKind::Unsupported);
    assert_eq!(store.store("smb://nas/x", Some("u"), None, "p").unwrap_err().kind, crate::ErrorKind::Unsupported);
    // No bus at all.
    let t = tempfile::tempdir().unwrap();
    let none = SecretStore::on(Bus::Address(format!("unix:path={}", t.path().join("nobus").display())));
    assert!(!none.available());
    assert_eq!(none.lookup("smb://nas/x", None).unwrap_err().kind, crate::ErrorKind::Unsupported);
}

// ---------------------------------------------------------------------------------------------
// "Connect to Server" with the keychain, against a stand-in `gio` that behaves like
// `gio mount` for an SMB share (prompts for user, domain and password; re-asks on a wrong one).

#[test]
fn connect_flow_uses_and_fills_the_keychain() {
    use crate::volumes::gio::{AuthPrompt, ConnectOutcome, Credentials, connect_with};
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    let Some(bus) = PrivateBus::start() else { return };
    let state: Shared = Arc::new(Mutex::new(State { dh: true, ..Default::default() }));
    let _svc = start(&bus, state.clone());
    let keychain = SecretStore::on(Bus::Address(bus.address.clone()));

    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    std::fs::write(d.join("expected"), "hunter2\n").unwrap();
    let gio = d.join("gio");
    std::fs::write(
        &gio,
        format!(
            r#"#!/bin/sh
D='{}'
if [ "$1" = info ]; then echo "local path: $D/mnt"; exit 0; fi
if [ "$2" = -a ]; then echo "anonymous" >> "$D/log"; exit 0; fi
echo "Authentication Required"
printf 'User [someone]: '; read u
printf 'Domain [WORKGROUP]: '; read dom
printf 'Password: '; read p
echo "$u|$dom|$p" >> "$D/log"
if [ "$p" = "$(cat "$D/expected")" ]; then exit 0; fi
printf 'Password: '; read p2
exit 2
"#,
            d.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gio, std::fs::Permissions::from_mode(0o755)).unwrap();
    let uri = "smb://nas/share";
    let go = |creds: Option<Credentials>, remember: bool, k: Option<&SecretStore>| connect_with(&gio, uri, creds.as_ref(), remember, k, Duration::from_secs(20)).unwrap();
    let needs = |o: ConnectOutcome| -> AuthPrompt {
        match o {
            ConnectOutcome::NeedsCredentials(p) => p,
            other => panic!("expected a credentials request, got {other:?}"),
        }
    };
    let last_log = || std::fs::read_to_string(d.join("log")).unwrap().lines().last().unwrap().to_string();
    let creds = |pw: &str| Some(Credentials { user: Some("bob".into()), domain: Some("WG".into()), password: Some(pw.into()), anonymous: false });

    // Nothing saved: ask, with SMB's domain field and guest option.
    let p = needs(go(None, false, Some(&keychain)));
    assert_eq!(p.message, "Enter your name and password for the server “nas”.");
    assert!(p.asks_domain && p.guest_allowed && p.can_remember && !p.rejected);
    // A wrong password: ask again, marked as rejected.
    assert!(needs(go(creds("wrong"), true, Some(&keychain))).rejected);
    assert!(state.lock().unwrap().items.is_empty(), "a rejected password is never saved");
    // Right password, remembered.
    match go(creds("hunter2"), true, Some(&keychain)) {
        ConnectOutcome::Connected { path, keychain_error } => {
            assert_eq!(path, Some(d.join("mnt")));
            assert!(keychain_error.is_none());
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(state.lock().unwrap().items.len(), 1);
    // Next time: silently with the saved password.
    assert!(matches!(go(None, false, Some(&keychain)), ConnectOutcome::Connected { .. }));
    assert_eq!(last_log(), "bob|WG|hunter2");
    // The server's password changed: the saved one is rejected, the sheet is prefilled.
    std::fs::write(d.join("expected"), "new\n").unwrap();
    let p = needs(go(None, false, Some(&keychain)));
    assert!(p.rejected);
    assert_eq!((p.user.as_deref(), p.domain.as_deref()), (Some("bob"), Some("WG")));
    // Guest login: connects, nothing saved.
    let n = state.lock().unwrap().items.len();
    assert!(matches!(go(Some(Credentials { anonymous: true, ..Default::default() }), true, Some(&keychain)), ConnectOutcome::Connected { .. }));
    assert_eq!(last_log(), "anonymous");
    assert_eq!(state.lock().unwrap().items.len(), n);
    // Without a keychain the sheet doesn't offer to remember.
    assert!(!needs(go(None, false, None)).can_remember);
    // A non-SMB server gets neither domain nor guest unless it asks.
    let sftp = connect_with(&gio, "sftp://host/", None, false, None, Duration::from_secs(20)).unwrap();
    let p = needs(sftp);
    assert!(p.asks_domain && !p.guest_allowed, "the stand-in asked for a domain, so the field shows");
}
