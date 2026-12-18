//! Server passwords in the user's keychain through the freedesktop Secret Service API
//! (`org.freedesktop.secrets`: GNOME Keyring, KWallet ≥ 5.97, KeePassXC, ...).
//!
//! Secrets travel encrypted with the `dh-ietf1024-sha256-aes128-cbc-pkcs7` session algorithm
//! (1024-bit MODP Diffie-Hellman, HKDF-SHA256, AES-128-CBC with PKCS#7 padding); `plain` is
//! used only when the service doesn't offer it. Items use the schema
//! `dev.macsuite.Finder.Server` with the attributes `uri` (the address without user or
//! password), `protocol`, `server` (`host[:port]`), `user` and, for SMB, `domain`.
//!
//! Everything here is blocking (D-Bus round trips, and the service may show an unlock prompt):
//! call it from a worker thread. Without a Secret Service, [`SecretStore::available`] is false
//! and the other calls fail with [`ErrorKind::Unsupported`].

use std::collections::HashMap;
use std::time::Duration;

use num_bigint::BigUint;
use zbus::{Connection, OwnedObjectPath, OwnedVariant, Variant};

use crate::error::{Error, ErrorKind, Result};
use crate::volumes::Bus;

const SERVICE: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const IFACE_SERVICE: &str = "org.freedesktop.Secret.Service";
const IFACE_COLLECTION: &str = "org.freedesktop.Secret.Collection";
const IFACE_ITEM: &str = "org.freedesktop.Secret.Item";
const IFACE_PROMPT: &str = "org.freedesktop.Secret.Prompt";
const IFACE_SESSION: &str = "org.freedesktop.Secret.Session";

/// The item schema (`xdg:schema` attribute).
pub const SCHEMA: &str = "dev.macsuite.Finder.Server";
/// The encrypted session algorithm.
pub const ALGORITHM_DH: &str = "dh-ietf1024-sha256-aes128-cbc-pkcs7";
/// The unencrypted fallback.
pub const ALGORITHM_PLAIN: &str = "plain";

/// A wire secret: `(session, parameters, value, content_type)`.
type WireSecret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

/// A password that is wiped from memory when dropped and never printed by `Debug`.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Password(String);

impl Password {
    pub fn new(s: impl Into<String>) -> Password {
        Password(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Password(…)")
    }
}

impl Drop for Password {
    fn drop(&mut self) {
        wipe(std::mem::take(&mut self.0).into_bytes());
    }
}

fn wipe(mut v: Vec<u8>) {
    for b in v.iter_mut() {
        // SAFETY: a volatile write into memory we own, so it isn't optimized away.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
}

/// Credentials found in the keychain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedCredentials {
    /// The user name the password belongs to (`None` if it was saved without one).
    pub user: Option<String>,
    /// SMB domain / workgroup, if one was saved.
    pub domain: Option<String>,
    pub password: Password,
}

/// The parts of a server address the keychain is keyed on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerKey {
    /// `scheme://host[:port]/path` without user or password, lower-case scheme and host, no
    /// trailing `/`.
    pub uri: String,
    pub protocol: String,
    /// `host[:port]`, lower-case.
    pub server: String,
    /// The user named in the address, if any.
    pub user: Option<String>,
}

impl ServerKey {
    /// Split an address (`smb://bob@NAS/share/`) into its keychain key. `None` if it isn't a
    /// `scheme://host...` address.
    pub fn parse(uri: &str) -> Option<ServerKey> {
        let (scheme, rest) = uri.trim().split_once("://")?;
        if scheme.is_empty() || rest.is_empty() {
            return None;
        }
        let (auth, path) = match rest.find('/') {
            Some(i) => rest.split_at(i),
            None => (rest, ""),
        };
        let (user, host) = match auth.rsplit_once('@') {
            Some((u, h)) => (u.split(':').next().filter(|u| !u.is_empty()).map(|u| crate::uri::percent_decode(u).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_else(|| u.to_string())), h),
            None => (None, auth),
        };
        if host.is_empty() {
            return None;
        }
        let protocol = scheme.to_ascii_lowercase();
        let server = host.to_ascii_lowercase();
        Some(ServerKey { uri: format!("{protocol}://{server}{}", path.trim_end_matches('/')), protocol, server, user })
    }
}

// ---------------------------------------------------------------------------------------------
// Crypto for the dh-ietf1024-sha256-aes128-cbc-pkcs7 session

/// RFC 2409 §6.2, the Second Oakley Group (1024-bit MODP), generator 2.
const DH_PRIME_HEX: &str = "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7EDEE386BFB5A899FA5AE9F24117C4B1FE649286651ECE65381FFFFFFFFFFFFFFFF";

pub(crate) fn dh_prime() -> BigUint {
    BigUint::parse_bytes(DH_PRIME_HEX.as_bytes(), 16).expect("valid prime")
}

pub(crate) fn random_bytes(n: usize) -> Vec<u8> {
    let mut v = vec![0u8; n];
    let mut off = 0;
    while off < n {
        // SAFETY: getrandom writes at most `n - off` bytes into our buffer.
        let r = unsafe { libc::getrandom(v[off..].as_mut_ptr().cast(), n - off, 0) };
        if r > 0 {
            off += r as usize;
        } else if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            panic!("getrandom failed: {}", std::io::Error::last_os_error());
        }
    }
    v
}

/// A Diffie-Hellman key pair in the Oakley group.
pub(crate) struct DhKey {
    private: BigUint,
    pub public: Vec<u8>,
}

impl DhKey {
    pub fn generate() -> DhKey {
        let p = dh_prime();
        let private = BigUint::from_bytes_be(&random_bytes(128)) % (&p - 2u32) + 1u32;
        let public = BigUint::from(2u32).modpow(&private, &p).to_bytes_be();
        DhKey { private, public }
    }

    /// The AES-128 key shared with the peer whose public key is `peer` (big-endian bytes):
    /// HKDF-SHA256 (no salt, no info) over the shared secret left-padded to 128 bytes, as
    /// libsecret and GNOME Keyring do.
    pub fn aes_key(&self, peer: &[u8]) -> Option<[u8; 16]> {
        let p = dh_prime();
        let y = BigUint::from_bytes_be(peer);
        if y <= BigUint::from(1u32) || y >= &p - 1u32 {
            return None;
        }
        let shared = y.modpow(&self.private, &p).to_bytes_be();
        let mut ikm = vec![0u8; 128 - shared.len()];
        ikm.extend_from_slice(&shared);
        let okm = hkdf_sha256(&[], &ikm, &[], 16);
        wipe(ikm);
        let mut k = [0u8; 16];
        k.copy_from_slice(&okm);
        Some(k)
    }
}

fn hmac_sha256(key: &[u8], data: &[&[u8]]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    for d in data {
        inner.update(d);
    }
    let ih = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(ih);
    outer.finalize().into()
}

/// HKDF (RFC 5869) with SHA-256. An empty salt means 32 zero bytes.
pub(crate) fn hkdf_sha256(salt: &[u8], ikm: &[u8], info: &[u8], len: usize) -> Vec<u8> {
    let zero = [0u8; 32];
    let prk = hmac_sha256(if salt.is_empty() { &zero } else { salt }, &[ikm]);
    let mut out = Vec::with_capacity(len);
    let mut t: Vec<u8> = Vec::new();
    let mut i = 1u8;
    while out.len() < len {
        t = hmac_sha256(&prk, &[&t, info, &[i]]).to_vec();
        out.extend_from_slice(&t);
        i += 1;
    }
    out.truncate(len);
    out
}

/// AES-128-CBC with PKCS#7 padding.
pub(crate) fn aes128_cbc_encrypt(key: &[u8; 16], iv: &[u8; 16], plain: &[u8]) -> Vec<u8> {
    use aes::cipher::{BlockCipherEncrypt, KeyInit};
    let cipher = aes::Aes128::new(&(*key).into());
    let pad = 16 - plain.len() % 16;
    let mut data = plain.to_vec();
    data.extend(std::iter::repeat_n(pad as u8, pad));
    let mut prev = *iv;
    for chunk in data.chunks_mut(16) {
        let mut block = aes::Block::default();
        for (i, b) in block.iter_mut().enumerate() {
            *b = chunk[i] ^ prev[i];
        }
        cipher.encrypt_block(&mut block);
        chunk.copy_from_slice(&block);
        prev.copy_from_slice(&block);
    }
    data
}

pub(crate) fn aes128_cbc_decrypt(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
    use aes::cipher::{BlockCipherDecrypt, KeyInit};
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return None;
    }
    let cipher = aes::Aes128::new(&(*key).into());
    let mut out = Vec::with_capacity(data.len());
    let mut prev = *iv;
    for chunk in data.chunks(16) {
        let mut block = aes::Block::default();
        block.copy_from_slice(chunk);
        cipher.decrypt_block(&mut block);
        for i in 0..16 {
            out.push(block[i] ^ prev[i]);
        }
        prev.copy_from_slice(chunk);
    }
    let pad = *out.last()? as usize;
    if pad == 0 || pad > 16 || out.len() < pad || out[out.len() - pad..].iter().any(|&b| b as usize != pad) {
        wipe(out);
        return None;
    }
    out.truncate(out.len() - pad);
    Some(out)
}

// ---------------------------------------------------------------------------------------------
// The D-Bus client

fn unsupported(detail: impl Into<String>) -> Error {
    Error::new(ErrorKind::Unsupported, "Passwords can’t be saved because no keychain service is available.").with_detail(detail)
}

fn dbus_error(e: zbus::Error) -> Error {
    let name = crate::error::dbus_error_name(&e).unwrap_or_default();
    match name.as_str() {
        "org.freedesktop.DBus.Error.ServiceUnknown" | "org.freedesktop.DBus.Error.NameHasNoOwner" | "org.freedesktop.DBus.Error.Spawn.ServiceNotFound" => unsupported(e.to_string()),
        "org.freedesktop.Secret.Error.IsLocked" => Error::new(ErrorKind::PermissionDenied, "The keychain is locked.").with_detail(e.to_string()),
        _ if matches!(e, zbus::Error::InputOutput(_) | zbus::Error::Address(_) | zbus::Error::Handshake(_)) => unsupported(e.to_string()),
        _ => Error::new(ErrorKind::DBus, "The keychain couldn’t be used.").with_detail(e.to_string()),
    }
}

struct Session {
    path: OwnedObjectPath,
    key: Option<[u8; 16]>,
}

impl Session {
    fn encrypt(&self, secret: &[u8]) -> WireSecret {
        match &self.key {
            Some(k) => {
                let mut iv = [0u8; 16];
                iv.copy_from_slice(&random_bytes(16));
                (self.path.clone(), iv.to_vec(), aes128_cbc_encrypt(k, &iv, secret), "text/plain".into())
            }
            None => (self.path.clone(), Vec::new(), secret.to_vec(), "text/plain".into()),
        }
    }

    fn decrypt(&self, s: WireSecret) -> Result<Vec<u8>> {
        match &self.key {
            None => Ok(s.2),
            Some(k) => {
                let iv: [u8; 16] = s.1.as_slice().try_into().map_err(|_| Error::new(ErrorKind::DBus, "The keychain couldn’t be used.").with_detail("bad IV length"))?;
                let r = aes128_cbc_decrypt(k, &iv, &s.2).ok_or_else(|| Error::new(ErrorKind::DBus, "The keychain couldn’t be used.").with_detail("the secret couldn’t be decrypted"));
                wipe(s.2);
                r
            }
        }
    }
}

/// The user's keychain (Secret Service). Cheap to create; each call opens its own connection.
#[derive(Debug, Clone)]
pub struct SecretStore {
    bus: Bus,
    /// Upper bound for one D-Bus call (unlock prompts wait for the user longer, see `prompt_timeout`).
    pub call_timeout: Duration,
    /// How long to wait for the user to answer an unlock prompt.
    pub prompt_timeout: Duration,
}

impl Default for SecretStore {
    fn default() -> Self {
        SecretStore::session()
    }
}

impl SecretStore {
    /// The Secret Service on the session bus.
    pub fn session() -> SecretStore {
        SecretStore::on(Bus::Session)
    }

    /// The Secret Service on a specific bus (tests).
    pub fn on(bus: Bus) -> SecretStore {
        SecretStore { bus, call_timeout: Duration::from_secs(25), prompt_timeout: Duration::from_secs(300) }
    }

    async fn connect(&self) -> Result<Connection> {
        crate::volumes::udisks::connect(&self.bus, self.call_timeout).await.map_err(|e| unsupported(e.to_string()))
    }

    /// Whether a Secret Service is running or can be started (blocking). The app shows
    /// "Remember this password in my keychain" only when true.
    pub fn available(&self) -> bool {
        zbus::block_on(async {
            let Ok(conn) = self.connect().await else { return false };
            let dbus = |m: &'static str| conn.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), m, &());
            if let Ok(r) = conn.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "NameHasOwner", &(SERVICE,)).await
                && r.body().deserialize::<bool>().unwrap_or(false)
            {
                return true;
            }
            match dbus("ListActivatableNames").await {
                Ok(r) => r.body().deserialize::<Vec<String>>().is_ok_and(|n| n.iter().any(|n| n == SERVICE)),
                Err(_) => false,
            }
        })
    }

    async fn open_session(&self, conn: &Connection) -> Result<Session> {
        let dh = DhKey::generate();
        let r = conn.call_method(Some(SERVICE), SERVICE_PATH, Some(IFACE_SERVICE), "OpenSession", &(ALGORITHM_DH, Variant::from(dh.public.clone()))).await;
        match r {
            Ok(reply) => {
                let (out, path): (OwnedVariant, OwnedObjectPath) = reply.body().deserialize().map_err(dbus_error)?;
                let peer: Vec<u8> = Vec::<u8>::try_from(out).map_err(|e| Error::new(ErrorKind::DBus, "The keychain couldn’t be used.").with_detail(e.to_string()))?;
                let key = dh.aes_key(&peer).ok_or_else(|| Error::new(ErrorKind::DBus, "The keychain couldn’t be used.").with_detail("invalid public key from the service"))?;
                Ok(Session { path, key: Some(key) })
            }
            Err(e) if crate::error::dbus_error_name(&e).as_deref() == Some("org.freedesktop.DBus.Error.NotSupported") => {
                let reply = conn.call_method(Some(SERVICE), SERVICE_PATH, Some(IFACE_SERVICE), "OpenSession", &(ALGORITHM_PLAIN, Variant::from(""))).await.map_err(dbus_error)?;
                let (_, path): (OwnedVariant, OwnedObjectPath) = reply.body().deserialize().map_err(dbus_error)?;
                Ok(Session { path, key: None })
            }
            Err(e) => Err(dbus_error(e)),
        }
    }

    async fn close_session(conn: &Connection, s: &Session) {
        let _ = conn.call_method(Some(SERVICE), s.path.as_str(), Some(IFACE_SESSION), "Close", &()).await;
    }

    /// Run a prompt object and wait for its `Completed` signal. `Ok(None)` = dismissed.
    async fn prompt(&self, conn: &Connection, prompt: &OwnedObjectPath) -> Result<Option<OwnedVariant>> {
        if prompt.as_str() == "/" {
            return Ok(Some(OwnedVariant::try_from(Variant::from("")).map_err(|e| Error::new(ErrorKind::DBus, "The keychain couldn’t be used.").with_detail(e.to_string()))?));
        }
        let rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).interface(IFACE_PROMPT).member("Completed").path(prompt.as_str()).build().map_err(dbus_error)?;
        let mut stream = zbus::MessageStream::for_match_rule(rule, conn, None).await.map_err(dbus_error)?;
        conn.call_method(Some(SERVICE), prompt.as_str(), Some(IFACE_PROMPT), "Prompt", &("",)).await.map_err(dbus_error)?;
        // A timer thread wakes the wait after `prompt_timeout`; it ends as soon as the wait
        // does (the channel's sender is dropped).
        let waker: std::sync::Arc<parking_lot::Mutex<Option<std::task::Waker>>> = Default::default();
        let expired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        {
            let (waker, expired, timeout) = (waker.clone(), expired.clone(), self.prompt_timeout);
            std::thread::spawn(move || {
                if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = stop_rx.recv_timeout(timeout) {
                    expired.store(true, std::sync::atomic::Ordering::SeqCst);
                    if let Some(w) = waker.lock().take() {
                        w.wake();
                    }
                }
            });
        }
        let wait = std::future::poll_fn(|cx| {
            use zbus::export::futures_core::Stream;
            *waker.lock() = Some(cx.waker().clone());
            if expired.load(std::sync::atomic::Ordering::SeqCst) {
                return std::task::Poll::Ready(None);
            }
            std::pin::Pin::new(&mut stream).poll_next(cx)
        });
        let outcome = wait.await;
        drop(stop_tx);
        if outcome.is_none() {
            let _ = conn.call_method(Some(SERVICE), prompt.as_str(), Some(IFACE_PROMPT), "Dismiss", &()).await;
        }
        match outcome {
            Some(Ok(msg)) => {
                let (dismissed, result): (bool, OwnedVariant) = msg.body().deserialize().map_err(dbus_error)?;
                Ok(if dismissed { None } else { Some(result) })
            }
            _ => Err(Error::new(ErrorKind::Timeout, "The keychain didn’t respond.")),
        }
    }

    async fn unlock(&self, conn: &Connection, paths: &[OwnedObjectPath]) -> Result<Vec<OwnedObjectPath>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let reply = conn.call_method(Some(SERVICE), SERVICE_PATH, Some(IFACE_SERVICE), "Unlock", &(paths,)).await.map_err(dbus_error)?;
        let (mut unlocked, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) = reply.body().deserialize().map_err(dbus_error)?;
        if prompt.as_str() != "/" {
            match self.prompt(conn, &prompt).await? {
                None => return Err(Error::new(ErrorKind::Cancelled, "The keychain wasn’t unlocked.")),
                Some(v) => {
                    if let Ok(more) = Vec::<OwnedObjectPath>::try_from(v) {
                        unlocked.extend(more);
                    }
                }
            }
        }
        Ok(unlocked)
    }

    async fn search(&self, conn: &Connection, attrs: &HashMap<&str, &str>) -> Result<Vec<OwnedObjectPath>> {
        let reply = conn.call_method(Some(SERVICE), SERVICE_PATH, Some(IFACE_SERVICE), "SearchItems", &(attrs,)).await.map_err(dbus_error)?;
        let (mut unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = reply.body().deserialize().map_err(dbus_error)?;
        unlocked.extend(self.unlock(conn, &locked).await?);
        Ok(unlocked)
    }

    async fn attributes(conn: &Connection, item: &OwnedObjectPath) -> HashMap<String, String> {
        let r = conn.call_method(Some(SERVICE), item.as_str(), Some("org.freedesktop.DBus.Properties"), "Get", &(IFACE_ITEM, "Attributes")).await;
        r.ok().and_then(|m| m.body().deserialize::<OwnedVariant>().ok()).and_then(|v| HashMap::<String, String>::try_from(v).ok()).unwrap_or_default()
    }

    /// Save (or replace) the password for `uri` and `user` (blocking; may show the keychain's
    /// unlock prompt).
    pub fn store(&self, uri: &str, user: Option<&str>, domain: Option<&str>, password: &str) -> Result<()> {
        let key = ServerKey::parse(uri).ok_or_else(|| Error::new(ErrorKind::Parse, format!("“{uri}” isn’t a valid server address.")))?;
        let user = user.or(key.user.as_deref()).unwrap_or("");
        zbus::block_on(async {
            let conn = self.connect().await?;
            let session = self.open_session(&conn).await?;
            let r = async {
                let alias = conn.call_method(Some(SERVICE), SERVICE_PATH, Some(IFACE_SERVICE), "ReadAlias", &("default",)).await.map_err(dbus_error)?;
                let mut collection: OwnedObjectPath = alias.body().deserialize().map_err(dbus_error)?;
                if collection.as_str() == "/" {
                    collection = OwnedObjectPath::try_from("/org/freedesktop/secrets/aliases/default").expect("valid path");
                }
                self.unlock(&conn, std::slice::from_ref(&collection)).await?;
                let mut attrs: HashMap<&str, &str> = HashMap::from([("xdg:schema", SCHEMA), ("uri", key.uri.as_str()), ("protocol", key.protocol.as_str()), ("server", key.server.as_str()), ("user", user)]);
                if let Some(d) = domain.filter(|d| !d.is_empty()) {
                    attrs.insert("domain", d);
                }
                let label = if user.is_empty() { format!("Password for {}", key.server) } else { format!("Password for {user} on {}", key.server) };
                let props: HashMap<&str, Variant<'_>> = HashMap::from([("org.freedesktop.Secret.Item.Label", Variant::from(label.as_str())), ("org.freedesktop.Secret.Item.Attributes", Variant::from(attrs.clone()))]);
                let secret = session.encrypt(password.as_bytes());
                let reply = conn.call_method(Some(SERVICE), collection.as_str(), Some(IFACE_COLLECTION), "CreateItem", &(props, &secret, true)).await.map_err(dbus_error);
                wipe(secret.2);
                let (_item, prompt): (OwnedObjectPath, OwnedObjectPath) = reply?.body().deserialize().map_err(dbus_error)?;
                if prompt.as_str() != "/" && self.prompt(&conn, &prompt).await?.is_none() {
                    return Err(Error::new(ErrorKind::Cancelled, "The password wasn’t saved."));
                }
                Ok(())
            }
            .await;
            Self::close_session(&conn, &session).await;
            r
        })
    }

    /// Find a saved password: first for exactly this address (and `user`, if given), then for
    /// any address on the same server and protocol. Blocking; may show an unlock prompt.
    pub fn lookup(&self, uri: &str, user: Option<&str>) -> Result<Option<SavedCredentials>> {
        let Some(key) = ServerKey::parse(uri) else { return Ok(None) };
        let user = user.or(key.user.as_deref()).filter(|u| !u.is_empty());
        zbus::block_on(async {
            let conn = self.connect().await?;
            let mut exact: HashMap<&str, &str> = HashMap::from([("xdg:schema", SCHEMA), ("uri", key.uri.as_str())]);
            let mut server: HashMap<&str, &str> = HashMap::from([("xdg:schema", SCHEMA), ("protocol", key.protocol.as_str()), ("server", key.server.as_str())]);
            if let Some(u) = user {
                exact.insert("user", u);
                server.insert("user", u);
            }
            let mut items = self.search(&conn, &exact).await?;
            if items.is_empty() {
                items = self.search(&conn, &server).await?;
            }
            let Some(item) = items.into_iter().next() else { return Ok(None) };
            let session = self.open_session(&conn).await?;
            let r = async {
                let reply = conn.call_method(Some(SERVICE), item.as_str(), Some(IFACE_ITEM), "GetSecret", &(&session.path,)).await.map_err(dbus_error)?;
                let secret: WireSecret = reply.body().deserialize().map_err(dbus_error)?;
                let bytes = session.decrypt(secret)?;
                let password = Password::new(String::from_utf8_lossy(&bytes).into_owned());
                wipe(bytes);
                let attrs = Self::attributes(&conn, &item).await;
                Ok(Some(SavedCredentials {
                    user: attrs.get("user").filter(|u| !u.is_empty()).cloned().or(user.map(String::from)),
                    domain: attrs.get("domain").filter(|d| !d.is_empty()).cloned(),
                    password,
                }))
            }
            .await;
            Self::close_session(&conn, &session).await;
            r
        })
    }

    /// Delete the passwords saved for exactly this address (and `user`, if given). Returns how
    /// many were removed. Blocking.
    pub fn delete(&self, uri: &str, user: Option<&str>) -> Result<usize> {
        let Some(key) = ServerKey::parse(uri) else { return Ok(0) };
        let user = user.or(key.user.as_deref()).filter(|u| !u.is_empty());
        zbus::block_on(async {
            let conn = self.connect().await?;
            let mut attrs: HashMap<&str, &str> = HashMap::from([("xdg:schema", SCHEMA), ("uri", key.uri.as_str())]);
            if let Some(u) = user {
                attrs.insert("user", u);
            }
            let items = self.search(&conn, &attrs).await?;
            let mut n = 0;
            for item in items {
                let reply = conn.call_method(Some(SERVICE), item.as_str(), Some(IFACE_ITEM), "Delete", &()).await.map_err(dbus_error)?;
                let prompt: OwnedObjectPath = reply.body().deserialize().map_err(dbus_error)?;
                if prompt.as_str() == "/" || self.prompt(&conn, &prompt).await?.is_some() {
                    n += 1;
                }
            }
            Ok(n)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn hkdf_rfc5869_case1() {
        let okm = hkdf_sha256(&hex("000102030405060708090a0b0c"), &hex("0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b"), &hex("f0f1f2f3f4f5f6f7f8f9"), 42);
        assert_eq!(okm, hex("3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"));
        // Case 3: no salt, no info.
        let okm = hkdf_sha256(&[], &hex("0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b"), &[], 42);
        assert_eq!(okm, hex("8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d9d201395faa4b61a96c8"));
    }

    #[test]
    fn aes_cbc_sp800_38a() {
        // NIST SP 800-38A F.2.1 (CBC-AES128.Encrypt), first two blocks; then our PKCS#7 block.
        let key: [u8; 16] = hex("2b7e151628aed2a6abf7158809cf4f3c").try_into().unwrap();
        let iv: [u8; 16] = hex("000102030405060708090a0b0c0d0e0f").try_into().unwrap();
        let pt = hex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e51");
        let ct = aes128_cbc_encrypt(&key, &iv, &pt);
        assert_eq!(&ct[..32], &hex("7649abac8119b246cee98e9b12e9197d5086cb9b507219ee95db113a917678b2")[..]);
        assert_eq!(ct.len(), 48);
        assert_eq!(aes128_cbc_decrypt(&key, &iv, &ct).unwrap(), pt);
        let ct = aes128_cbc_encrypt(&key, &iv, b"hunter2");
        assert_eq!(ct.len(), 16);
        assert_eq!(aes128_cbc_decrypt(&key, &iv, &ct).unwrap(), b"hunter2");
        let mut bad = ct.clone();
        bad[15] ^= 1;
        assert!(aes128_cbc_decrypt(&key, &iv, &bad).is_none_or(|v| v != b"hunter2"));
    }

    #[test]
    fn dh_agreement() {
        let a = DhKey::generate();
        let b = DhKey::generate();
        assert_eq!(a.aes_key(&b.public), b.aes_key(&a.public));
        assert!(a.aes_key(&[1]).is_none());
        assert!(a.aes_key(&dh_prime().to_bytes_be()).is_none());
    }

    #[test]
    fn keys() {
        let k = ServerKey::parse("SMB://bob:pw@NAS.local/Share/").unwrap();
        assert_eq!(k, ServerKey { uri: "smb://nas.local/Share".into(), protocol: "smb".into(), server: "nas.local".into(), user: Some("bob".into()) });
        assert_eq!(ServerKey::parse("sftp://h:2222").unwrap().server, "h:2222");
        assert!(ServerKey::parse("nas").is_none());
        assert!(!format!("{:?}", Password::new("hunter2")).contains("hunter2"));
    }
}
