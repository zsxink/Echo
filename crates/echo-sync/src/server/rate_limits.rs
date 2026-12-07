//! Per-device budgets for control, mutation batches and resource traffic.

use super::{DeviceId, Duration, HashMap, HostApiState, Instant, Mutex};

/// Per-device request budgets, one window per traffic class.
///
/// Control traffic is timing-sensitive: a peer holds a long-poll and re-issues
/// it every budget (~25 s), so a minute of `429` there reads as an outage and
/// stops change discovery entirely. Resource traffic is throughput-bound: one
/// chunk carries `MAX_RESOURCE_CHUNK_BYTES`, so a request-counted allowance is
/// really a bandwidth cap and belongs in its own window.
pub(super) const CONTROL_REQUESTS_PER_WINDOW: u16 = 120;
/// Each batch is capped at 64 mutations and an 8 MiB body. A full local outbox can drain
/// without consuming the slots needed for pulling updates or long-polling.
pub(super) const MUTATION_BATCH_REQUESTS_PER_WINDOW: u16 = 120;
/// `900 * 4 MiB / 60 s` ≈ 60 MiB/s, above what the Wi-Fi links this feature
/// targets sustain, so the transport — not the limiter — is the constraint.
pub(super) const RESOURCE_REQUESTS_PER_WINDOW: u16 = 900;
const REQUEST_WINDOW: Duration = Duration::from_secs(60);

pub(super) fn allow_request(state: &HostApiState, device: DeviceId) -> bool {
    allow_request_in(
        &state.request_windows,
        device,
        CONTROL_REQUESTS_PER_WINDOW,
        1,
    )
}

pub(super) fn allow_mutation_batch_request(state: &HostApiState, device: DeviceId) -> bool {
    allow_request_in(
        &state.mutation_batch_windows,
        device,
        MUTATION_BATCH_REQUESTS_PER_WINDOW,
        1,
    )
}

pub(super) fn allow_resource_request(state: &HostApiState, device: DeviceId) -> bool {
    allow_resource_chunks(state, device, 1)
}

pub(super) fn allow_resource_chunks(state: &HostApiState, device: DeviceId, chunks: u16) -> bool {
    allow_request_in(
        &state.resource_windows,
        device,
        RESOURCE_REQUESTS_PER_WINDOW,
        chunks,
    )
}

fn allow_request_in(
    windows: &Mutex<HashMap<DeviceId, (Instant, u16)>>,
    device: DeviceId,
    budget: u16,
    cost: u16,
) -> bool {
    let now = Instant::now();
    let Ok(mut windows) = windows.lock() else {
        return false;
    };
    let (started, count) = windows.entry(device).or_insert((now, 0));
    if now.duration_since(*started) >= REQUEST_WINDOW {
        *started = now;
        *count = 0;
    }
    let Some(updated) = count.checked_add(cost).filter(|&updated| updated <= budget) else {
        return false;
    };
    *count = updated;
    true
}
