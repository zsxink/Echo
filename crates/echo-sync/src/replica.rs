//! Bounded push/pull cycle for one authenticated host and local replica.

#![allow(clippy::missing_errors_doc)]

use echo_core::application::ports::{
    LocalSyncQueuePort, QueuedMutation, RemoteApplyPort, SnapshotMutationReceipt,
};
use echo_core::domain::sync::{
    CommitSeq, DeviceId, MutationCandidate, MutationId, OriginAnchor, SyncBinding,
};
use echo_core::error::Error;
use reqwest::Url;
use serde::Deserialize;
use std::time::Duration;

use crate::client::{ClientError, LanClient, PushAnchor};
use crate::protocol::{CommitPageDto, MutationDto, COMMIT_PROTOCOL_VERSION};

/// Name the ledger step that failed, then hand the error on unchanged.
///
/// Callers only know that "the local ledger failed", which is true of six very
/// different operations. Without the step, a failure inside the repair path
/// looked identical to a failure while merely reading the batch, and the next
/// investigation had to re-derive it from the database by hand.
fn ledger_step<T>(step: &'static str, result: Result<T, Error>) -> Result<T, ReplicaSyncError> {
    result.map_err(|error| {
        tracing::warn!(
            target: "echo_sync::replica",
            step,
            %error,
            "local sync ledger step failed"
        );
        ReplicaSyncError::Core(error)
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReplicaSyncReport {
    pub mutations_confirmed: usize,
    pub mutations_rejected: usize,
    pub commits_applied: usize,
    pub checkpoint: CommitSeq,
    pub digest: [u8; 32],
    /// More local mutations may remain after the request budget was consumed.
    pub push_may_continue: bool,
    /// More remote commits may be available after this pull page.
    pub pull_may_continue: bool,
}

#[derive(Debug)]
pub enum ReplicaSyncError {
    Client(ClientError),
    Core(Error),
    InvalidOutcome,
    WrongMutationAck,
    WrongBinding,
}

impl std::fmt::Display for ReplicaSyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Client(error) => write!(f, "sync transport failed: {error}"),
            Self::Core(error) => write!(f, "local sync state failed: {error}"),
            Self::InvalidOutcome => f.write_str("host returned an invalid mutation outcome"),
            Self::WrongMutationAck => f.write_str("host acknowledged a different mutation"),
            Self::WrongBinding => f.write_str("replica binding differs from the paired host"),
        }
    }
}
impl std::error::Error for ReplicaSyncError {}

impl From<ClientError> for ReplicaSyncError {
    fn from(value: ClientError) -> Self {
        Self::Client(value)
    }
}
impl From<Error> for ReplicaSyncError {
    fn from(value: Error) -> Self {
        Self::Core(value)
    }
}

/// Push one bounded ordered batch, then pull and atomically apply one published
/// page. Local event identities and payloads remain fixed across retries.
///
/// A predecessor rejection that the host explicitly marks retryable stops the
/// push at that point; later events are never submitted out of order. When the
/// rejection also names a host position this device's head does not continue,
/// the two ledgers have diverged and the pending chain is re-anchored onto the
/// host before the batch is offered again — the host owns that sequence space,
/// so retrying a locally invented one could never succeed.
pub async fn synchronize_once(
    client: &LanClient,
    endpoint: &Url,
    binding: SyncBinding,
    host_device_id: DeviceId,
    queue: &dyn LocalSyncQueuePort,
    remote_apply: &dyn RemoteApplyPort,
    limit: usize,
) -> Result<ReplicaSyncReport, ReplicaSyncError> {
    if !(1..=512).contains(&limit) {
        return Err(ReplicaSyncError::InvalidOutcome);
    }
    let candidates = next_push_batch(queue, limit)?;
    // Read the checkpoint before pushing: it is the anchor the host needs to
    // answer with the page that follows it.
    let anchor_checkpoint = ledger_step("checkpoint", queue.replica_checkpoint(host_device_id))?;
    if anchor_checkpoint.binding != binding {
        return Err(ReplicaSyncError::WrongBinding);
    }
    let anchor = PushAnchor::new(&anchor_checkpoint, limit);
    let mut pushed =
        push_prepared_batch(client, endpoint, binding, queue, &candidates, Some(anchor)).await?;
    let mut push_may_continue =
        candidates.len() == limit || pushed.known_work_remains(candidates.len());
    if pushed.origin_reanchored {
        let repaired = next_push_batch(queue, limit)?;
        let retried =
            push_prepared_batch(client, endpoint, binding, queue, &repaired, Some(anchor)).await?;
        push_may_continue = repaired.len() == limit
            || retried.known_work_remains(repaired.len())
            || retried.origin_reanchored;
        pushed.mutations_confirmed += retried.mutations_confirmed;
        pushed.mutations_rejected += retried.mutations_rejected;
        // The retry published more commits, so its answer — including the
        // absence of one — supersedes the page the first attempt carried.
        pushed.page = retried.page;
        pushed.snapshot_receipts.extend(retried.snapshot_receipts);
    }
    if !pushed.snapshot_receipts.is_empty() {
        ledger_step(
            "snapshot_receipts",
            remote_apply.confirm_snapshot_receipts(
                host_device_id,
                anchor_checkpoint,
                pushed.snapshot_receipts,
            ),
        )?;
    }
    // The piggybacked page is the page that follows the anchor, so applying it
    // here is exactly what the pull below would have done — without a second
    // request. Anything it could not carry still comes from the pull.
    if let Some((page, pull_may_continue)) = pushed.page.take() {
        if page.binding != binding {
            return Err(ReplicaSyncError::WrongBinding);
        }
        let commits_applied = page.entries.len();
        let applied = LanClient::apply_commit_page(&page, host_device_id, remote_apply)?;
        return Ok(ReplicaSyncReport {
            mutations_confirmed: pushed.mutations_confirmed,
            mutations_rejected: pushed.mutations_rejected,
            commits_applied,
            checkpoint: applied.sequence,
            digest: applied.digest,
            push_may_continue,
            pull_may_continue,
        });
    }
    let checkpoint = ledger_step("checkpoint", queue.replica_checkpoint(host_device_id))?;
    if checkpoint.binding != binding {
        return Err(ReplicaSyncError::WrongBinding);
    }
    let (page, pull_may_continue) = client
        .pull_commits_with_more(
            endpoint,
            checkpoint.sequence.as_u64(),
            checkpoint.digest,
            limit,
            Duration::ZERO,
        )
        .await?;
    if page.binding != binding {
        return Err(ReplicaSyncError::WrongBinding);
    }
    let commits_applied = page.entries.len();
    let applied = LanClient::apply_commit_page(&page, host_device_id, remote_apply)?;
    Ok(ReplicaSyncReport {
        mutations_confirmed: pushed.mutations_confirmed,
        mutations_rejected: pushed.mutations_rejected,
        commits_applied,
        checkpoint: applied.sequence,
        digest: applied.digest,
        push_may_continue,
        pull_may_continue,
    })
}

/// Progress of an ordered push. New commits leave the local queue on pull.
#[derive(Debug, Default)]
pub struct ReplicaPushReport {
    pub mutations_confirmed: usize,
    pub mutations_rejected: usize,
    pub origin_reanchored: bool,
    /// Replayed acknowledgements at or below the pre-push cursor. These
    /// commits cannot appear in the subsequent pull. Core verifies coverage.
    pub snapshot_receipts: Vec<SnapshotMutationReceipt>,
    /// The page the host published while confirming this batch, and whether a
    /// successor page exists. `None` means the host did not answer with one —
    /// either it predates the piggyback or it could not read a page — so the
    /// caller has to pull it.
    pub page: Option<(CommitPageDto, bool)>,
}

impl ReplicaPushReport {
    const fn known_work_remains(&self, submitted: usize) -> bool {
        self.mutations_confirmed + self.mutations_rejected < submitted
    }
}

/// The end of the push request that starts at `start`.
///
/// A request is bounded by both the count limit and the byte budget: one
/// mutation may already use a megabyte, so a count-only split could still
/// produce a body the host refuses.
fn push_chunk_end(mutations: &[MutationDto], start: usize, limit: usize) -> usize {
    let mut end = start;
    let mut bytes = 1_usize; // the opening JSON array bracket
    while end < mutations.len() && end - start < limit {
        let encoded = serde_json::to_vec(&mutations[end]).map_or(0, |body| body.len());
        let separator = usize::from(end > start);
        if end > start
            && bytes + separator + encoded + 1 > crate::protocol::MAX_MUTATION_BATCH_BYTES
        {
            break;
        }
        bytes += separator + encoded;
        end += 1;
    }
    end
}

/// Push exactly the candidates whose resources the caller prepared. Fresh local
/// edits remain queued for the next batch, including during a re-anchor.
///
/// When `anchor` is given, every batch request offers the peer's checkpoint and
/// the host may answer with the page it published while confirming it. The
/// anchor is the same for every chunk of one push, so the answers describe the
/// same page window and the **last** answer wins: a later chunk's page is a
/// superset of an earlier one's, and a later chunk that carried no page forces
/// the caller to pull rather than leaving it on an earlier, now stale page.
pub async fn push_prepared_batch(
    client: &LanClient,
    endpoint: &Url,
    binding: SyncBinding,
    queue: &dyn LocalSyncQueuePort,
    candidates: &[QueuedMutation],
    anchor: Option<PushAnchor>,
) -> Result<ReplicaPushReport, ReplicaSyncError> {
    // The frozen edit time travelled with the candidate from the selection
    // statement; looking it up per candidate here would be one query per event
    // and would still have to return the enqueue-time value.
    let mutations = candidates
        .iter()
        .map(|queued| mutation_dto(binding, &queued.candidate, queued.changed_at_ms))
        .collect::<Vec<_>>();
    let mut report = ReplicaPushReport::default();
    let mut limit = crate::protocol::MAX_MUTATION_BATCH;
    let mut start = 0;
    while start < mutations.len() {
        let end = push_chunk_end(&mutations, start, limit);
        let (replies, page) = match client
            .submit_mutation_batch_at(endpoint, &mutations[start..end], anchor)
            .await
        {
            Ok(replies) => replies,
            // A host built before the batch limit was raised refuses the whole
            // request. Halve it and retry the same prefix instead of failing
            // the cycle: every mutation still reaches that host unchanged.
            Err(ClientError::HostRejectedCode(status, code))
                if status == reqwest::StatusCode::BAD_REQUEST
                    && code == "invalid_mutation_batch_size"
                    && end - start > 1 =>
            {
                limit = (end - start).div_ceil(2);
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        // Assigned before the per-acknowledgement loop below, because a
        // rejection returns early from inside it. The answer of the request
        // that ran last is the answer that counts: only this chunk's page
        // confirms the commits published up to here.
        report.page = page;
        for (queued, ack) in candidates[start..end].iter().zip(replies) {
            let candidate = &queued.candidate;
            let outcome: MutationOutcome = serde_json::from_str(&ack.confirmation.outcome_json)
                .map_err(|_| ReplicaSyncError::InvalidOutcome)?;
            if outcome.accepted {
                if let (Some(anchor), Some(checkpoint)) = (anchor, ack.confirmation.checkpoint) {
                    if checkpoint.binding == anchor.checkpoint.binding
                        && checkpoint.sequence <= anchor.checkpoint.sequence
                    {
                        report.snapshot_receipts.push(SnapshotMutationReceipt {
                            submitted: queued.clone(),
                            confirmation: ack.confirmation,
                        });
                    }
                }
                report.mutations_confirmed += 1;
                continue;
            }
            if outcome.reason.as_deref() == Some("OutOfOrderPredecessor") {
                // Pull an accepted prefix before renumbering the remaining
                // pending rows: its IDs already have durable host receipts.
                if report.mutations_confirmed == 0 {
                    if let Some(anchor) = reanchor_target(candidate, &outcome) {
                        ledger_step("reanchor", queue.rebase_local_chain(anchor))?;
                        report.origin_reanchored = true;
                    }
                }
            } else {
                ledger_step(
                    "reject",
                    queue.reject_local_mutation(
                        candidate.mutation_id,
                        ack.confirmation.outcome_json,
                    ),
                )?;
                report.mutations_rejected += 1;
            }
            return Ok(report);
        }
        start = end;
    }
    Ok(report)
}

/// Select the next push batch, repairing any cursor gap first.
///
/// A terminal rejection recorded while its predecessor was still outstanding
/// leaves the local origin cursor behind: `reject_local_mutation` only advances
/// it when the rejected event is exactly the next one in the chain, and a later
/// repair has to move it across the older event. The host validates
/// `previous_mutation_id` against that same cursor, so an un-advanced gap makes
/// every subsequent pending event look out of order — the push then stops on
/// `OutOfOrderPredecessor` at the identical place on every cycle and never
/// reaches the events behind it. Repair before reading the batch, which is what
/// the host-side confirmation loop does for its own ledger.
pub fn next_push_batch(
    queue: &dyn LocalSyncQueuePort,
    limit: usize,
) -> Result<Vec<QueuedMutation>, ReplicaSyncError> {
    ledger_step("advance_rejected", queue.advance_rejected_local_mutations())?;
    ledger_step(
        "pending_batch",
        queue.pending_local_mutations_with_change_time(limit),
    )
}

fn mutation_dto(
    binding: SyncBinding,
    candidate: &MutationCandidate,
    changed_at_ms: Option<u64>,
) -> MutationDto {
    MutationDto {
        resource_refs: candidate
            .resource_refs
            .iter()
            .map(crate::protocol::ResourceRefDto::from)
            .collect(),
        protocol_version: COMMIT_PROTOCOL_VERSION,
        binding,
        origin_device_id: candidate.origin_device_id,
        mutation_id: candidate.mutation_id,
        origin_seq: candidate.origin_seq,
        previous_mutation_id: candidate.previous_mutation_id,
        object: candidate.object,
        base_object_version: candidate.base_object_version,
        changed_at_ms,
        payload: candidate.payload.clone(),
    }
}

#[derive(Deserialize)]
struct MutationOutcome {
    accepted: bool,
    reason: Option<String>,
    /// The host's confirmed position in this origin chain. Present only on a
    /// retryable predecessor rejection, which is the one rejection that says
    /// "your chain does not fit mine" rather than "this event is invalid".
    #[serde(default)]
    origin_seq: Option<u64>,
    #[serde(default)]
    last_mutation_id: Option<MutationId>,
}

impl MutationOutcome {
    fn anchor(&self) -> Option<OriginAnchor> {
        Some(OriginAnchor {
            origin_seq: self.origin_seq?,
            last_mutation_id: self.last_mutation_id,
        })
    }
}

/// The host position this event must be re-anchored onto, if any.
///
/// Only a predecessor rejection that names a position the event does not
/// already continue is a broken chain. A host that is merely waiting for an
/// event we have not sent yet names exactly our predecessor, and re-anchoring
/// there would renumber the queue for no reason.
fn reanchor_target(
    candidate: &MutationCandidate,
    outcome: &MutationOutcome,
) -> Option<OriginAnchor> {
    if outcome.reason.as_deref() != Some("OutOfOrderPredecessor") {
        return None;
    }
    let anchor = outcome.anchor()?;
    (!anchor.is_next(candidate)).then_some(anchor)
}

#[cfg(test)]
#[path = "replica_tests.rs"]
mod tests;
