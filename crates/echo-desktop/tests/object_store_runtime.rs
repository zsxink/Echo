//! Desktop object-store runtime assembly (task 5.1): event-triggered
//! single-flight rounds, secure-store references, bounded stop/unbind and
//! late-callback isolation over a real local directory and SQLite database.

#[path = "object_store_runtime/support.rs"]
mod support;

#[path = "object_store_runtime/scenarios.rs"]
mod scenarios;

#[path = "object_store_runtime/recovery.rs"]
mod recovery;

#[path = "object_store_runtime/isolation.rs"]
mod isolation;

#[path = "object_store_runtime/security.rs"]
mod security;

#[path = "object_store_runtime/service.rs"]
mod service;
