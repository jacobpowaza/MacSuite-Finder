//! XDG base directories and the message locale, read from the environment once and passed
//! explicitly so tests can point every source at temporary roots.

use std::path::PathBuf;

/// The base directories the sources are discovered in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XdgDirs {
    /// `$XDG_DATA_HOME` (default `~/.local/share`).
    pub data_home: PathBuf,
    /// `$XDG_CONFIG_HOME` (default `~/.config`).
    pub config_home: PathBuf,
    /// `$XDG_DATA_DIRS` (default `/usr/local/share:/usr/share`), most important first.
    pub data_dirs: Vec<PathBuf>,
}

fn abs_env(key: &str) -> Option<PathBuf> {
    std::env::var_os(key).map(PathBuf::from).filter(|p| p.is_absolute())
}

impl XdgDirs {
    /// From the environment, with the specification's defaults; relative values are ignored as
    /// the specification requires.
    pub fn from_env() -> XdgDirs {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
        let data_dirs = std::env::var("XDG_DATA_DIRS")
            .ok()
            .map(|v| v.split(':').map(PathBuf::from).filter(|p| p.is_absolute()).collect::<Vec<_>>())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| vec![PathBuf::from("/usr/local/share"), PathBuf::from("/usr/share")]);
        XdgDirs { data_home: abs_env("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share")), config_home: abs_env("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")), data_dirs }
    }

    /// Where extensions live: `$XDG_DATA_HOME/macsuite-finder/extensions`.
    pub fn extensions_dir(&self) -> PathBuf {
        self.data_home.join("macsuite-finder/extensions")
    }
    /// `$XDG_DATA_HOME/nautilus/scripts`.
    pub fn nautilus_scripts_dir(&self) -> PathBuf {
        self.data_home.join("nautilus/scripts")
    }
    /// `$XDG_CONFIG_HOME/Thunar/uca.xml`.
    pub fn thunar_uca_file(&self) -> PathBuf {
        self.config_home.join("Thunar/uca.xml")
    }
    /// The service-menu folders, user first, then `$XDG_DATA_DIRS` in order.
    pub fn dolphin_dirs(&self) -> Vec<PathBuf> {
        std::iter::once(&self.data_home).chain(self.data_dirs.iter()).map(|d| d.join("kio/servicemenus")).collect()
    }
}

/// Locale suffixes to try for localized names, most specific first (`de_AT@euro`, `de_AT`,
/// `de@euro`, `de`). Empty for `C`/`POSIX`.
pub fn locale_candidates(name: &str) -> Vec<String> {
    if name.is_empty() || name == "C" || name == "POSIX" || name.starts_with("C.") {
        return Vec::new();
    }
    let (rest, modifier) = match name.split_once('@') {
        Some((r, m)) => (r, Some(m)),
        None => (name, None),
    };
    let rest = rest.split('.').next().unwrap_or(rest);
    let (lang, country) = match rest.split_once('_') {
        Some((l, c)) => (l, Some(c)),
        None => (rest, None),
    };
    let mut c = Vec::new();
    if let (Some(co), Some(m)) = (country, modifier) {
        c.push(format!("{lang}_{co}@{m}"));
    }
    if let Some(co) = country {
        c.push(format!("{lang}_{co}"));
    }
    if let Some(m) = modifier {
        c.push(format!("{lang}@{m}"));
    }
    if !lang.is_empty() {
        c.push(lang.to_string());
    }
    c
}

/// Locale candidates from `LC_ALL`, `LC_MESSAGES` or `LANG`.
pub fn locale_from_env() -> Vec<String> {
    let v = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().filter_map(|k| std::env::var(k).ok()).find(|v| !v.is_empty()).unwrap_or_default();
    locale_candidates(&v)
}
