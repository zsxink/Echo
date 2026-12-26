//! Test-only measurement primitives: heap peak accounting, per-stage local
//! read counters and elapsed time. Nothing here records credentials or URLs.
use echo_core::application::read_accounting::{ReadAccounting, ReadStage};
use echo_object_store::UploadPolicy;
use std::time::Duration;

pub const MIB: usize = 1024 * 1024;
pub const BUDGET_BYTES: usize = 32 * MIB;

#[allow(unsafe_code)]
mod allocator {
    // Safety: the wrapper only forwards to `System`; allocation sizes come
    // from the allocator contract and atomics track live bytes without
    // touching the returned memory.
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub struct CountingAllocator;

    static CURRENT: AtomicUsize = AtomicUsize::new(0);
    static PEAK: AtomicUsize = AtomicUsize::new(0);

    fn allocated(size: usize) {
        let current = CURRENT
            .fetch_add(size, Ordering::Relaxed)
            .saturating_add(size);
        let _ = PEAK.fetch_max(current, Ordering::Relaxed);
    }

    fn released(size: usize) {
        let _ = CURRENT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            Some(current.saturating_sub(size))
        });
    }

    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let pointer = System.alloc(layout);
            if !pointer.is_null() {
                allocated(layout.size());
            }
            pointer
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            let pointer = System.alloc_zeroed(layout);
            if !pointer.is_null() {
                allocated(layout.size());
            }
            pointer
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            System.dealloc(pointer, layout);
            released(layout.size());
        }

        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            let replacement = System.realloc(pointer, layout, new_size);
            if !replacement.is_null() {
                released(layout.size());
                allocated(new_size);
            }
            replacement
        }
    }

    pub fn current() -> usize {
        CURRENT.load(Ordering::Relaxed)
    }

    pub fn peak() -> usize {
        PEAK.load(Ordering::Relaxed)
    }

    pub fn reset_peak() -> usize {
        let baseline = current();
        PEAK.store(baseline, Ordering::Relaxed);
        baseline
    }
}

pub use allocator::CountingAllocator;

/// Start a measurement interval and return the live heap baseline.
pub fn reset_peak() -> usize {
    allocator::reset_peak()
}

/// Peak heap allocation since the last reset, relative to its baseline.
pub fn peak_delta(baseline: usize) -> usize {
    allocator::peak().saturating_sub(baseline)
}

pub fn absolute_peak() -> usize {
    allocator::peak()
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ReadCounts {
    pub send: u64,
    pub retry: u64,
    pub resume_prefix: u64,
    pub source_changed: u64,
    pub remote_verify: u64,
}

impl ReadCounts {
    pub fn snapshot(accounting: &ReadAccounting) -> Self {
        Self {
            send: accounting.bytes(ReadStage::UploadSend),
            retry: accounting.bytes(ReadStage::UploadRetry),
            resume_prefix: accounting.bytes(ReadStage::UploadResumePrefix),
            source_changed: accounting.bytes(ReadStage::UploadSourceChanged),
            remote_verify: accounting.bytes(ReadStage::UploadRemoteVerify),
        }
    }

    pub const fn delta(self, earlier: Self) -> Self {
        Self {
            send: self.send.saturating_sub(earlier.send),
            retry: self.retry.saturating_sub(earlier.retry),
            resume_prefix: self.resume_prefix.saturating_sub(earlier.resume_prefix),
            source_changed: self.source_changed.saturating_sub(earlier.source_changed),
            remote_verify: self.remote_verify.saturating_sub(earlier.remote_verify),
        }
    }

    pub const fn add(&mut self, other: Self) {
        self.send = self.send.saturating_add(other.send);
        self.retry = self.retry.saturating_add(other.retry);
        self.resume_prefix = self.resume_prefix.saturating_add(other.resume_prefix);
        self.source_changed = self.source_changed.saturating_add(other.source_changed);
        self.remote_verify = self.remote_verify.saturating_add(other.remote_verify);
    }

    pub const fn local_source(self) -> u64 {
        self.send
            .saturating_add(self.retry)
            .saturating_add(self.resume_prefix)
            .saturating_add(self.source_changed)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Strategy {
    SinglePut,
    Multipart { part_size: usize, parts: usize },
}

impl Strategy {
    /// BLAKE3 input bytes implied by the code path: single PUT hashes the
    /// fixed body once; multipart hashes every read part for both the full
    /// digest and the per-part receipt digest. Remote verification hashes
    /// the downloaded body once.
    pub const fn blake3_input_bytes(self, reads: ReadCounts) -> u64 {
        let local = reads.local_source();
        match self {
            Self::SinglePut => local.saturating_add(reads.remote_verify),
            Self::Multipart { .. } => local.saturating_mul(2).saturating_add(reads.remote_verify),
        }
    }
}

#[derive(Clone, Debug)]
pub struct TrialRow {
    pub case: String,
    pub file_len: u64,
    pub policy: UploadPolicy,
    pub strategy: Strategy,
    pub requests: u64,
    pub network_body_bytes: u64,
    pub retransmit_bytes: u64,
    pub reads: ReadCounts,
    pub elapsed: Duration,
    pub peak_heap_delta: usize,
    pub peak_heap_absolute: usize,
    pub readback_verified: bool,
    pub outcome: String,
}

impl TrialRow {
    pub const fn blake3_input_bytes(&self) -> u64 {
        self.strategy.blake3_input_bytes(self.reads)
    }

    pub fn peak_mib(&self) -> f64 {
        bytes_to_mib(self.peak_heap_delta)
    }
}

#[allow(clippy::cast_precision_loss)]
pub fn bytes_to_mib(bytes: usize) -> f64 {
    bytes as f64 / MIB as f64
}

#[allow(clippy::cast_precision_loss)]
pub fn u64_to_mib(bytes: u64) -> f64 {
    bytes as f64 / MIB as f64
}

pub fn print_header() {
    println!(
        "case | file_MiB | threshold_MiB | part_MiB | strategy | parts | requests | network_sent_MiB | retransmit_MiB | local_read_MiB | blake3_MiB | elapsed_ms | peak_heap_MiB | peak_heap_abs_MiB | readback | outcome"
    );
}

pub fn print_row(row: &TrialRow) {
    let (strategy, parts, part_size) = match row.strategy {
        Strategy::SinglePut => ("single-put", 0, 0),
        Strategy::Multipart { part_size, parts } => ("multipart", parts, part_size),
    };
    println!(
        "{} | {:.2} | {:.1} | {:.1} | {} | {} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {} | {:.2} | {:.2} | {} | {}",
        row.case,
        u64_to_mib(row.file_len),
        u64_to_mib(row.policy.single_put_limit),
        u64_to_mib(u64::try_from(part_size).unwrap_or(u64::MAX)),
        strategy,
        parts,
        row.requests,
        u64_to_mib(row.network_body_bytes),
        u64_to_mib(row.retransmit_bytes),
        u64_to_mib(row.reads.local_source()),
        u64_to_mib(row.blake3_input_bytes()),
        row.elapsed.as_millis(),
        row.peak_mib(),
        bytes_to_mib(row.peak_heap_absolute),
        row.readback_verified,
        row.outcome
    );
}
