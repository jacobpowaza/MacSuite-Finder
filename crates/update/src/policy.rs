//! Which URLs the updater may fetch. Every request and every redirect hop goes through here.
//!
//! * `https` only (plain `http` only to a loopback address when the configuration says so: the
//!   tests' local server, never the real configuration);
//! * exact host match against the configured list: no subdomains, no suffix tricks, no IP
//!   literals, no user info, no ports other than the scheme's default;
//! * downloads of release assets must additionally live under `/<repo>/releases/download/`.

use url::{Host, Url};

use crate::config::Config;
use crate::error::{Error, ErrorKind, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// A GitHub API request (metadata).
    Api,
    /// A release asset or a redirect hop on the way to one.
    Download,
}

fn refuse(why: impl Into<String>) -> Error {
    Error::new(ErrorKind::Policy, "The update server sent Finder somewhere it doesn’t trust, so the update was stopped.", why)
}

/// Parse and validate `raw`. Returns the parsed URL.
pub fn check_url(cfg: &Config, raw: &str, purpose: Purpose) -> Result<Url> {
    if raw.len() > 8192 || raw.chars().any(|c| c.is_control() || c == '\\' || c == ' ') {
        return Err(refuse("malformed URL"));
    }
    let url = Url::parse(raw).map_err(|e| refuse(format!("unparsable URL: {e}")))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(refuse("URL contains credentials"));
    }
    let host = match url.host() {
        Some(Host::Domain(d)) => d.to_ascii_lowercase(),
        Some(Host::Ipv4(a)) if cfg.loopback_http && a.is_loopback() => a.to_string(),
        _ => return Err(refuse("URL host is not an allowed domain name")),
    };
    let loopback = cfg.loopback_http && host == "127.0.0.1";
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        s => return Err(refuse(format!("scheme {s} is not allowed"))),
    }
    if !loopback && url.port().is_some() {
        return Err(refuse("URL names a port"));
    }
    let allowed = match purpose {
        Purpose::Api => host == cfg.api_host,
        Purpose::Download => cfg.download_hosts.contains(&host),
    };
    if !allowed {
        return Err(refuse(format!("host {host} is not on the list for this request")));
    }
    if url.fragment().is_some() {
        return Err(refuse("URL has a fragment"));
    }
    Ok(url)
}

/// A release-asset URL from the release JSON: allowed host plus the repository's download path.
pub fn check_asset_url(cfg: &Config, raw: &str) -> Result<Url> {
    let url = check_url(cfg, raw, Purpose::Download)?;
    let want = format!("/{}/releases/download/", cfg.repo);
    if !url.path().starts_with(&want) || url.path().contains("..") || url.path().contains("//") || url.query().is_some() {
        return Err(refuse(format!("{} is not a release download of {}", url.path(), cfg.repo)));
    }
    Ok(url)
}

/// The release page link shown to the user (opened with the desktop's browser).
pub fn check_page_url(cfg: &Config, raw: &str) -> Result<Url> {
    let url = check_url(cfg, raw, Purpose::Download)?;
    if !url.path().starts_with(&format!("/{}/", cfg.repo)) || url.path().contains("..") {
        return Err(refuse("not a page of the release repository"));
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config::production()
    }

    #[test]
    fn accepts_exact_hosts_over_https() {
        let c = cfg();
        let a = format!("https://github.com/{}/releases/download/v0.2.0/x.AppImage", c.repo);
        assert!(check_asset_url(&c, &a).is_ok());
        assert!(check_url(&c, "https://objects.githubusercontent.com/github-production-release-asset/1?X=1", Purpose::Download).is_ok());
        assert!(check_url(&c, "https://release-assets.githubusercontent.com/github-production-release-asset/1?X=1", Purpose::Download).is_ok());
        assert!(check_url(&c, "https://api.github.com/repos/a/b/releases/latest", Purpose::Api).is_ok());
        assert!(check_url(&c, "https://GITHUB.com/x", Purpose::Download).is_ok(), "hosts compare case-insensitively");
    }

    #[test]
    fn rejects_wrong_hosts_schemes_and_tricks() {
        let c = cfg();
        for bad in [
            "http://github.com/x",
            "ftp://github.com/x",
            "https://evil.com/x",
            "https://github.com.evil.com/x",
            "https://evilgithub.com/x",
            "https://sub.github.com/x",
            "https://github.com@evil.com/x",
            "https://user:pw@github.com/x",
            "https://github.com:8443/x",
            "https://github.com:443@evil.com/x",
            "https://objects.githubusercontent.com.evil.com/x",
            "https://raw.githubusercontent.com/x",
            "https://api.github.com/x",
            "https://127.0.0.1/x",
            "https://[::1]/x",
            "https://1.2.3.4/x",
            "https://github.com\\@evil.com/x",
            "https://github.com/x y",
            "https://github.com/x#frag",
            "//github.com/x",
            "/relative",
            "",
        ] {
            assert!(check_url(&c, bad, Purpose::Download).is_err(), "{bad:?} must be refused");
        }
        // The API host is not a download host and vice versa.
        assert!(check_url(&c, "https://github.com/x", Purpose::Api).is_err());
    }

    #[test]
    fn asset_urls_must_be_release_downloads_of_the_repo() {
        let c = cfg();
        for bad in [
            "https://github.com/someone-else/repo/releases/download/v1/x",
            "https://github.com/jacobpowaza/MacSuite-Finder/archive/main.zip",
            "https://github.com/jacobpowaza/MacSuite-Finder/releases/download/../../x",
            "https://github.com/jacobpowaza/MacSuite-Finder/releases/download/v1/x?token=1",
        ] {
            assert!(check_asset_url(&c, bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn plain_http_only_to_loopback_when_configured() {
        let real = cfg();
        assert!(check_url(&real, "http://127.0.0.1:80/x", Purpose::Api).is_err());
        let m = Config::mock(8080, "a/b", vec![]);
        assert!(check_url(&m, "http://127.0.0.1:8080/repos/a/b/releases/latest", Purpose::Api).is_ok());
        assert!(check_url(&m, "http://127.0.0.2:8080/x", Purpose::Download).is_err(), "only the exact configured host");
        assert!(check_url(&m, "http://localhost:8080/x", Purpose::Download).is_err());
        assert!(check_url(&m, "http://evil.com/x", Purpose::Download).is_err());
    }
}
