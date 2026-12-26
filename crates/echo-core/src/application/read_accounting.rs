//! Per-stage local read accounting for transfer, verification and scan work.
//!
//! Counters are intentionally process-local and separate from byte budgets:
//! transfer validation, directory final verification, recovery rereads,
//! watcher/projection reads, scan hashing and upload phases must be compared
//! independently. A zero assertion is only meaningful when the same stage can
//! be shown non-zero on the affected path.

use std::sync::atomic::{AtomicU64, Ordering};

/// The local work phase a read belongs to.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ReadStage {
    TransferValidation,
    DirectoryFinal,
    RecoveryReread,
    WatchProjection,
    ScanHash,
    EvidenceInvalidation,
    UploadSend,
    UploadRetry,
    UploadResumePrefix,
    UploadSourceChanged,
    UploadRemoteVerify,
}

impl ReadStage {
    pub const COUNT: usize = 11;

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TransferValidation => "transfer_validation",
            Self::DirectoryFinal => "directory_final",
            Self::RecoveryReread => "recovery_reread",
            Self::WatchProjection => "watch_projection",
            Self::ScanHash => "scan_hash",
            Self::EvidenceInvalidation => "evidence_invalidation",
            Self::UploadSend => "upload_send",
            Self::UploadRetry => "upload_retry",
            Self::UploadResumePrefix => "upload_resume_prefix",
            Self::UploadSourceChanged => "upload_source_changed",
            Self::UploadRemoteVerify => "upload_remote_verify",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// Thread-safe byte counters keyed by [`ReadStage`].
#[derive(Debug)]
pub struct ReadAccounting {
    bytes: [AtomicU64; ReadStage::COUNT],
}

impl Default for ReadAccounting {
    fn default() -> Self {
        Self {
            bytes: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }
}

impl ReadAccounting {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&self, stage: ReadStage, bytes: u64) {
        if bytes > 0 {
            self.bytes[stage.index()].fetch_add(bytes, Ordering::Relaxed);
        }
    }

    #[must_use]
    pub fn bytes(&self, stage: ReadStage) -> u64 {
        self.bytes[stage.index()].load(Ordering::Relaxed)
    }

    /// Total bytes recorded for local audio/body processing, excluding
    /// remote-body verification.
    #[must_use]
    pub fn local_total(&self) -> u64 {
        ReadStage::ALL
            .into_iter()
            .filter(|stage| *stage != ReadStage::UploadRemoteVerify)
            .map(|stage| self.bytes(stage))
            .sum()
    }

    pub fn reset(&self) {
        for counter in &self.bytes {
            counter.store(0, Ordering::Relaxed);
        }
    }
}

impl ReadStage {
    pub const ALL: [Self; Self::COUNT] = [
        Self::TransferValidation,
        Self::DirectoryFinal,
        Self::RecoveryReread,
        Self::WatchProjection,
        Self::ScanHash,
        Self::EvidenceInvalidation,
        Self::UploadSend,
        Self::UploadRetry,
        Self::UploadResumePrefix,
        Self::UploadSourceChanged,
        Self::UploadRemoteVerify,
    ];
}
