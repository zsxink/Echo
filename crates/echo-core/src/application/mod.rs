//! Application layer: use cases, ports and transaction orchestration.
//!
//! Depends on [`crate::domain`]; never contains view logic or concrete
//! infrastructure implementations.
//!
//! Use cases (phase 4/5):
//!
//! - [`scan`] — the generation-driven scan pipeline (`StartScan`/`CancelScan`),
//!   including the size/mtime fast-skip, BLAKE3 hashing, batched reconcile
//!   and progress persistence.
//! - [`relink`] — the pure identity-resolution rules (path/hash/music-key).
//! - [`root_switch`] — the active-root candidate barrier
//!   (`PrepareLibraryCandidate`/`ActivateLibrary`).
//! - [`watch`] — file-event reconciliation (`WatchCoordinator`).
//! - [`import`] — per-input multi-select import planning (`PlanImport`,
//!   reserved OperationId/SongId, isolated per-input results).
//! - [`recover`] — import crash recovery (`RecoverOperations`, the
//!   three-location existence/hash matrix; tasks 5.5 / 5.10).
//! - [`boot`] — the one pre-ready startup step (`BootRecovery`): recover the
//!   active root under a per-root scan exclusion and surface the readiness
//!   gate the runtime consults before starting the watcher/player (task 5.10).
//! - [`favorite`] — the favorite toggle with an authoritative committed
//!   snapshot (`SetFavorite`, task 6.3).
//! - [`detail`] — the read-only song detail DTO (`GetSongDetail`, task 6.4).

pub mod artist_cover;
mod artwork;
pub use artwork::SUPPORTED_COVER_MIMES;
// Download staging verifies image originals with the same header-only rules as
// cover import. Expose only that validator, not the whole artwork module.
pub(crate) use artwork::validate as validate_cover;
pub mod boot;
pub mod catalog;
pub mod continuation;
pub mod delete;
pub mod detail;
pub mod favorite;
pub mod import;
pub mod library_commit;
pub mod library_projection_worker;
pub mod library_recovery;
pub mod local_activity;
pub mod maintenance;
pub mod object_store;
pub mod overlay;
pub mod playback_context;
pub mod playback_recording;
pub mod playlist;
pub mod portable;
pub mod portable_materialize;
pub mod ports;
pub mod read_accounting;
pub mod recover;
pub mod relink;
pub mod remote_resources;
pub mod restore;
pub mod root_switch;
pub mod scan;
mod scan_resources;
pub mod sync;
pub mod trash;
pub mod watch;

/// First-class test support for the application ports ([`ports`]). Compiled
/// only under `cargo test` or the `testkit` feature so no fake leaks into a
/// production build.
#[cfg(any(test, feature = "testkit"))]
#[path = "testing/mod.rs"]
pub mod testkit;

/// Backwards-compatible name for [`testkit`]. New code should import test
/// doubles from `application::testkit`; keeping this alias avoids a source
/// compatibility break for existing desktop and Core tests.
#[cfg(any(test, feature = "testkit"))]
pub use testkit as testing;

pub mod remote_delete;
