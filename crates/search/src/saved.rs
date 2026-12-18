//! Saved searches ("smart folders"): query + scope + options stored as TOML files in
//! `$XDG_DATA_HOME/macsuite-finder/Saved Searches/<name>.savedsearch`.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::grep::GrepQuery;
use crate::query::{Query, QueryOptions, Scope};

const EXT: &str = "savedsearch";
const VERSION: u32 = 1;

/// A saved search.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedSearch {
    pub version: u32,
    pub name: String,
    /// Query text in the search syntax.
    pub query: String,
    #[serde(default)]
    pub scope: Scope,
    #[serde(default)]
    pub options: QueryOptions,
    /// Optional full-text condition: files must also contain this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<GrepQuery>,
    /// Unix seconds.
    #[serde(default)]
    pub created: i64,
}

impl SavedSearch {
    pub fn new(
        name: impl Into<String>,
        query: impl Into<String>,
        scope: Scope,
        options: QueryOptions,
    ) -> SavedSearch {
        SavedSearch {
            version: VERSION,
            name: name.into(),
            query: query.into(),
            scope,
            options,
            content: None,
            created: crate::sys::now(),
        }
    }

    /// Parses the stored query (relative dates are evaluated now).
    pub fn to_query(&self) -> Query {
        Query::parse(&self.query, self.options.clone())
    }
}

/// Errors from saved-search storage, with Finder-style messages.
#[derive(Debug)]
pub enum SavedError {
    InvalidName(String),
    AlreadyExists(String),
    NotFound(String),
    Io(io::Error),
    Format(String),
}

impl std::fmt::Display for SavedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SavedError::InvalidName(n) => {
                write!(f, "The name “{n}” can’t be used for a saved search.")
            }
            SavedError::AlreadyExists(n) => write!(f, "A saved search named “{n}” already exists."),
            SavedError::NotFound(n) => write!(f, "The saved search “{n}” couldn’t be found."),
            SavedError::Io(e) => write!(f, "The saved search couldn’t be accessed: {e}"),
            SavedError::Format(e) => write!(
                f,
                "The saved search couldn’t be read because it isn’t in the correct format ({e})."
            ),
        }
    }
}

impl std::error::Error for SavedError {}

/// A directory of saved searches.
#[derive(Clone, Debug)]
pub struct SavedSearches {
    dir: PathBuf,
}

/// File-name form of a search name: `/` becomes `:` (as Finder does), control characters are
/// dropped.
fn file_stem(name: &str) -> Result<String, SavedError> {
    let s: String = name
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if c == '/' { ':' } else { c })
        .collect();
    if s.is_empty() || s == "." || s == ".." || s.starts_with('.') || s.len() > 200 {
        return Err(SavedError::InvalidName(name.to_string()));
    }
    Ok(s)
}

impl SavedSearches {
    pub fn new(dir: impl Into<PathBuf>) -> SavedSearches {
        SavedSearches { dir: dir.into() }
    }

    /// The configured location.
    pub fn from_config(cfg: &crate::config::Config) -> SavedSearches {
        SavedSearches::new(cfg.storage.saved_searches_dir())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path_for(&self, name: &str) -> Result<PathBuf, SavedError> {
        Ok(self.dir.join(format!("{}.{EXT}", file_stem(name)?)))
    }

    /// Saves `s`. Refuses to replace an existing search unless `replace` is set.
    pub fn save(&self, s: &SavedSearch, replace: bool) -> Result<PathBuf, SavedError> {
        let path = self.path_for(&s.name)?;
        if !replace && path.exists() {
            return Err(SavedError::AlreadyExists(s.name.clone()));
        }
        let text = toml::to_string_pretty(s).map_err(|e| SavedError::Format(e.to_string()))?;
        crate::paths::write_atomic(&path, text.as_bytes()).map_err(SavedError::Io)?;
        Ok(path)
    }

    pub fn load(&self, name: &str) -> Result<SavedSearch, SavedError> {
        let path = self.path_for(name)?;
        Self::load_path(&path).map_err(|e| match e {
            SavedError::Io(io) if io.kind() == io::ErrorKind::NotFound => {
                SavedError::NotFound(name.to_string())
            }
            e => e,
        })
    }

    /// Loads a `.savedsearch` file from anywhere.
    pub fn load_path(path: &Path) -> Result<SavedSearch, SavedError> {
        let text = std::fs::read_to_string(path).map_err(SavedError::Io)?;
        let s: SavedSearch =
            toml::from_str(&text).map_err(|e| SavedError::Format(e.to_string()))?;
        if s.version > VERSION {
            return Err(SavedError::Format(format!(
                "version {} is newer than supported",
                s.version
            )));
        }
        Ok(s)
    }

    /// All saved searches, sorted by name. Unreadable files are skipped.
    pub fn list(&self) -> Vec<SavedSearch> {
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut v: Vec<SavedSearch> = rd
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().map(|e| e == EXT).unwrap_or(false))
            .filter_map(|p| Self::load_path(&p).ok())
            .collect();
        v.sort_by_key(|s| s.name.to_lowercase());
        v
    }

    pub fn delete(&self, name: &str) -> Result<(), SavedError> {
        let path = self.path_for(name)?;
        std::fs::remove_file(&path).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                SavedError::NotFound(name.to_string())
            } else {
                SavedError::Io(e)
            }
        })
    }

    /// Renames a saved search (refuses to overwrite another one).
    pub fn rename(&self, old: &str, new: &str) -> Result<PathBuf, SavedError> {
        let mut s = self.load(old)?;
        let to = self.path_for(new)?;
        if to.exists() && to != self.path_for(old)? {
            return Err(SavedError::AlreadyExists(new.to_string()));
        }
        s.name = new.to_string();
        let path = self.save(&s, true)?;
        let from = self.path_for(old)?;
        if from != path {
            let _ = std::fs::remove_file(from);
        }
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::{MatchMode, SortOrder};

    #[test]
    fn round_trip_list_delete() {
        let t = tempfile::tempdir().unwrap();
        let store = SavedSearches::new(t.path().join("Saved Searches"));
        let mut s = SavedSearch::new(
            "Recent PDFs / 2024",
            "kind:pdf modified:7d",
            Scope::Folders(vec!["/srv/docs".into()]),
            QueryOptions {
                mode: MatchMode::Fuzzy,
                sort: SortOrder::Modified,
                ..Default::default()
            },
        );
        s.content = Some(GrepQuery::literal("invoice"));
        let p = store.save(&s, false).unwrap();
        assert!(p.ends_with("Recent PDFs : 2024.savedsearch"));
        assert!(matches!(
            store.save(&s, false),
            Err(SavedError::AlreadyExists(_))
        ));
        let back = store.load("Recent PDFs / 2024").unwrap();
        assert_eq!(back, s);
        assert!(!back.to_query().is_empty());
        store
            .save(
                &SavedSearch::new("all", "", Scope::Everywhere, QueryOptions::default()),
                false,
            )
            .unwrap();
        let names: Vec<String> = store.list().into_iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            vec!["all".to_string(), "Recent PDFs / 2024".to_string()]
        );
        store.rename("all", "Everything").unwrap();
        assert!(matches!(store.load("all"), Err(SavedError::NotFound(_))));
        assert_eq!(store.load("Everything").unwrap().scope, Scope::Everywhere);
        store.delete("Everything").unwrap();
        assert!(matches!(
            store.delete("Everything"),
            Err(SavedError::NotFound(_))
        ));
        assert!(matches!(
            store.path_for(".."),
            Err(SavedError::InvalidName(_))
        ));
    }
}
