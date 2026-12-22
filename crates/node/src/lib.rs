//! A Proscenium node: identity, storage, the iroh network stack and its protocols, and the
//! operations a frontend calls (`api`).
//!
//! A frontend implements `host::Frontend`, calls `start` from within a Tokio runtime and
//! passes the returned `AppState` to the functions in `api`. Before the process exits it
//! calls `shutdown`.

mod access;
mod announcement;
pub mod api;
mod audio;
mod call;
mod confirm;
mod conn_limit;
mod constants;
mod device_sync;
mod dm;
pub mod error;
mod framing;
mod gossip;
pub mod host;
mod ingest;
mod media_cleanup;
mod peer;
mod preferences;
mod push;
mod setup;
mod stage;
mod state;
mod storage;
mod sync;
mod tasks;
pub mod types;
mod util;

pub use setup::{set_aside_database, shutdown, start};
pub use state::AppState;
