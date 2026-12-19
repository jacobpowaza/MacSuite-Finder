//! Release metadata from the GitHub Releases API: parsing, choosing the newest acceptable
//! release, and naming the files that belong to it.

use serde::{Deserialize, Serialize};

use crate::config::{Config, MAX_NOTES_BYTES};
use crate::error::{Error, ErrorKind, Result};
use crate::policy;
use crate::verify::safe_name;
use crate::version::Version;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub tag: String,
    pub version: String,
    pub title: String,
    /// The release body (markdown), cut to `MAX_NOTES_BYTES`.
    pub notes: String,
    pub prerelease: bool,
    /// The release page (checked: github.com under the repository).
    pub page: String,
    pub published: Option<String>,
    pub assets: Vec<Asset>,
}

impl Release {
    pub fn semver(&self) -> Version {
        Version::parse(&self.version).unwrap_or(Version { major: 0, minor: 0, patch: 0, pre: vec![], build: String::new() })
    }

    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name == name)
    }
}

#[derive(Deserialize)]
struct RawAsset {
    name: Option<String>,
    size: Option<u64>,
    browser_download_url: Option<String>,
}

#[derive(Deserialize)]
struct RawRelease {
    tag_name: Option<String>,
    name: Option<String>,
    body: Option<String>,
    draft: Option<bool>,
    prerelease: Option<bool>,
    html_url: Option<String>,
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<RawAsset>,
}

fn parse_err(why: impl Into<String>) -> Error {
    Error::new(ErrorKind::Server, "The update server sent an answer Finder can’t read.", why)
}

fn cut(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// Convert one API object. `None` for drafts and objects that are not usable releases (no valid
/// semver tag, or a tag that does not sit well in file names); `include_pre` admits pre-releases.
fn convert(cfg: &Config, raw: RawRelease, include_pre: bool) -> Option<Release> {
    if raw.draft.unwrap_or(false) {
        return None;
    }
    let tag = raw.tag_name?;
    let v = Version::parse(&tag)?;
    let pre = raw.prerelease.unwrap_or(false) || v.is_prerelease();
    if pre && !include_pre {
        return None;
    }
    let version = v.core_string();
    if !safe_name(&version) {
        return None;
    }
    let page = raw.html_url.filter(|u| policy::check_page_url(cfg, u).is_ok()).unwrap_or_else(|| format!("https://github.com/{}/releases/tag/{tag}", cfg.repo));
    let assets = raw
        .assets
        .into_iter()
        .filter_map(|a| {
            let (name, size, url) = (a.name?, a.size?, a.browser_download_url?);
            safe_name(&name).then_some(Asset { name, size, url })
        })
        .collect();
    Some(Release { title: raw.name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| format!("Finder {version}")), tag, version, notes: cut(raw.body.as_deref().unwrap_or("").trim(), MAX_NOTES_BYTES), prerelease: pre, page, published: raw.published_at, assets })
}

/// The answer of `/releases/latest` (one object; the API never returns drafts or pre-releases
/// there, but they are filtered anyway).
pub fn parse_latest(cfg: &Config, json: &[u8], include_pre: bool) -> Result<Option<Release>> {
    let raw: RawRelease = serde_json::from_slice(json).map_err(|e| parse_err(format!("release JSON: {e}")))?;
    Ok(convert(cfg, raw, include_pre))
}

/// The answer of `/releases` (a list): the highest-version acceptable release.
pub fn parse_list(cfg: &Config, json: &[u8], include_pre: bool) -> Result<Option<Release>> {
    let raw: Vec<RawRelease> = serde_json::from_slice(json).map_err(|e| parse_err(format!("release list JSON: {e}")))?;
    Ok(raw.into_iter().filter_map(|r| convert(cfg, r, include_pre)).max_by_key(|r| r.semver()))
}

/// The files of a release this machine needs, with their exact expected names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FilePlan {
    pub sums: Asset,
    pub sig: Asset,
    pub appimage: Option<Asset>,
    pub tarball: Option<Asset>,
    pub deb: Option<Asset>,
    pub rpm: Option<Asset>,
}

/// Kernel architecture as used in the release file names.
pub fn arch() -> &'static str {
    std::env::consts::ARCH
}

pub fn appimage_name(version: &str, arch: &str) -> String {
    format!("macsuite-finder-{version}-{arch}.AppImage")
}
pub fn tarball_name(version: &str, arch: &str) -> String {
    format!("macsuite-finder-{version}-linux-{arch}.tar.xz")
}
pub fn deb_name(version: &str, arch: &str) -> String {
    let deb_arch = match arch {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        o => o,
    };
    format!("macsuite-finder_{version}-1_{deb_arch}.deb")
}
pub fn rpm_name(version: &str, arch: &str) -> String {
    format!("macsuite-finder-{version}-1.{arch}.rpm")
}

impl FilePlan {
    /// Pick the files by exact name, refusing any whose URL leaves the allowed hosts or whose size
    /// is zero or above the cap. `SHA256SUMS` and its signature are required.
    pub fn for_release(cfg: &Config, rel: &Release, arch: &str) -> Result<FilePlan> {
        let find = |name: String| -> Result<Option<Asset>> {
            match rel.asset(&name) {
                None => Ok(None),
                Some(a) => {
                    if a.size == 0 || a.size > cfg.max_asset_bytes {
                        return Err(Error::new(ErrorKind::Size, "The update is larger than Finder accepts, so it was not downloaded.", format!("{name}: {} bytes", a.size)));
                    }
                    policy::check_asset_url(cfg, &a.url)?;
                    Ok(Some(a.clone()))
                }
            }
        };
        let need = |name: &str, what: &str| -> Result<Asset> {
            find(name.to_string())?.ok_or_else(|| Error::new(ErrorKind::Checksum, format!("This release has no {what}, so it can’t be verified and was not installed."), format!("{name} missing from the release")))
        };
        let v = &rel.version;
        Ok(FilePlan {
            sums: need("SHA256SUMS", "list of checksums")?,
            sig: need("SHA256SUMS.sig", "signature")?,
            appimage: find(appimage_name(v, arch))?,
            tarball: find(tarball_name(v, arch))?,
            deb: find(deb_name(v, arch))?,
            rpm: find(rpm_name(v, arch))?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cfg() -> Config {
        Config::production()
    }

    fn rel(tag: &str, pre: bool, draft: bool) -> serde_json::Value {
        let v = tag.trim_start_matches('v');
        let base = format!("https://github.com/{}/releases/download/{tag}", cfg().repo);
        json!({
            "tag_name": tag, "name": format!("Finder {v}"), "body": "## Notes\n\n- one\n- **two**", "draft": draft, "prerelease": pre,
            "html_url": format!("https://github.com/{}/releases/tag/{tag}", cfg().repo), "published_at": "2026-01-02T03:04:05Z",
            "assets": [
                {"name": "SHA256SUMS", "size": 300, "browser_download_url": format!("{base}/SHA256SUMS")},
                {"name": "SHA256SUMS.sig", "size": 89, "browser_download_url": format!("{base}/SHA256SUMS.sig")},
                {"name": appimage_name(v, "x86_64"), "size": 1000, "browser_download_url": format!("{base}/{}", appimage_name(v, "x86_64"))},
                {"name": tarball_name(v, "x86_64"), "size": 2000, "browser_download_url": format!("{base}/{}", tarball_name(v, "x86_64"))},
            ]
        })
    }

    #[test]
    fn parses_a_release() {
        let j = rel("v0.2.0", false, false).to_string();
        let r = parse_latest(&cfg(), j.as_bytes(), false).unwrap().unwrap();
        assert_eq!(r.version, "0.2.0");
        assert_eq!(r.tag, "v0.2.0");
        assert_eq!(r.title, "Finder 0.2.0");
        assert!(r.notes.starts_with("## Notes"));
        assert_eq!(r.assets.len(), 4);
        assert!(r.page.starts_with("https://github.com/"));
        let plan = FilePlan::for_release(&cfg(), &r, "x86_64").unwrap();
        assert_eq!(plan.appimage.unwrap().name, "macsuite-finder-0.2.0-x86_64.AppImage");
        assert!(plan.tarball.is_some() && plan.deb.is_none() && plan.rpm.is_none());
    }

    #[test]
    fn drafts_and_prereleases_are_ignored_unless_asked() {
        let draft = rel("v0.3.0", false, true).to_string();
        assert!(parse_latest(&cfg(), draft.as_bytes(), true).unwrap().is_none(), "drafts never count");
        let pre = rel("v0.3.0-rc.1", true, false).to_string();
        assert!(parse_latest(&cfg(), pre.as_bytes(), false).unwrap().is_none());
        assert!(parse_latest(&cfg(), pre.as_bytes(), true).unwrap().is_some());
        // A pre-release tag without the API flag is still a pre-release.
        let sneaky = rel("v0.3.0-beta", false, false).to_string();
        assert!(parse_latest(&cfg(), sneaky.as_bytes(), false).unwrap().is_none());
    }

    #[test]
    fn list_picks_the_highest_acceptable_version() {
        let list = json!([rel("v0.2.0", false, false), rel("v0.4.0", false, true), rel("v0.3.0-rc.1", true, false), rel("v0.1.5", false, false), {"tag_name": "nightly"}]).to_string();
        assert_eq!(parse_list(&cfg(), list.as_bytes(), false).unwrap().unwrap().version, "0.2.0");
        assert_eq!(parse_list(&cfg(), list.as_bytes(), true).unwrap().unwrap().version, "0.3.0-rc.1");
        assert!(parse_list(&cfg(), b"[]", true).unwrap().is_none());
    }

    #[test]
    fn malformed_json_is_an_error_not_a_panic() {
        for j in ["", "{", "[1,2", "null", "\"x\"", "{\"tag_name\": 5}"] {
            assert!(parse_latest(&cfg(), j.as_bytes(), false).is_err(), "{j:?}");
        }
        assert!(parse_list(&cfg(), b"{}", false).is_err());
    }

    #[test]
    fn notes_are_capped() {
        let mut v = rel("v0.2.0", false, false);
        v["body"] = json!("é".repeat(MAX_NOTES_BYTES));
        let r = parse_latest(&cfg(), v.to_string().as_bytes(), false).unwrap().unwrap();
        assert!(r.notes.len() <= MAX_NOTES_BYTES + 4);
        assert!(r.notes.ends_with('…'));
    }

    #[test]
    fn plan_refuses_missing_signature_foreign_urls_and_huge_files() {
        let mut v = rel("v0.2.0", false, false);
        let r = parse_latest(&cfg(), v.to_string().as_bytes(), false).unwrap().unwrap();
        let mut no_sig = r.clone();
        no_sig.assets.retain(|a| a.name != "SHA256SUMS.sig");
        assert_eq!(FilePlan::for_release(&cfg(), &no_sig, "x86_64").unwrap_err().kind, ErrorKind::Checksum);
        v["assets"][2]["browser_download_url"] = json!("https://evil.example/macsuite-finder-0.2.0-x86_64.AppImage");
        let r2 = parse_latest(&cfg(), v.to_string().as_bytes(), false).unwrap().unwrap();
        assert_eq!(FilePlan::for_release(&cfg(), &r2, "x86_64").unwrap_err().kind, ErrorKind::Policy);
        let mut huge = r.clone();
        huge.assets[2].size = 600 * 1024 * 1024;
        assert_eq!(FilePlan::for_release(&cfg(), &huge, "x86_64").unwrap_err().kind, ErrorKind::Size);
        let mut zero = r;
        zero.assets[2].size = 0;
        assert_eq!(FilePlan::for_release(&cfg(), &zero, "x86_64").unwrap_err().kind, ErrorKind::Size);
    }

    #[test]
    fn mismatched_names_are_not_picked() {
        // An asset for another version is never taken for this release's file.
        let mut v = rel("v0.2.0", false, false);
        v["assets"][2]["name"] = json!("macsuite-finder-0.1.0-x86_64.AppImage");
        let r = parse_latest(&cfg(), v.to_string().as_bytes(), false).unwrap().unwrap();
        assert!(FilePlan::for_release(&cfg(), &r, "x86_64").unwrap().appimage.is_none());
        // Unsafe names are dropped at parse time.
        let mut v = rel("v0.2.0", false, false);
        v["assets"][2]["name"] = json!("../x");
        let r = parse_latest(&cfg(), v.to_string().as_bytes(), false).unwrap().unwrap();
        assert_eq!(r.assets.len(), 3);
    }

    #[test]
    fn package_file_names() {
        assert_eq!(deb_name("0.2.0", "x86_64"), "macsuite-finder_0.2.0-1_amd64.deb");
        assert_eq!(rpm_name("0.2.0", "aarch64"), "macsuite-finder-0.2.0-1.aarch64.rpm");
    }
}
