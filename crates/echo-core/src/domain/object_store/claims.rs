//! Claim protocol rules shared by Core coordination and adapters. Transport
//! details stay outside this module.
use std::time::Duration;

use uuid::Uuid;

use super::{
    blob_key, check, Claim, ClaimState, Digest, Document, Head, Mode, ProtocolError, Resource,
    Result, FORMAT_VERSION,
};

pub const DEFAULT_CLAIM_TTL_SECONDS: u32 = 90;
pub const DEFAULT_RENEW_INTERVAL_SECONDS: u64 = 30;
pub const DEFAULT_TAKEOVER_MARGIN_SECONDS: u64 = 10;
pub const DEFAULT_WAIT_BACKOFF_SECONDS: u64 = 5;

/// Which publication stage governs a root. Only `Shared` coordinates claims.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClaimStage {
    ExclusiveInitial,
    Shared,
    Maintenance,
}

/// Exclusive first publication never reads or writes `claims/`; maintenance
/// repair uses its own exclusive path.
#[must_use]
pub const fn claim_stage(head: &Head) -> ClaimStage {
    match head.mode {
        Mode::Maintenance => ClaimStage::Maintenance,
        Mode::Initializing => ClaimStage::ExclusiveInitial,
        Mode::Normal => {
            if head.initial_publish.complete {
                ClaimStage::Shared
            } else {
                ClaimStage::ExclusiveInitial
            }
        }
    }
}

/// Local transfer tasks merge by library, resource space and full digest.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct TransferKey {
    pub library_id: Uuid,
    pub resource_space_id: Uuid,
    pub digest: Digest,
}

impl TransferKey {
    #[must_use]
    pub const fn new(library_id: Uuid, resource_space_id: Uuid, digest: Digest) -> Self {
        Self {
            library_id,
            resource_space_id,
            digest,
        }
    }
}

impl Claim {
    /// Whether this record describes the exact resource and key being handled.
    #[must_use]
    pub fn matches_resource(&self, library_id: Uuid, resource: &Resource) -> bool {
        self.library_id == library_id
            && self.resource_space_id == resource.resource_space_id
            && self.digest == resource.digest
            && self.byte_len == resource.byte_len
    }

    #[must_use]
    pub fn owned_by(&self, writer_id: Uuid, attempt_id: Uuid) -> bool {
        self.writer_id == writer_id && self.attempt_id == attempt_id
    }

    /// File `ETag` recorded by a completion state for this claim's key.
    #[must_use]
    pub fn completion_etag(&self) -> Option<&str> {
        match &self.state {
            ClaimState::Complete { key, etag }
                if *key == blob_key(self.resource_space_id, self.digest) =>
            {
                Some(etag)
            }
            _ => None,
        }
    }
}

fn checked(claim: Claim) -> Result<Claim> {
    claim.validate()?;
    Ok(claim)
}

/// Start a new attempt with sequence 1.
///
/// # Errors
/// Rejects nil identities, empty lengths and invalid TTLs.
pub fn new_claim(
    library_id: Uuid,
    resource_space_id: Uuid,
    digest: Digest,
    byte_len: u64,
    writer_id: Uuid,
    attempt_id: Uuid,
    ttl_seconds: u32,
) -> Result<Claim> {
    checked(Claim {
        format_version: FORMAT_VERSION,
        library_id,
        resource_space_id,
        digest,
        byte_len,
        writer_id,
        attempt_id,
        sequence: 1,
        state: ClaimState::Held { ttl_seconds },
    })
}

/// Renew a held claim with a new sequence and fresh TTL.
///
/// # Errors
/// Rejects non-held records, sequence overflow and invalid TTLs.
pub fn renew_claim(claim: &Claim, ttl_seconds: u32) -> Result<Claim> {
    check(
        matches!(claim.state, ClaimState::Held { .. }),
        ProtocolError::Transition,
    )?;
    checked(Claim {
        sequence: claim
            .sequence
            .checked_add(1)
            .ok_or(ProtocolError::Capacity)?,
        state: ClaimState::Held { ttl_seconds },
        ..claim.clone()
    })
}

/// Register the verified final object and release upload qualification.
///
/// # Errors
/// Rejects non-held records, sequence overflow, unsafe keys or invalid `ETags`.
pub fn complete_claim(claim: &Claim, etag: String) -> Result<Claim> {
    check(
        matches!(claim.state, ClaimState::Held { .. }),
        ProtocolError::Transition,
    )?;
    checked(Claim {
        sequence: claim
            .sequence
            .checked_add(1)
            .ok_or(ProtocolError::Capacity)?,
        state: ClaimState::Complete {
            key: blob_key(claim.resource_space_id, claim.digest),
            etag,
        },
        ..claim.clone()
    })
}

/// Conditionally mark this attempt abandoned. Never deletes the record.
///
/// # Errors
/// Rejects non-held records and sequence overflow.
pub fn abandon_claim(claim: &Claim) -> Result<Claim> {
    check(
        matches!(claim.state, ClaimState::Held { .. }),
        ProtocolError::Transition,
    )?;
    checked(Claim {
        sequence: claim
            .sequence
            .checked_add(1)
            .ok_or(ProtocolError::Capacity)?,
        state: ClaimState::Abandoned {},
        ..claim.clone()
    })
}

/// Replace an observed record (expired held, abandoned or invalid completion)
/// with a fresh attempt after the caller verified the replacement condition.
///
/// # Errors
/// Rejects nil writer/attempt IDs, sequence overflow and invalid TTLs.
pub fn successor_attempt(
    observed: &Claim,
    writer_id: Uuid,
    attempt_id: Uuid,
    ttl_seconds: u32,
) -> Result<Claim> {
    checked(Claim {
        writer_id,
        attempt_id,
        sequence: observed
            .sequence
            .checked_add(1)
            .ok_or(ProtocolError::Capacity)?,
        state: ClaimState::Held { ttl_seconds },
        ..observed.clone()
    })
}

/// A waiter may replace a held claim only after observing the exact same token
/// for longer than its TTL plus the local safety margin.
#[must_use]
pub fn takeover_ready(ttl_seconds: u32, unchanged: Duration, margin: Duration) -> bool {
    unchanged > Duration::from_secs(u64::from(ttl_seconds)).saturating_add(margin)
}

/// Suggested bounded delay before another observation when takeover is not due.
#[must_use]
pub fn takeover_remaining(ttl_seconds: u32, unchanged: Duration, margin: Duration) -> Duration {
    Duration::from_secs(u64::from(ttl_seconds))
        .saturating_add(margin)
        .saturating_sub(unchanged)
        .saturating_add(Duration::from_secs(1))
}

#[must_use]
pub fn renew_ready(elapsed: Duration, interval: Duration) -> bool {
    elapsed >= interval
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest() -> Digest {
        Digest::of(b"claim-rules")
    }

    #[test]
    fn transitions_increment_sequence_and_validate_state() {
        let base = new_claim(
            Uuid::from_u128(1),
            Uuid::from_u128(2),
            digest(),
            4,
            Uuid::from_u128(3),
            Uuid::from_u128(4),
            60,
        )
        .unwrap();
        let renewed = renew_claim(&base, 90).unwrap();
        assert_eq!(renewed.sequence, 2);
        let completed = complete_claim(&renewed, "\"etag\"".into()).unwrap();
        assert_eq!(completed.sequence, 3);
        assert_eq!(completed.completion_etag(), Some("\"etag\""));
        assert!(renew_claim(&completed, 90).is_err());
        let abandoned = abandon_claim(&base).unwrap();
        assert_eq!(abandoned.state, ClaimState::Abandoned {});
        let successor =
            successor_attempt(&base, Uuid::from_u128(5), Uuid::from_u128(6), 30).unwrap();
        assert_eq!(successor.sequence, 2);
        assert!(successor.owned_by(Uuid::from_u128(5), Uuid::from_u128(6)));
    }

    #[test]
    fn takeover_requires_strictly_more_than_ttl_and_margin() {
        let ttl = 30;
        let margin = Duration::from_secs(5);
        assert!(!takeover_ready(ttl, Duration::from_secs(35), margin));
        assert!(takeover_ready(ttl, Duration::from_secs(36), margin));
        assert!(takeover_remaining(ttl, Duration::from_secs(10), margin) > Duration::ZERO);
    }

    #[test]
    fn stage_selection_separates_exclusive_initial_and_shared() {
        let initial = Head::initial(Uuid::from_u128(1), Uuid::from_u128(2));
        assert_eq!(claim_stage(&initial), ClaimStage::ExclusiveInitial);
        let mut normal = initial;
        normal.mode = Mode::Normal;
        normal.initial_publish.complete = true;
        assert_eq!(claim_stage(&normal), ClaimStage::Shared);
        let maintenance = normal
            .enter_maintenance(
                Uuid::from_u128(3),
                super::super::MaintenancePurpose::Cleanup,
            )
            .unwrap();
        assert_eq!(claim_stage(&maintenance), ClaimStage::Maintenance);
    }
}
