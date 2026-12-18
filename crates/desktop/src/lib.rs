//! Desktop integration for MacSuite Finder: applications and default handlers, the icon theme,
//! thumbnails, recently used files and volumes.
//!
//! See `README.md` in this crate for an overview of the public API and of which calls perform
//! blocking I/O.

pub mod apps;
pub mod error;
pub mod icons;
pub mod keyfile;
pub mod process;
pub mod recents;
pub mod secrets;
#[cfg(test)]
mod secrets_mock_tests;
pub mod servers;
pub mod thumbs;
pub mod uri;
pub mod volumes;
pub mod xdg;

pub use error::{BusyProcess, Error, ErrorKind, Result};
