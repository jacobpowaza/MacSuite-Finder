//! Software Update engine for MacSuite Finder. See the crate README.

pub mod b64;
pub mod channel;
pub mod config;
pub mod download;
pub mod engine;
pub mod error;
pub mod fsutil;
pub mod http;
pub mod install;
pub mod journal;
#[cfg(any(test, feature = "mock"))]
pub mod mock;
pub mod notes;
pub mod policy;
pub mod release;
pub mod state;
pub mod verify;
pub mod version;

pub use channel::{Channel, Instructions};
pub use download::{Phase, Progress, Verified};
pub use engine::{Action, Checked, Dirs, Offer, Updater};
pub use error::{Error, ErrorKind, Result};
pub use install::{InstallReport, Recovered};
pub use release::Release;
pub use state::State;
pub use version::Version;
