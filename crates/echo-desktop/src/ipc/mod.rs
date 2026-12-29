//! Tauri command/event DTO mapping (task 7.2).
//!
//! Defines serde camelCase DTOs and [`IpcErrorDto`] for the Tauri boundary and
//! generates read-only TypeScript types. Core domain types are mapped here;
//! domain entities never derive Tauri/TypeScript traits directly.
//!
//! `unsafe` is confined to the `player` subtree (see crate README); this module
//! forbids it.
#![forbid(unsafe_code)]

pub mod dto;
pub mod effects;
pub mod error;
pub mod events;
pub mod generate;
pub mod library_durability;
pub mod library_recovery;
pub mod maintenance_diagnostics;
pub mod normalization;
pub mod object_store_sync;
pub mod playback_retry;
pub mod sync;

pub use dto::*;
pub use error::IpcErrorDto;
pub use events::*;
pub use generate::generated_typescript;
