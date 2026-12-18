//! One-shot file operations with user authentication. Only the helper runs with privileges.
//! Use [`run`] for the asynchronous client and [`RunHandle::cancel`] to request cancellation.

mod client;
pub mod protocol;
pub mod server;
mod validate;

pub use client::*;
pub use protocol::{ErrorCode, ErrorInfo, Op, Progress, Request};
