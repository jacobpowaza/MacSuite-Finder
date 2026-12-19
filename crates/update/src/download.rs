//! Downloading an asset safely: the signature on `SHA256SUMS` is checked first, the file is
//! written to a private `.part` file (resumable), and nothing is used until its SHA-256 equals
//! the signed checksum for its exact name and its size equals the announced size.

use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::config::{Config, MAX_META_BYTES};
use crate::error::{Error, ErrorKind, Result};
use crate::fsutil;
use crate::http::Client;
use crate::release::{Asset, FilePlan};
use crate::verify::{self, Digest};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Fetching and checking the signed checksums.
    Preparing,
    Downloading,
    Verifying,
    Installing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub phase: Phase,
    pub done: u64,
    pub total: u64,
    /// Smoothed transfer rate in bytes per second (0 until measured).
    pub bytes_per_sec: f64,
}

/// A file that passed every check; the path is private (0600) in the update cache.
#[derive(Clone, Debug)]
pub struct Verified {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub digest: Digest,
}

/// `<cache>/<version>/`, created private.
pub fn version_dir(cache: &Path, version: &str) -> Result<PathBuf> {
    if !verify::safe_name(version) {
        return Err(Error::new(ErrorKind::Policy, "The update has an unusable version.", format!("version {version:?}")));
    }
    let dir = cache.join(version);
    fsutil::create_private_dir(&dir).map_err(|e| Error::io("The update can’t be saved", &e))?;
    Ok(dir)
}

/// Fetch `SHA256SUMS` and its signature, verify, and return the signed digest of `name`.
pub fn signed_digest_for(client: &Client, cfg: &Config, plan: &FilePlan, name: &str) -> Result<Digest> {
    let sums = client.get_small(&plan.sums.url, MAX_META_BYTES)?;
    let sig = client.get_small(&plan.sig.url, 4096)?;
    verify::signed_digest(&sums, &sig, &cfg.keys, name)
}

struct Speed {
    last: Instant,
    last_bytes: u64,
    ema: f64,
}

impl Speed {
    fn new() -> Speed {
        let now = Instant::now();
        Speed { last: now, last_bytes: 0, ema: 0.0 }
    }

    fn tick(&mut self, bytes: u64) {
        let dt = self.last.elapsed().as_secs_f64();
        if dt >= 0.25 {
            let inst = (bytes - self.last_bytes) as f64 / dt;
            self.ema = if self.ema == 0.0 { inst } else { 0.7 * self.ema + 0.3 * inst };
            self.last = Instant::now();
            self.last_bytes = bytes;
        }
    }
}

fn interrupted(e: &dyn std::fmt::Display) -> Error {
    Error::new(ErrorKind::Network, "The connection was interrupted before the update finished downloading. Try again to continue.", e.to_string())
}

/// Download `asset` into `<cache>/<version>/`, verify it against the signed checksums and return
/// the verified file. `cancel` stops it between blocks; the partial file is kept for resuming
/// (and re-verified in full at the end, so a damaged partial file can never be installed).
#[allow(clippy::too_many_arguments)]
pub fn fetch(client: &Client, cfg: &Config, plan: &FilePlan, asset: &Asset, cache: &Path, version: &str, cancel: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> Result<Verified> {
    let total = asset.size;
    let mut report = |phase, done, speed: f64| progress(Progress { phase, done, total, bytes_per_sec: speed });
    report(Phase::Preparing, 0, 0.0);
    let want = signed_digest_for(client, cfg, plan, &asset.name)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::cancelled());
    }
    let dir = version_dir(cache, version)?;
    let final_path = dir.join(&asset.name);
    let part = dir.join(format!("{}.part", asset.name));

    // A verified copy from an earlier run is reused.
    if let Ok(meta) = std::fs::metadata(&final_path)
        && meta.len() == total
        && verify::sha256_file(&final_path, cancel).is_ok_and(|d| d == want)
    {
        report(Phase::Verifying, total, 0.0);
        return Ok(Verified { path: final_path, name: asset.name.clone(), size: total, digest: want });
    }
    let _ = std::fs::remove_file(&final_path);

    let mut speed = Speed::new();
    let mut restarted = false;
    loop {
        let have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if have > total {
            let _ = std::fs::remove_file(&part);
            continue;
        }
        if have < total {
            let stream = client.open_asset(&asset.url, have)?;
            let (mut offset, truncate) = match (stream.status, have) {
                (206, h) if h > 0 && stream.range_start == Some(h) => (h, false),
                (200, _) => (0, true),
                (416, _) if !restarted => {
                    // The partial file is not usable for the range asked: start again.
                    let _ = std::fs::remove_file(&part);
                    restarted = true;
                    continue;
                }
                (s, _) => return Err(Error::new(ErrorKind::Server, "The update server sent an answer Finder can’t use.", format!("HTTP {s}, range start {:?}", stream.range_start))),
            };
            if let Some(cl) = stream.content_length
                && cl != total - offset
            {
                return Err(Error::new(ErrorKind::Size, "The update isn’t the size that was announced, so it was not downloaded.", format!("{}: Content-Length {cl}, expected {}", asset.name, total - offset)));
            }
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create(true).mode(0o600);
            if truncate {
                opts.truncate(true);
            } else {
                opts.append(true);
            }
            let mut file = opts.open(&part).map_err(|e| Error::io("The update can’t be saved", &e))?;
            let mut body = stream.body;
            let mut buf = vec![0u8; 128 * 1024];
            let mut last_report = Instant::now() - Duration::from_secs(1);
            speed = Speed::new();
            speed.last_bytes = offset;
            loop {
                if cancel.load(Ordering::Relaxed) {
                    let _ = file.sync_all();
                    return Err(Error::cancelled());
                }
                let n = match body.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) => {
                        let _ = file.sync_all();
                        return Err(interrupted(&e));
                    }
                };
                if offset + n as u64 > total {
                    let _ = std::fs::remove_file(&part);
                    return Err(Error::new(ErrorKind::Size, "The update server sent more data than announced, so the download was discarded.", format!("{}: more than {total} bytes", asset.name)));
                }
                file.write_all(&buf[..n]).map_err(|e| Error::io("The update can’t be saved", &e))?;
                offset += n as u64;
                speed.tick(offset);
                if last_report.elapsed() >= Duration::from_millis(100) {
                    last_report = Instant::now();
                    report(Phase::Downloading, offset, speed.ema);
                }
            }
            file.sync_all().map_err(|e| Error::io("The update can’t be saved", &e))?;
            if offset != total {
                return Err(interrupted(&format!("{}: connection closed after {offset} of {total} bytes", asset.name)));
            }
        }
        break;
    }
    report(Phase::Downloading, total, speed.ema);
    report(Phase::Verifying, total, 0.0);
    let got = verify::sha256_file(&part, cancel)?;
    if let Err(e) = verify::check_digest(&asset.name, &got, &want) {
        // Not what was signed (or a damaged resume): never keep it.
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    fsutil::set_mode(&part, 0o600).map_err(|e| Error::io("The update can’t be saved", &e))?;
    std::fs::rename(&part, &final_path).map_err(|e| Error::io("The update can’t be saved", &e))?;
    fsutil::fsync_dir(&dir);
    Ok(Verified { path: final_path, name: asset.name.clone(), size: total, digest: got })
}

/// Remove cached downloads of every version except those in `keep`.
pub fn prune_cache(cache: &Path, keep: &[&str]) {
    let Ok(rd) = std::fs::read_dir(cache) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !keep.contains(&name.as_str()) && e.path().is_dir() {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}
