//! A tiny GitHub-Releases look-alike on `127.0.0.1` for tests and the lifecycle demo: release
//! JSON with ETags, assets with `Range` support, redirects, rate limits and misbehaviour
//! (dropped connections, bad signatures). Plain HTTP, loopback only; compiled for tests and the
//! `mock` feature only.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;

use crate::b64;
use crate::verify::sha256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signing {
    Good,
    /// Signed by a key the app does not trust.
    WrongKey,
    /// `SHA256SUMS.sig` is not published.
    Missing,
    /// `SHA256SUMS` was edited after signing.
    Tampered,
}

#[derive(Clone, Debug)]
pub struct ReleaseSpec {
    pub tag: String,
    pub notes: String,
    pub prerelease: bool,
    pub draft: bool,
    pub files: Vec<(String, Vec<u8>)>,
    pub signing: Signing,
    /// List a wrong checksum for the first file.
    pub bad_hash: bool,
}

impl ReleaseSpec {
    pub fn new(tag: &str, files: Vec<(String, Vec<u8>)>) -> ReleaseSpec {
        ReleaseSpec { tag: tag.into(), notes: format!("## What’s new\n\n- Release {tag}\n- **Bold** and `code`"), prerelease: false, draft: false, files, signing: Signing::Good, bad_hash: false }
    }
}

#[derive(Clone)]
enum Route {
    Body { bytes: Vec<u8>, etag: Option<String> },
    Redirect(String),
    /// Announce the full length, send `after` bytes, then close the connection. `times` limits
    /// how often (the next request is served normally).
    Drop { bytes: Vec<u8>, after: usize, times: u32 },
    /// Send the body at about this many bytes per second.
    Slow { bytes: Vec<u8>, per_sec: usize },
    Status { code: u16, headers: Vec<(String, String)> },
}

struct Inner {
    routes: Mutex<HashMap<String, Route>>,
    hits: Mutex<Vec<String>>,
    releases: Mutex<Vec<(ReleaseSpec, String)>>,
    stop: AtomicBool,
    key: Ed25519KeyPair,
    other_key: Ed25519KeyPair,
    repo: String,
}

pub struct Mock {
    pub port: u16,
    inner: Arc<Inner>,
}

fn keypair() -> Ed25519KeyPair {
    let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).expect("random");
    Ed25519KeyPair::from_pkcs8(doc.as_ref()).expect("key")
}

impl Mock {
    pub fn start(repo: &str) -> Mock {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let inner = Arc::new(Inner { routes: Mutex::default(), hits: Mutex::default(), releases: Mutex::default(), stop: AtomicBool::new(false), key: keypair(), other_key: keypair(), repo: repo.to_string() });
        let i2 = inner.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                if i2.stop.load(Ordering::Relaxed) {
                    break;
                }
                if let Ok(c) = conn {
                    let i3 = i2.clone();
                    std::thread::spawn(move || {
                        let _ = serve(&i3, c);
                    });
                }
            }
        });
        Mock { port, inner }
    }

    pub fn public_key(&self) -> [u8; 32] {
        self.inner.key.public_key().as_ref().try_into().expect("32")
    }

    pub fn public_key_b64(&self) -> String {
        b64::encode(self.inner.key.public_key().as_ref())
    }

    pub fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn config(&self) -> crate::config::Config {
        crate::config::Config::mock(self.port, &self.inner.repo, vec![self.public_key()])
    }

    /// Request lines seen so far (`GET /path`).
    pub fn hits(&self) -> Vec<String> {
        self.inner.hits.lock().unwrap().clone()
    }

    pub fn hits_matching(&self, needle: &str) -> usize {
        self.hits().iter().filter(|h| h.contains(needle)).count()
    }

    fn set_route(&self, path: &str, r: Route) {
        self.inner.routes.lock().unwrap().insert(path.to_string(), r);
    }

    pub fn clear_hits(&self) {
        self.inner.hits.lock().unwrap().clear();
    }

    pub fn asset_path(&self, tag: &str, name: &str) -> String {
        format!("/{}/releases/download/{tag}/{name}", self.inner.repo)
    }

    /// Publish a release (newest last): JSON on the API routes and its assets.
    pub fn publish(&self, spec: ReleaseSpec) {
        let repo = self.inner.repo.clone();
        let mut sums = String::new();
        for (i, (name, data)) in spec.files.iter().enumerate() {
            let mut h = sha256(data);
            if spec.bad_hash && i == 0 {
                h[0] ^= 0xff;
            }
            sums.push_str(&format!("{}  {name}\n", b64::hex(&h)));
        }
        let sig_key = if spec.signing == Signing::WrongKey { &self.inner.other_key } else { &self.inner.key };
        let sig = format!("{}\n", b64::encode(sig_key.sign(sums.as_bytes()).as_ref()));
        let published_sums = if spec.signing == Signing::Tampered { sums.replace("  ", " *") + "\n" } else { sums.clone() };
        let mut assets: Vec<(String, Vec<u8>)> = spec.files.clone();
        assets.push(("SHA256SUMS".into(), published_sums.into_bytes()));
        if spec.signing != Signing::Missing {
            assets.push(("SHA256SUMS.sig".into(), sig.into_bytes()));
        }
        let mut json_assets = Vec::new();
        for (name, data) in &assets {
            let path = self.asset_path(&spec.tag, name);
            json_assets.push(json!({"name": name, "size": data.len(), "browser_download_url": format!("{}{}", self.base(), path)}));
            self.set_route(&path, Route::Body { bytes: data.clone(), etag: None });
        }
        let obj = json!({
            "tag_name": spec.tag, "name": format!("Finder {}", spec.tag.trim_start_matches('v')), "body": spec.notes, "draft": spec.draft, "prerelease": spec.prerelease,
            "html_url": format!("https://github.com/{repo}/releases/tag/{}", spec.tag), "published_at": "2026-01-02T03:04:05Z", "assets": json_assets,
        });
        let mut rel = self.inner.releases.lock().unwrap();
        rel.push((spec, obj.to_string()));
        let all: Vec<serde_json::Value> = rel.iter().rev().map(|(_, j)| serde_json::from_str(j).unwrap()).collect();
        let latest = rel.iter().rev().find(|(s, _)| !s.draft && !s.prerelease).map(|(_, j)| j.clone());
        drop(rel);
        let body = serde_json::to_vec(&all).unwrap();
        self.set_route(&format!("/repos/{repo}/releases"), Route::Body { etag: Some(format!("\"{}\"", b64::hex(&sha256(&body))[..16].to_string())), bytes: body });
        match latest {
            Some(j) => self.set_route(&format!("/repos/{repo}/releases/latest"), Route::Body { etag: Some(format!("\"{}\"", &b64::hex(&sha256(j.as_bytes()))[..16])), bytes: j.into_bytes() }),
            None => self.set_route(&format!("/repos/{repo}/releases/latest"), Route::Status { code: 404, headers: vec![] }),
        }
    }

    /// Make an asset's download drop after `after` bytes, `times` times.
    pub fn drop_download(&self, tag: &str, name: &str, after: usize, times: u32) {
        let path = self.asset_path(tag, name);
        let route = self.inner.routes.lock().unwrap().get(&path).cloned();
        if let Some(Route::Body { bytes, .. }) = route {
            self.set_route(&path, Route::Drop { bytes, after, times });
        }
    }

    pub fn slow_download(&self, tag: &str, name: &str, per_sec: usize) {
        let path = self.asset_path(tag, name);
        let route = self.inner.routes.lock().unwrap().get(&path).cloned();
        if let Some(Route::Body { bytes, .. }) = route {
            self.set_route(&path, Route::Slow { bytes, per_sec });
        }
    }

    /// Serve `to` (a path on this server) under a different path with a 302.
    pub fn redirect(&self, from: &str, to: &str) {
        self.set_route(from, Route::Redirect(to.to_string()));
    }

    pub fn rate_limit_api(&self, reset: u64) {
        let repo = self.inner.repo.clone();
        let r = Route::Status { code: 403, headers: vec![("x-ratelimit-remaining".into(), "0".into()), ("x-ratelimit-reset".into(), reset.to_string())] };
        self.set_route(&format!("/repos/{repo}/releases/latest"), r.clone());
        self.set_route(&format!("/repos/{repo}/releases"), r);
    }

    pub fn raw_body(&self, path: &str, bytes: Vec<u8>) {
        self.set_route(path, Route::Body { bytes, etag: None });
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        self.inner.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

fn respond(s: &mut TcpStream, code: u16, headers: &[(String, String)], len: usize) -> std::io::Result<()> {
    let reason = match code {
        200 => "OK",
        206 => "Partial Content",
        302 => "Found",
        304 => "Not Modified",
        403 => "Forbidden",
        404 => "Not Found",
        416 => "Range Not Satisfiable",
        _ => "Status",
    };
    let mut head = format!("HTTP/1.1 {code} {reason}\r\nConnection: close\r\nContent-Length: {len}\r\n");
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes())
}

fn serve(inner: &Inner, mut s: TcpStream) -> std::io::Result<()> {
    let mut r = BufReader::new(s.try_clone()?);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let mut hdrs = HashMap::new();
    loop {
        let mut h = String::new();
        r.read_line(&mut h)?;
        if h.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            hdrs.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let mut parts = line.split_whitespace();
    let (_method, full_path) = (parts.next().unwrap_or(""), parts.next().unwrap_or("").to_string());
    let path = full_path.split('?').next().unwrap_or("").to_string();
    {
        let mut hit = format!("GET {path}");
        if let Some(r) = hdrs.get("range") {
            hit.push_str(&format!(" range={r}"));
        }
        if hdrs.contains_key("if-none-match") {
            hit.push_str(" conditional");
        }
        inner.hits.lock().unwrap().push(hit);
    }
    let route = {
        let mut routes = inner.routes.lock().unwrap();
        let r = routes.get(&path).cloned();
        if let Some(Route::Drop { bytes, after, times }) = &r {
            let t = *times;
            routes.insert(path.clone(), if t <= 1 { Route::Body { bytes: bytes.clone(), etag: None } } else { Route::Drop { bytes: bytes.clone(), after: *after, times: t - 1 } });
        }
        r
    };
    let range_from = hdrs.get("range").and_then(|v| v.strip_prefix("bytes=")).and_then(|v| v.strip_suffix('-')).and_then(|v| v.parse::<usize>().ok());
    match route {
        None => respond(&mut s, 404, &[], 0)?,
        Some(Route::Status { code, headers }) => respond(&mut s, code, &headers, 0)?,
        Some(Route::Redirect(to)) => respond(&mut s, 302, &[("Location".into(), to)], 0)?,
        Some(Route::Body { bytes, etag }) => {
            if let (Some(e), Some(inm)) = (&etag, hdrs.get("if-none-match"))
                && e == inm
            {
                return respond(&mut s, 304, &[("ETag".into(), e.clone())], 0);
            }
            let mut h: Vec<(String, String)> = etag.iter().map(|e| ("ETag".to_string(), e.clone())).collect();
            match range_from {
                Some(from) if from >= bytes.len() => respond(&mut s, 416, &[], 0)?,
                Some(from) => {
                    h.push(("Content-Range".into(), format!("bytes {from}-{}/{}", bytes.len() - 1, bytes.len())));
                    respond(&mut s, 206, &h, bytes.len() - from)?;
                    s.write_all(&bytes[from..])?;
                }
                None => {
                    respond(&mut s, 200, &h, bytes.len())?;
                    s.write_all(&bytes)?;
                }
            }
        }
        Some(Route::Drop { bytes, after, .. }) => {
            let from = range_from.unwrap_or(0).min(bytes.len());
            let status = if range_from.is_some() { 206 } else { 200 };
            let mut h = vec![];
            if range_from.is_some() {
                h.push(("Content-Range".to_string(), format!("bytes {from}-{}/{}", bytes.len() - 1, bytes.len())));
            }
            respond(&mut s, status, &h, bytes.len() - from)?;
            s.write_all(&bytes[from..(from + after).min(bytes.len())])?;
            s.flush()?;
            let _ = s.shutdown(Shutdown::Both);
        }
        Some(Route::Slow { bytes, per_sec }) => {
            respond(&mut s, 200, &[], bytes.len())?;
            for chunk in bytes.chunks((per_sec / 20).max(1)) {
                if s.write_all(chunk).is_err() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
    Ok(())
}
