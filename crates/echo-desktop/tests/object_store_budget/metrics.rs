//! Metrics shared by the object-store budget server and client processes.

use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Rusage {
    pub user_s: f64,
    pub sys_s: f64,
    pub cpu_s: f64,
    pub max_rss_bytes: u64,
    pub voluntary_ctx_switches: u64,
    pub involuntary_ctx_switches: u64,
    pub inblock_ops: u64,
    pub outblock_ops: u64,
    pub minor_page_faults: u64,
    pub major_page_faults: u64,
}

impl Rusage {
    #[must_use]
    pub fn between(before: Self, after: Self) -> Self {
        Self {
            user_s: (after.user_s - before.user_s).max(0.0),
            sys_s: (after.sys_s - before.sys_s).max(0.0),
            cpu_s: (after.cpu_s - before.cpu_s).max(0.0),
            max_rss_bytes: after.max_rss_bytes.max(before.max_rss_bytes),
            voluntary_ctx_switches: after
                .voluntary_ctx_switches
                .saturating_sub(before.voluntary_ctx_switches),
            involuntary_ctx_switches: after
                .involuntary_ctx_switches
                .saturating_sub(before.involuntary_ctx_switches),
            inblock_ops: after.inblock_ops.saturating_sub(before.inblock_ops),
            outblock_ops: after.outblock_ops.saturating_sub(before.outblock_ops),
            minor_page_faults: after
                .minor_page_faults
                .saturating_sub(before.minor_page_faults),
            major_page_faults: after
                .major_page_faults
                .saturating_sub(before.major_page_faults),
        }
    }
}

/// Read process resource usage through `getrusage(2)`.
///
/// # Errors
/// Returns the platform error when the syscall fails. The benchmark reports the
/// metric as unavailable instead of substituting a request-count estimate.
#[allow(unsafe_code)]
pub fn rusage() -> Result<Rusage, String> {
    // SAFETY: `getrusage` only writes into the provided, fully initialized
    // `libc::rusage` value; no pointers escape and the call has no Rust
    // aliasing preconditions.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `RUSAGE_SELF` is a valid constant and `usage` is writable.
    let result = unsafe { libc::getrusage(libc::RUSAGE_SELF, &raw mut usage) };
    if result != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let seconds = |time: libc::timeval| {
        let whole = u64::try_from(time.tv_sec).unwrap_or(0);
        let micros = u64::try_from(time.tv_usec).unwrap_or(0);
        Duration::from_secs(whole)
            .saturating_add(Duration::from_micros(micros))
            .as_secs_f64()
    };
    let user_s = seconds(usage.ru_utime);
    let sys_s = seconds(usage.ru_stime);
    let raw_rss = u64::try_from(usage.ru_maxrss).unwrap_or(0);
    // macOS reports bytes; Linux reports KiB.
    let max_rss_bytes = if cfg!(target_os = "macos") {
        raw_rss
    } else {
        raw_rss.saturating_mul(1024)
    };
    let unsigned = |value: libc::c_long| u64::try_from(value).unwrap_or(0);
    Ok(Rusage {
        user_s,
        sys_s,
        cpu_s: user_s + sys_s,
        max_rss_bytes,
        voluntary_ctx_switches: unsigned(usage.ru_nvcsw),
        involuntary_ctx_switches: unsigned(usage.ru_nivcsw),
        inblock_ops: unsigned(usage.ru_inblock),
        outblock_ops: unsigned(usage.ru_oublock),
        minor_page_faults: unsigned(usage.ru_minflt),
        major_page_faults: unsigned(usage.ru_majflt),
    })
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Stats {
    pub total_requests: u64,
    pub head_gets: u64,
    pub conditional_head_gets: u64,
    pub head_missing: u64,
    pub head_unchanged: u64,
    pub root_writes: u64,
    pub root_writes_ok: u64,
    pub root_writes_changed: u64,
    pub root_write_bytes: u64,
    pub root_write_hashed_bytes: u64,
    pub page_gets: u64,
    pub page_get_bytes: u64,
    pub page_get_hashed_bytes: u64,
    pub page_puts: u64,
    pub page_put_bytes: u64,
    pub content_opens: u64,
    pub content_open_missing: u64,
    pub content_open_bytes: u64,
    pub content_open_hashed_bytes: u64,
    pub content_creates: u64,
    pub content_create_changed: u64,
    pub content_upload_bytes: u64,
    pub content_create_hashed_bytes: u64,
    pub page_put_hashed_bytes: u64,
    pub claim_reads: u64,
    pub claim_creates: u64,
    pub claim_replaces: u64,
    pub claim_deletes: u64,
    pub original_heads: u64,
    pub claim_bytes_read: u64,
    pub claim_bytes_written: u64,
    pub claim_hashed_bytes: u64,
    pub server_staging_writes: u64,
    pub server_staging_bytes: u64,
    pub server_staging_peak_bytes: u64,
    pub server_disk_read_bytes: u64,
    pub server_disk_write_bytes: u64,
    pub upload_buffer_peak_bytes: u64,
    pub object_lists: u64,
    pub object_heads: u64,
    pub object_reads: u64,
    pub object_deletes: u64,
    pub object_delete_bytes: u64,
    pub multipart_lists: u64,
    pub version_lists: u64,
}

impl Stats {
    #[must_use]
    pub const fn claim_requests(&self) -> u64 {
        self.claim_reads
            .saturating_add(self.claim_creates)
            .saturating_add(self.claim_replaces)
            .saturating_add(self.claim_deletes)
            .saturating_add(self.original_heads)
    }

    #[must_use]
    pub const fn content_requests(&self) -> u64 {
        self.content_opens.saturating_add(self.content_creates)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FileStats {
    pub original_opens: u64,
    pub original_read_bytes: u64,
    pub download_stage_writes: u64,
    pub download_stage_bytes: u64,
    pub download_stage_peak_bytes: u64,
    pub download_stage_active_bytes: u64,
    pub download_restore_hashed_bytes: u64,
    pub download_verify_bytes: u64,
    pub download_verify_hashed_bytes: u64,
    pub download_publish_count: u64,
    pub download_publish_bytes: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ControlStats {
    pub commits: u64,
    pub recoveries: u64,
    pub replay_calls: u64,
    pub replay_records: u64,
    pub begin_writes: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ObjectCounts {
    pub total: u64,
    pub pages: u64,
    pub contents: u64,
    pub bytes: u64,
    pub claims: u64,
    pub head_present: bool,
    pub head_version: Option<u64>,
    pub head_mode: Option<String>,
    pub initial_complete: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerStatsResponse {
    pub stats: Stats,
    pub window_rusage: Rusage,
    pub process_rusage: Rusage,
    pub object_counts: ObjectCounts,
    pub inject: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerReport {
    pub stats: Stats,
    pub window_rusage: Rusage,
    pub process_rusage: Rusage,
    pub object_counts: ObjectCounts,
    pub inject: String,
    pub server_backend: String,
}

pub fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

pub fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

pub fn wall_unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}
