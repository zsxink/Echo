//! Application-layer ports, grouped by the capability each adapter provides.
//!
//! This module is the stable public entry point. Splitting the declarations
//! below deliberately does not change `application::ports::*` imports for
//! callers or adapters.

#![allow(clippy::missing_errors_doc)]

mod artist_cover_edit;
mod durability;
pub(crate) mod filesystem;
mod filesystem_capabilities;
mod library_history;
mod library_projection;
mod library_projection_verified;
mod library_sync_recovery;
mod local_library_edit;
mod maintenance;
mod media;
pub mod object_store;
mod playback_edit;
mod playlist_cover_edit;
mod remote_resources;
mod repository;
mod resource_retention;
mod state;
mod sync;
mod sync_conflicts;
mod sync_recovery;
mod system;
mod transaction;

pub use artist_cover_edit::*;
pub use durability::*;
pub use filesystem::{
    FileMeta, ImportSource, ImportSourceInfo, ImportSourceReader, SidecarInfo, StagedCopy,
    StagedResource,
};
pub use filesystem_capabilities::*;
pub use library_history::*;
pub use library_projection::*;
pub use library_projection_verified::*;
pub use library_sync_recovery::*;
pub use local_library_edit::*;
pub use maintenance::*;
pub use media::*;
pub use playback_edit::*;
pub use playlist_cover_edit::*;
pub use remote_resources::*;
pub use repository::*;
pub use resource_retention::*;
pub use state::*;
pub use sync::*;
pub use sync_conflicts::*;
pub use sync_recovery::*;
pub use system::*;
pub use transaction::*;

/// Root-wide rescan sentinel path for [`FileEventKind::RescanNeeded`] events
/// that have no single triggering file (queue overflow, root replacement).
pub const RESCAN_SENTINEL: &str = ".echo-rescan";
