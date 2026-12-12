//! Bounded commit pagination and revocable long polling.

#[allow(clippy::wildcard_imports)]
use super::*;

use crate::protocol::validate_mutation;
use echo_core::error::Error;

#[derive(Deserialize)]
pub(super) struct CommitQuery {
    after: u64,
    previous_digest: String,
    limit: usize,
    /// Optional bounded long-poll: hold an empty page open until the host
    /// publishes or the budget elapses. Omitted or zero keeps the immediate
    /// response; the bound is `MAX_COMMIT_WAIT_MS`.
    wait_ms: Option<u32>,
}

/// Internal cadence for re-reading the published watermark while a commit page
/// is held open. Each recheck is a rowid seek on `sync_commits`, so a slow
/// cadence keeps idle cost near zero without adding visible latency.
const COMMIT_RECHECK_INTERVAL: Duration = Duration::from_millis(500);

pub(super) async fn pull_commits(
    State(state): State<HostApiState>,
    headers: HeaderMap,
    Query(query): Query<CommitQuery>,
) -> Response<Body> {
    let Some(device) = state.authenticated_device(&headers) else {
        return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    if !peer_is_currently_authorized(&state, device).await {
        return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if !allow_request(&state, device) {
        return api_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    }
    if query.limit == 0 || query.limit > MAX_PAGE_SIZE {
        return api_error(StatusCode::BAD_REQUEST, "invalid_page_size");
    }
    let wait = match query.wait_ms {
        Some(ms) if ms > MAX_COMMIT_WAIT_MS => {
            return api_error(StatusCode::BAD_REQUEST, "invalid_wait");
        }
        Some(ms) => Duration::from_millis(u64::from(ms)),
        None => Duration::ZERO,
    };
    let Ok(anchor_digest) = parse_digest(&query.previous_digest) else {
        return api_error(StatusCode::BAD_REQUEST, "invalid_anchor_digest");
    };
    // Subscribe before the first read: a publication that commits while the
    // page is being read must still be observed by the wait below.
    let mut change = state.subscribe_change();
    let (mut page, mut more) =
        match read_commit_page(&state, query.after, anchor_digest, query.limit).await {
            Ok(page) => page,
            Err((status, message)) => return api_error(status, message),
        };
    // Holding an empty page open is the peer's only timely way to learn about
    // commits published by another device: the host cannot push to a
    // listening-less peer. The held request already consumed its rate-limit
    // slot, and stopping the host ends the hold.
    if page.entries.is_empty() && !wait.is_zero() {
        let deadline = Instant::now() + wait;
        if let Some(change) = change.as_mut() {
            // Event-driven: the wait itself performs no database access, and a
            // host that never publishes holds the page for the whole budget
            // instead of returning early.
            loop {
                if !state.active.load(Ordering::Acquire) {
                    break;
                }
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                tokio::select! {
                    changed = change.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        if !peer_is_currently_authorized(&state, device).await {
                            return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
                        }
                        (page, more) = match read_commit_page(
                            &state, query.after, anchor_digest, query.limit,
                        ).await {
                            Ok(page) => page,
                            Err((status, message)) => return api_error(status, message),
                        };
                        if !page.entries.is_empty() {
                            break;
                        }
                    }
                    () = tokio::time::sleep(remaining) => break,
                }
            }
        } else {
            while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                if !state.active.load(Ordering::Acquire) {
                    break;
                }
                tokio::time::sleep(remaining.min(COMMIT_RECHECK_INTERVAL)).await;
                if !state.active.load(Ordering::Acquire) {
                    break;
                }
                if !peer_is_currently_authorized(&state, device).await {
                    return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
                }
                (page, more) =
                    match read_commit_page(&state, query.after, anchor_digest, query.limit).await {
                        Ok(page) => page,
                        Err((status, message)) => return api_error(status, message),
                    };
                if !page.entries.is_empty() {
                    break;
                }
            }
        }
    }
    let headers = [(
        crate::protocol::MORE_COMMITS_HEADER,
        if more { "1" } else { "0" },
    )];
    authorized_response(&state, device, (headers, Json(page)).into_response()).await
}

/// One page as it goes on the wire. The commit bodies are embedded as the exact
/// `canonical_json` bytes the ledger already verified, so assembling a page
/// never re-encodes a commit. The shape is byte-compatible with
/// [`CommitPageDto`], which is what every peer deserializes.
#[derive(Serialize)]
pub(super) struct VerifiedCommitPage {
    binding: SyncBinding,
    anchor_sequence: echo_core::domain::sync::CommitSeq,
    anchor_digest: [u8; 32],
    entries: Vec<VerifiedCommittedEntry>,
}

#[derive(Serialize)]
pub(super) struct VerifiedCommittedEntry {
    commit: Box<serde_json::value::RawValue>,
    digest: [u8; 32],
}

/// Bytes around a commit body in one serialized entry: `{"commit":` + `,"digest":` + `}`.
const ENTRY_FRAME_BYTES: usize = 10 + 10 + 1;

/// Read one bounded commit page after the peer's checkpoint. The page build
/// runs on the blocking pool: the ledger port takes a pooled read connection,
/// which may queue behind a UI query, and a held long-poll rechecks this every
/// [`COMMIT_RECHECK_INTERVAL`] on the async runtime. Errors map to the same
/// host responses as the handler's first read.
///
/// The ledger read is the single authoritative check of the page: it proves
/// sequence continuity, the previous-digest chain and the commit digest over
/// the stored bytes. This function therefore validates the decoded shape once
/// (binding, sequence, previous digest, mutation and resource rules) but never
/// recomputes the digest and never re-encodes a commit — the verified bytes go
/// on the wire as they are. Dropping the host-side second self-check is a
/// deliberate trade: a tampered ledger row is now reported by the peer's
/// digest-chain verification instead of by the host.
pub(super) async fn read_commit_page(
    state: &HostApiState,
    after: u64,
    anchor_digest: [u8; 32],
    limit: usize,
) -> Result<(VerifiedCommitPage, bool), (StatusCode, &'static str)> {
    let ledger = Arc::clone(&state.ledger);
    let reader = state.page_reader.clone();
    let binding = state.binding;
    match tokio::task::spawn_blocking(move || {
        let after = echo_core::domain::sync::CommitSeq::from_u64(after);
        let (commits, mut more) = if let Some(reader) = reader {
            reader.published_commit_page(
                binding,
                after,
                anchor_digest,
                limit,
                MAX_SYNC_PAGE_BYTES,
            )?
        } else {
            let commits = ledger.published_commits_after(binding, after, anchor_digest, limit)?;
            let more = commits.len() >= limit;
            (commits, more)
        };
        // A full ledger read may have a successor. A byte-capped response must
        // always be continued even if it contains fewer than the requested rows.
        let mut page = VerifiedCommitPage {
            binding,
            anchor_sequence: after,
            anchor_digest,
            entries: Vec::with_capacity(commits.len()),
        };
        let invalid_page = || Error::conflict("published commit page is invalid");
        let mut encoded_len = serde_json::to_vec(&page).map_err(|_| invalid_page())?.len();
        for PublishedCommit {
            sequence,
            previous_digest,
            digest,
            canonical_json,
        } in commits
        {
            if canonical_json.len() > MAX_COMMIT_BYTES {
                return Err(invalid_page());
            }
            let commit: CommitDto =
                serde_json::from_str(&canonical_json).map_err(|_| invalid_page())?;
            if commit.binding != binding
                || commit.commit_seq != sequence
                || commit.previous_digest != previous_digest
                || validate_mutation(&commit.mutation).is_err()
                || commit
                    .resource_refs
                    .iter()
                    .any(|resource| validate_resource(resource).is_err())
            {
                return Err(invalid_page());
            }
            let entry_len = canonical_json.len()
                + serde_json::to_vec(&digest)
                    .map_err(|_| invalid_page())?
                    .len()
                + ENTRY_FRAME_BYTES;
            let extra = entry_len + usize::from(!page.entries.is_empty());
            if encoded_len.saturating_add(extra) > MAX_SYNC_PAGE_BYTES {
                if page.entries.is_empty() {
                    return Err(invalid_page());
                }
                more = true;
                break;
            }
            encoded_len += extra;
            page.entries.push(VerifiedCommittedEntry {
                commit: serde_json::value::RawValue::from_string(canonical_json)
                    .map_err(|_| invalid_page())?,
                digest,
            });
        }
        Ok::<_, Error>((page, more))
    })
    .await
    {
        Ok(Ok(page)) => Ok(page),
        Ok(Err(Error::SyncSnapshotRequired { .. })) => {
            Err((StatusCode::CONFLICT, "snapshot_required"))
        }
        Ok(Err(_)) => Err((StatusCode::CONFLICT, "commit_anchor_or_log_mismatch")),
        Err(_) => Err((StatusCode::SERVICE_UNAVAILABLE, "host_unavailable")),
    }
}
