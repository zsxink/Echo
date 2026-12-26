//! Offline desktop checks for shared song identities over one local audio file.
//!
//! Uses the real desktop composition root (SQLite, durable directory, cover
//! cache, resolver and `AppServices`) with a local shared-catalog stand-in; no
//! external object store is required.

#[path = "object_store_offline/store.rs"]
mod store;

#[path = "object_store_offline/support.rs"]
mod support;

#[path = "object_store_offline/scenarios.rs"]
mod scenarios;

#[path = "object_store_offline/sync_support.rs"]
mod sync_support;

#[path = "object_store_offline/playback.rs"]
mod playback;

#[path = "object_store_offline/offline_sync.rs"]
mod offline_sync;

#[path = "object_store_offline/legacy.rs"]
mod legacy;

#[path = "object_store_runtime/support.rs"]
mod runtime_support;
