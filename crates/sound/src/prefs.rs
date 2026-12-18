//! Sound preferences: the application's own settings ([`SoundPrefs`]) and the
//! desktop-wide "event sounds" switch (GNOME `gsettings`, KDE config files).

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::str::FromStr;

/// The application's sound settings, supplied by the caller.
///
/// Parsed from (and written to) a tiny `key = value` text format; see
/// [`SoundPrefs::from_str`] / [`SoundPrefs::to_config_string`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SoundPrefs {
    /// Master switch for interface sounds.
    pub enabled: bool,
    /// Volume from `0.0` (silent) to `1.0` (the level the sounds were mastered at).
    /// Applied with a squared taper so the slider feels roughly perceptual.
    pub volume: f32,
    /// Stay silent when the desktop's "event sounds" setting is off.
    pub follow_system: bool,
}

impl Default for SoundPrefs {
    fn default() -> Self {
        Self { enabled: true, volume: 1.0, follow_system: true }
    }
}

/// A line of the preferences text that could not be understood.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefsError {
    /// 1-based line number.
    pub line: usize,
    /// What was wrong.
    pub message: String,
}

impl fmt::Display for PrefsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sound preferences, line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for PrefsError {}

impl SoundPrefs {
    /// Linear gain applied to every sound: the volume with a squared taper.
    /// Non-finite volumes count as silence; values are clamped to `[0, 1]`.
    pub fn gain(&self) -> f32 {
        if !self.enabled || !self.volume.is_finite() {
            return 0.0;
        }
        let v = self.volume.clamp(0.0, 1.0);
        v * v
    }

    /// Serializes to the text format accepted by [`FromStr`].
    pub fn to_config_string(&self) -> String {
        format!(
            "enabled = {}\nvolume = {}\nfollow_system = {}\n",
            self.enabled, self.volume, self.follow_system
        )
    }
}

fn parse_flag(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

impl FromStr for SoundPrefs {
    type Err = PrefsError;

    /// Parses `key = value` lines. `#` or `;` start comments, `[section]`
    /// headers and unknown keys are ignored (forward compatible), values may
    /// be quoted. Keys: `enabled` (bool), `volume` (0–1, clamped; a trailing
    /// `%` means percent), `follow_system` (bool). Missing keys keep their defaults.
    fn from_str(text: &str) -> Result<Self, PrefsError> {
        let mut prefs = Self::default();
        for (idx, raw) in text.lines().enumerate() {
            let line = idx + 1;
            let err = |message: String| PrefsError { line, message };
            let content = raw.split(['#', ';']).next().unwrap_or("").trim();
            if content.is_empty() || (content.starts_with('[') && content.ends_with(']')) {
                continue;
            }
            let Some((key, value)) = content.split_once('=') else {
                return Err(err(format!("expected `key = value`, found `{content}`")));
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim().trim_matches(['"', '\'']).trim();
            match key.as_str() {
                "enabled" | "follow_system" => {
                    let b = parse_flag(value)
                        .ok_or_else(|| err(format!("`{key}` must be true or false, found `{value}`")))?;
                    if key == "enabled" {
                        prefs.enabled = b;
                    } else {
                        prefs.follow_system = b;
                    }
                }
                "volume" => {
                    let (number, scale) = match value.strip_suffix('%') {
                        Some(n) => (n.trim(), 0.01),
                        None => (value, 1.0),
                    };
                    let v: f32 = number
                        .parse()
                        .map_err(|_| err(format!("`volume` must be a number, found `{value}`")))?;
                    if !v.is_finite() {
                        return Err(err("`volume` must be finite".into()));
                    }
                    prefs.volume = (v * scale).clamp(0.0, 1.0);
                }
                _ => {}
            }
        }
        Ok(prefs)
    }
}

/// Reads `org.gnome.desktop.sound event-sounds` via `gsettings`.
///
/// `None` when gsettings is missing, the schema is not installed, or the
/// output is not a boolean. Blocking (spawns a process): call off the UI thread.
fn gsettings_event_sounds() -> Option<bool> {
    let out = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.sound", "event-sounds"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_bool(std::str::from_utf8(&out.stdout).ok()?)
}

fn parse_bool(text: &str) -> Option<bool> {
    match text.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Finds `key` in `[group]` of a KDE-style ini file and parses it as a boolean.
pub(crate) fn ini_bool(text: &str, group: &str, key: &str) -> Option<bool> {
    let mut in_group = false;
    let mut found = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_group = name == group;
        } else if in_group
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == key
        {
            // Later assignments win, as in KConfig.
            found = parse_flag(v.trim());
        }
    }
    found
}

fn config_home() -> Option<PathBuf> {
    match std::env::var_os("XDG_CONFIG_HOME") {
        Some(p) if !p.is_empty() && Path::new(&p).is_absolute() => Some(PathBuf::from(p)),
        _ => std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(|h| PathBuf::from(h).join(".config")),
    }
}

/// KDE's "system sounds" switch: `[Sounds] Enable=` in `kdeglobals` or `plasmanotifyrc`.
fn kde_event_sounds(config_dir: &Path) -> Option<bool> {
    ["kdeglobals", "plasmanotifyrc"]
        .iter()
        .filter_map(|name| std::fs::read_to_string(config_dir.join(name)).ok())
        .filter_map(|text| ini_bool(&text, "Sounds", "Enable"))
        .reduce(|a, b| a && b)
}

/// Combines the desktop sources: `false` if any known source says event
/// sounds are off, `true` otherwise (including when nothing is known).
pub(crate) fn combine(sources: &[Option<bool>]) -> bool {
    sources.iter().all(|s| *s != Some(false))
}

/// Whether the desktop currently allows event sounds. Blocking (spawns
/// `gsettings`, reads small files); call off the UI thread.
pub(crate) fn system_event_sounds_enabled() -> bool {
    let kde = config_home().and_then(|dir| kde_event_sounds(&dir));
    combine(&[gsettings_event_sounds(), kde])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gsettings_output() {
        assert_eq!(parse_bool("true\n"), Some(true));
        assert_eq!(parse_bool("false\n"), Some(false));
        assert_eq!(parse_bool("No such schema"), None);
        assert_eq!(parse_bool(""), None);
    }

    #[test]
    fn prefs_defaults_and_full_parse() {
        assert_eq!("".parse::<SoundPrefs>().unwrap(), SoundPrefs::default());
        let p: SoundPrefs = "# sounds\n[sound]\nenabled = false\nvolume = 0.25 ; quiet\nfollow_system = no\nfuture_key = 3\n"
            .parse()
            .unwrap();
        assert_eq!(p, SoundPrefs { enabled: false, volume: 0.25, follow_system: false });
    }

    #[test]
    fn prefs_quotes_percent_and_clamping() {
        let p: SoundPrefs = "volume = \"50%\"\nENABLED = On".parse().unwrap();
        assert_eq!(p.volume, 0.5);
        assert!(p.enabled);
        assert_eq!("volume = 7".parse::<SoundPrefs>().unwrap().volume, 1.0);
        assert_eq!("volume = -1".parse::<SoundPrefs>().unwrap().volume, 0.0);
    }

    #[test]
    fn prefs_errors_carry_line_numbers() {
        let e = "enabled = true\nvolume = loud".parse::<SoundPrefs>().unwrap_err();
        assert_eq!(e.line, 2);
        assert!("enabled = maybe".parse::<SoundPrefs>().is_err());
        assert!("volume = NaN".parse::<SoundPrefs>().is_err());
        assert!("garbage".parse::<SoundPrefs>().is_err());
    }

    #[test]
    fn prefs_round_trip() {
        let p = SoundPrefs { enabled: false, volume: 0.3, follow_system: false };
        assert_eq!(p.to_config_string().parse::<SoundPrefs>().unwrap(), p);
    }

    #[test]
    fn gain_taper_and_disable() {
        let mut p = SoundPrefs::default();
        assert_eq!(p.gain(), 1.0);
        p.volume = 0.5;
        assert_eq!(p.gain(), 0.25);
        p.volume = f32::NAN;
        assert_eq!(p.gain(), 0.0);
        p.volume = 1.0;
        p.enabled = false;
        assert_eq!(p.gain(), 0.0);
    }

    #[test]
    fn kde_ini_parsing() {
        let text = "[General]\nEnable=false\n[Sounds]\nTheme=ocean\nEnable=false\n";
        assert_eq!(ini_bool(text, "Sounds", "Enable"), Some(false));
        assert_eq!(ini_bool(text, "Sounds", "Missing"), None);
        assert_eq!(ini_bool("[Sounds]\nEnable=true\n", "Sounds", "Enable"), Some(true));
        assert_eq!(ini_bool("[Other]\nEnable=false\n", "Sounds", "Enable"), None);
    }

    #[test]
    fn any_source_off_disables() {
        assert!(combine(&[]));
        assert!(combine(&[None, None]));
        assert!(combine(&[Some(true), None]));
        assert!(!combine(&[Some(true), Some(false)]));
        assert!(!combine(&[None, Some(false)]));
    }
}
