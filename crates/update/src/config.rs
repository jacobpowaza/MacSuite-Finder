//! Where updates come from and whom to trust. Everything that decides what the updater may
//! contact or install is here, in one place.

use crate::b64;

/// The GitHub repository whose releases are offered. Override at build time with the
/// `MACSUITE_UPDATE_REPO` environment variable (`owner/name`).
pub const REPO: &str = match option_env!("MACSUITE_UPDATE_REPO") {
    Some(r) => r,
    None => "jacobpowaza/MacSuite-Finder",
};

/// Host of the release metadata API.
pub const API_HOST: &str = "api.github.com";

/// The only hosts a download may come from, directly or through a redirect. Exact matches only.
pub const DOWNLOAD_HOSTS: &[&str] = &["github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"];

/// Ed25519 public keys (base64, 32 bytes) whose signature over `SHA256SUMS` is accepted. More
/// than one entry supports rotation: add the new key, ship a release signed with either, then
/// retire the old key a release later. The private halves never live in this repository (CI signs
/// with the `RELEASE_SIGNING_KEY` secret).
pub const PUBLIC_KEYS: &[&str] = &["Z88vugdPEZ0Aq4owNKBy5bHjr6xmWT34TmTU3MPe5BQ="];

/// Largest release asset that is downloaded (the AppImage is the biggest).
pub const MAX_ASSET_BYTES: u64 = 512 * 1024 * 1024;
/// Largest `SHA256SUMS` / signature / API response accepted.
pub const MAX_META_BYTES: u64 = 2 * 1024 * 1024;
/// Release notes are cut to this many bytes.
pub const MAX_NOTES_BYTES: usize = 64 * 1024;
/// Redirect hops followed (each one is checked against the host list).
pub const MAX_REDIRECTS: usize = 5;

/// What the updater may contact and trust. [`Config::production`] is what the app uses; tests
/// build their own against a local server.
#[derive(Clone, Debug)]
pub struct Config {
    pub repo: String,
    /// `https://api.github.com` (no trailing slash).
    pub api_base: String,
    pub api_host: String,
    pub download_hosts: Vec<String>,
    pub keys: Vec<[u8; 32]>,
    /// Plain HTTP to a loopback address (the local mock server of the tests). Never true in
    /// [`Config::production`].
    pub loopback_http: bool,
    pub max_asset_bytes: u64,
}

/// A repository name safe to put into a URL path: `owner/name` of ASCII letters, digits, `-`, `_`
/// and `.`.
pub fn valid_repo(r: &str) -> bool {
    let mut parts = r.split('/');
    let ok = |s: &str| !s.is_empty() && s.len() <= 100 && s != "." && s != ".." && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    matches!((parts.next(), parts.next(), parts.next()), (Some(a), Some(b), None) if ok(a) && ok(b))
}

pub fn parse_keys(list: &[&str]) -> Vec<[u8; 32]> {
    list.iter().filter_map(|k| b64::decode(k)).filter_map(|v| <[u8; 32]>::try_from(v.as_slice()).ok()).collect()
}

impl Config {
    /// The real configuration. A build with the `mock` feature may take the endpoint and keys from
    /// `MACSUITE_UPDATE_MOCK_*` variables (see `Config::mock_from_env`); other builds cannot.
    pub fn production() -> Config {
        #[cfg(feature = "mock")]
        if let Some(c) = Config::mock_from_env() {
            return c;
        }
        Config {
            repo: REPO.to_string(),
            api_base: format!("https://{API_HOST}"),
            api_host: API_HOST.to_string(),
            download_hosts: DOWNLOAD_HOSTS.iter().map(|h| h.to_string()).collect(),
            keys: parse_keys(PUBLIC_KEYS),
            loopback_http: false,
            max_asset_bytes: MAX_ASSET_BYTES,
        }
    }

    /// A configuration for a local mock server on `127.0.0.1:port`, trusting `keys`.
    #[cfg(any(test, feature = "mock"))]
    pub fn mock(port: u16, repo: &str, keys: Vec<[u8; 32]>) -> Config {
        Config {
            repo: repo.to_string(),
            api_base: format!("http://127.0.0.1:{port}"),
            api_host: "127.0.0.1".into(),
            download_hosts: vec!["127.0.0.1".into()],
            keys,
            loopback_http: true,
            max_asset_bytes: MAX_ASSET_BYTES,
        }
    }

    /// `MACSUITE_UPDATE_MOCK_PORT` (and optionally `_REPO`, `_KEYS`: comma-separated base64).
    #[cfg(feature = "mock")]
    pub fn mock_from_env() -> Option<Config> {
        let port: u16 = std::env::var("MACSUITE_UPDATE_MOCK_PORT").ok()?.parse().ok()?;
        let repo = std::env::var("MACSUITE_UPDATE_MOCK_REPO").unwrap_or_else(|_| REPO.to_string());
        let keys = std::env::var("MACSUITE_UPDATE_MOCK_KEYS").ok()?;
        let list: Vec<&str> = keys.split(',').collect();
        Some(Config::mock(port, &repo, parse_keys(&list)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_keys_parse_and_repo_is_valid() {
        let cfg = Config::production();
        assert_eq!(cfg.keys.len(), PUBLIC_KEYS.len(), "every embedded key must be 32 bytes of valid base64");
        assert!(!cfg.keys.is_empty());
        assert!(valid_repo(&cfg.repo), "{}", cfg.repo);
        assert!(!cfg.loopback_http);
        assert_eq!(cfg.download_hosts, ["github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"]);
    }

    #[test]
    fn repo_names_are_checked() {
        assert!(valid_repo("a/b"));
        assert!(valid_repo("some-one/Mac_Suite.Finder"));
        for bad in ["", "a", "a/b/c", "/b", "a/", "a/..", "../b", "a b/c", "a/b?x=1", "a/b#", "a\\b/c", "é/b"] {
            assert!(!valid_repo(bad), "{bad:?}");
        }
    }
}
