//! Recovery-only access to a consistent, typed historical projection.

use crate::domain::ids::LibraryRootId;
use crate::domain::library::PortableRecordEnvelope;
use crate::error::Error;

/// The state of the strict byte audit that startup defers past the first
/// screen.
///
/// Strict recovery stays the only boundary that audits already-materialized
/// bytes. Startup advances the read model incrementally so the first screen is
/// usable, then runs that audit in the background; this outcome is how
/// diagnostics report it without re-running the audit.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum StrictAuditOutcome {
    /// No background audit was scheduled for this root.
    #[default]
    NotScheduled,
    /// The audit is queued or running.
    Pending,
    /// Every already-materialized byte was verified against the directory.
    Passed,
    /// The audit rejected the directory evidence. The code is the adapter's
    /// stable error code — never a path, digest or record payload.
    Failed(String),
}

/// SQLite is evidence during legacy rescue and a replaceable read model after
/// rescue. The adapter keeps physical backups outside the portable library.
pub trait LibraryHistoryPort: super::LibraryProjectionPort {
    /// Capture only this root's portable facts, preserving original identities.
    fn capture_library_history(
        &self,
        root: LibraryRootId,
    ) -> Result<Vec<PortableRecordEnvelope>, Error>;

    /// Whether this adapter can run the strict byte audit off the startup
    /// thread. Adapters that cannot must be audited synchronously, so the
    /// caller keeps the pre-ready strict pass.
    fn defers_strict_audit(&self) -> bool {
        false
    }

    /// Run the strict byte audit in this adapter's own write order, so a
    /// deferred audit can never invert the writer/directory lock order against
    /// an interactive edit.
    ///
    /// # Errors
    /// Reports unreadable directory evidence or a failed local projection.
    fn strict_audit(&self, _root: LibraryRootId) -> Result<(), Error> {
        Err(Error::unavailable(
            "library audit",
            "this adapter cannot audit off the startup thread",
        ))
    }

    /// Record a background strict-audit outcome for later diagnostics.
    fn record_strict_audit(&self, _root: LibraryRootId, _outcome: StrictAuditOutcome) {}

    /// The last recorded background strict-audit outcome for `root`.
    fn strict_audit_outcome(&self, _root: LibraryRootId) -> StrictAuditOutcome {
        StrictAuditOutcome::NotScheduled
    }
}
