//! Production Core-backed object-store backend integration tests (task 5.2).
//!
//! Command-domain coverage lives in submodules; the shared real-Core harness
//! is in `support`, and `context` builds the common sync context.

#[path = "object_store_runtime/support.rs"]
mod runtime_support;

#[path = "object_store_backend/support.rs"]
mod support;

#[path = "object_store_backend/capabilities_errors.rs"]
mod capabilities_errors;

#[path = "object_store_backend/deletion_prior.rs"]
mod deletion_prior;

#[path = "object_store_backend/identity_playlist.rs"]
mod identity_playlist;

#[path = "object_store_backend/initial.rs"]
mod initial;

#[path = "object_store_backend/preview.rs"]
mod preview;

#[path = "object_store_backend/repair_inventory.rs"]
mod repair_inventory;

use echo_desktop::runtime::object_store::{ObjectStoreSyncContext, ObjectStoreVault};

const fn context<'a>(
    fixture: &'a runtime_support::RuntimeFixture,
    vault: &'a ObjectStoreVault,
) -> ObjectStoreSyncContext<'a> {
    ObjectStoreSyncContext {
        root: fixture.root,
        config: &fixture.config,
        vault,
    }
}
