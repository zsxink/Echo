//! Opaque batch notifications for committed LAN resource publications.
//!
//! The callback is injected at the Tauri composition boundary so Core and the
//! provisioner never depend on Tauri or on a concrete event payload.

use std::sync::Arc;

use echo_core::domain::ids::LibraryRootId;

pub(crate) type PublicationNotification =
    Arc<dyn Fn(LibraryRootId, String) + Send + Sync + 'static>;

pub(crate) fn sync_batch_notification(
    root: LibraryRootId,
    batch_id: String,
) -> crate::commands::LibraryInvalidated {
    crate::commands::LibraryInvalidated {
        reason: "sync-resource-publication",
        song: None,
        library_root_id: Some(root),
        batch_id: Some(batch_id),
    }
}
