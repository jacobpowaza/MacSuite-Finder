//! The HTTPS client. ureq (blocking) with rustls, the `ring` provider and the system's root
//! certificates. Automatic redirects are turned off: every hop is followed here, after
//! [`policy`] has accepted its URL, so a redirect can never leave the allowed hosts
//! or downgrade to plain HTTP.

use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};

use crate::config::{Config, MAX_META_BYTES, MAX_REDIRECTS};
use crate::error::{Error, ErrorKind, Result};
use crate::policy::{self, Purpose};

/// GitHub API rate-limit headers of an answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RateInfo {
    pub remaining: Option<u64>,
    /// Unix seconds when the window resets.
    pub reset: Option<u64>,
    pub retry_after: Option<u64>,
}

#[derive(Debug)]
pub enum ApiReply {
    Ok { body: Vec<u8>, etag: Option<String> },
    NotModified,
}

/// An open asset download.
pub struct Stream {
    pub status: u16,
    /// Length of the body being sent (for a range request: of the range).
    pub content_length: Option<u64>,
    /// `Content-Range` start byte, when the server answered a range request with 206.
    pub range_start: Option<u64>,
    pub body: Box<dyn Read + Send>,
}

pub struct Client {
    agent: ureq::Agent,
    cfg: Arc<Config>,
}

fn net_err(e: &ureq::Error) -> Error {
    let what = match e {
        ureq::Error::Timeout(_) => "The update server took too long to answer.",
        _ => "Finder couldn’t reach the update server. Check your internet connection and try again.",
    };
    Error::new(ErrorKind::Network, what, e.to_string())
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn header<'a>(r: &'a ureq::http::Response<ureq::Body>, name: &str) -> Option<&'a str> {
    r.headers().get(name).and_then(|v| v.to_str().ok())
}

fn rate_info(r: &ureq::http::Response<ureq::Body>) -> RateInfo {
    let num = |n: &str| header(r, n).and_then(|v| v.trim().parse::<u64>().ok());
    RateInfo { remaining: num("x-ratelimit-remaining"), reset: num("x-ratelimit-reset"), retry_after: num("retry-after") }
}

impl Client {
    pub fn new(cfg: Arc<Config>) -> Result<Client> {
        let mut b = ureq::Agent::config_builder()
            .https_only(!cfg.loopback_http)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_resolve(Some(Duration::from_secs(15)))
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_per_read(Some(Duration::from_secs(30)))
            .user_agent(format!("macsuite-finder-update/{}", env!("CARGO_PKG_VERSION")));
        if !cfg.loopback_http {
            let loaded = rustls_native_certs::load_native_certs();
            let certs: Vec<Certificate<'static>> = loaded.certs.iter().map(|c| Certificate::from_der(c.as_ref()).to_owned()).collect();
            if certs.is_empty() {
                let detail = loaded.errors.iter().map(|e| e.to_string()).collect::<Vec<_>>().join("; ");
                return Err(Error::new(ErrorKind::Network, "Finder found no trusted certificates on this system, so it can’t check for updates securely.", format!("no system root certificates: {detail}")));
            }
            // The ring provider has no post-quantum key exchange (rustls deprecated its default
            // constructor for that reason); classical X25519/P-256 are all GitHub needs.
            #[allow(deprecated)]
            let provider = rustls::crypto::ring::default_provider();
            let tls = TlsConfig::builder()
                .provider(TlsProvider::Rustls)
                .root_certs(RootCerts::new_with_certs(&certs))
                .unversioned_rustls_crypto_provider(Arc::new(provider))
                .build();
            b = b.tls_config(tls);
        }
        Ok(Client { agent: ureq::Agent::new_with_config(b.build()), cfg })
    }

    /// GET `url`, following validated redirects. `headers` are sent on every hop.
    fn get(&self, url: &str, purpose: Purpose, headers: &[(&str, String)]) -> Result<(ureq::http::Response<ureq::Body>, RateInfo)> {
        let mut current = policy::check_url(&self.cfg, url, purpose)?;
        for _hop in 0..=MAX_REDIRECTS {
            let mut req = self.agent.get(current.as_str());
            for (k, v) in headers {
                req = req.header(*k, v.as_str());
            }
            let resp = req.call().map_err(|e| net_err(&e))?;
            let status = resp.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let loc = header(&resp, "location").ok_or_else(|| Error::new(ErrorKind::Server, "The update server sent an answer Finder can’t read.", "redirect without Location"))?;
                let next = current.join(loc).map_err(|e| Error::new(ErrorKind::Policy, "The update server sent Finder somewhere it doesn’t trust, so the update was stopped.", format!("bad redirect target: {e}")))?;
                current = policy::check_url(&self.cfg, next.as_str(), purpose)?;
                continue;
            }
            let rate = rate_info(&resp);
            return Ok((resp, rate));
        }
        Err(Error::new(ErrorKind::Server, "The update server redirected Finder too many times.", format!("more than {MAX_REDIRECTS} redirects")))
    }

    fn read_capped(body: &mut dyn Read, cap: u64) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        body.take(cap + 1).read_to_end(&mut out).map_err(|e| Error::new(ErrorKind::Network, "The connection to the update server was interrupted.", e.to_string()))?;
        if out.len() as u64 > cap {
            return Err(Error::new(ErrorKind::Size, "The update server sent more data than expected, so the update was stopped.", format!("answer larger than {cap} bytes")));
        }
        Ok(out)
    }

    /// A GitHub API call (`path` starts with `/repos/…`), conditional on `etag`.
    pub fn api_get(&self, path: &str, etag: Option<&str>, now: u64) -> Result<ApiReply> {
        let url = format!("{}{}", self.cfg.api_base, path);
        let mut h = vec![("Accept", "application/vnd.github+json".to_string()), ("X-GitHub-Api-Version", "2022-11-28".to_string())];
        if let Some(e) = etag.filter(|e| e.len() < 200 && e.bytes().all(|b| (0x20..0x7f).contains(&b))) {
            h.push(("If-None-Match", e.to_string()));
        }
        let (mut resp, rate) = self.get(&url, Purpose::Api, &h)?;
        let status = resp.status().as_u16();
        match status {
            200 => {
                let new_etag = header(&resp, "etag").map(str::to_string);
                let body = Self::read_capped(&mut resp.body_mut().as_reader(), MAX_META_BYTES)?;
                Ok(ApiReply::Ok { body, etag: new_etag })
            }
            304 => Ok(ApiReply::NotModified),
            403 | 429 if rate.remaining == Some(0) || rate.retry_after.is_some() || status == 429 => {
                let retry = rate.retry_after.map(|s| now + s).or(rate.reset).unwrap_or(now + 3600);
                let mut e = Error::new(ErrorKind::RateLimited, "GitHub is limiting how often Finder may check for updates. Try again later.", format!("HTTP {status}, rate limit: {rate:?}"));
                e.retry_at = Some(retry.max(now + 1));
                Err(e)
            }
            404 => Err(Error::new(ErrorKind::NotFound, "No releases of Finder were found.", format!("HTTP 404 for {path}"))),
            s => Err(Error::new(ErrorKind::Server, "The update server isn’t answering properly right now. Try again later.", format!("HTTP {s} for {path}"))),
        }
    }

    /// A small file (checksums, signature) from a release asset URL.
    pub fn get_small(&self, url: &str, cap: u64) -> Result<Vec<u8>> {
        let (mut resp, _) = self.get(url, Purpose::Download, &[])?;
        let s = resp.status().as_u16();
        if s != 200 {
            return Err(Error::new(ErrorKind::Server, "The update server isn’t answering properly right now. Try again later.", format!("HTTP {s} for {url}")));
        }
        Self::read_capped(&mut resp.body_mut().as_reader(), cap)
    }

    /// Start (or resume, `from > 0`) a download of an asset.
    pub fn open_asset(&self, url: &str, from: u64) -> Result<Stream> {
        let h: Vec<(&str, String)> = if from > 0 { vec![("Range", format!("bytes={from}-"))] } else { vec![] };
        let (resp, _) = self.get(url, Purpose::Download, &h)?;
        let status = resp.status().as_u16();
        let content_length = header(&resp, "content-length").and_then(|v| v.trim().parse().ok());
        let range_start = header(&resp, "content-range").and_then(|v| v.strip_prefix("bytes ")).and_then(|v| v.split(['-', '/']).next()).and_then(|v| v.parse().ok());
        match status {
            200 | 206 => {}
            416 => return Ok(Stream { status, content_length, range_start, body: Box::new(std::io::empty()) }),
            s => return Err(Error::new(ErrorKind::Server, "The update server isn’t answering properly right now. Try again later.", format!("HTTP {s} for {url}"))),
        }
        Ok(Stream { status, content_length, range_start, body: Box::new(resp.into_body().into_reader()) })
    }
}
