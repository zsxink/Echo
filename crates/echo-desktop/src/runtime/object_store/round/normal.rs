//! Shared incremental round: transfer missing originals, publish verified
//! identities and edits, reconcile inbound ranges, then confirm completion.

use super::super::status::{RoundOutcome, RoundSummary};
use super::error::{import_outcome, incremental_outcome, join_outcome};
use super::reconcile::{self, Reconcile};
use super::{collect_evidence, load_replay, Env, Ports};
use echo_core::application::object_store::claims::{TransferState, UploadClaims};
use echo_core::application::object_store::incremental::{
    Error as IncrementalError, Import, ImportError, ImportItem, ImportStatus, Incremental,
};
use echo_core::application::object_store::join::{audio_mime, LocalManifest};
use echo_core::application::object_store::publication::Publisher;
use echo_core::application::ports::object_store::claims::{
    ClaimGuard, LocalOriginalTransferSource, OriginalTransfer, UploadedOriginal,
};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_core::domain::library::LibraryRelativePath;
use echo_core::domain::object_store::{Digest, Resource};
use echo_core::LibraryRootId;
use std::collections::BTreeMap;

const MAX_STEPS: usize = 32;

/// Routes each claimed resource to the adapter-owned transfer for its local
/// library-relative path. Core never sees an absolute path or transport type.
struct CompositeTransfer<'a> {
    source: &'a dyn LocalOriginalTransferSource,
    root: LibraryRootId,
    paths: BTreeMap<Digest, LibraryRelativePath>,
}

impl OriginalTransfer for CompositeTransfer<'_> {
    fn transfer(
        &mut self,
        resource: &Resource,
        guard: &mut dyn ClaimGuard,
    ) -> StoreResult<UploadedOriginal> {
        let path = self
            .paths
            .get(&resource.digest)
            .ok_or(StoreError::Missing)?;
        let mut transfer = self.source.open(self.root, path, resource)?;
        transfer.transfer(resource, guard)
    }
}

/// Run import, reconciliation and completion until the frontier is confirmed
/// or work remains blocked by a peer or transfer.
#[allow(clippy::too_many_lines)] // One ordered import/reconcile/finish state machine.
pub(super) fn run(env: &Env<'_>, ports: &Ports<'_>) -> RoundSummary {
    let mut pending = false;
    for _ in 0..MAX_STEPS {
        if !env.fence.is_current() {
            return env.stale(None, None);
        }
        let evidence = match collect_evidence(env) {
            Ok(evidence) => evidence,
            Err(error) => return env.failed(error.outcome(&env.fence)),
        };
        let replay = match load_replay(env) {
            Ok(replay) => replay,
            Err(error) => return env.failed(error.outcome(&env.fence)),
        };
        let manifest = match LocalManifest::read(&replay, &evidence) {
            Ok(manifest) => manifest,
            Err(error) => return env.failed(join_outcome(&error, &env.fence)),
        };
        let items = import_items(&manifest, &evidence);
        let publisher = Publisher {
            store: ports.version,
            writer_id: env.scope.writer,
            installation: env.installation,
        };
        let upload_claims = UploadClaims::new(
            ports.version,
            ports.claims,
            env.inner.scan.clock.as_ref(),
            env.scope.shared,
            env.scope.writer,
        );
        let import = Import {
            journal: env.journal(),
            store: ports.version,
            claims: ports.claims,
            upload: &upload_claims,
            publisher: &publisher,
            writer_may_delete_claims: false,
        };
        let mut transfer_state = TransferState::default();
        let mut transfer = CompositeTransfer {
            source: ports.upload,
            root: env.root,
            paths: audio_paths(&manifest),
        };
        match import.run(
            &mut transfer_state,
            &evidence,
            &items,
            &mut transfer,
            env.device,
        ) {
            Ok(outcome) => match outcome.status {
                ImportStatus::Published => {}
                ImportStatus::Review => return env.failed(RoundOutcome::Conflict),
                ImportStatus::Waiting | ImportStatus::Frozen | ImportStatus::Contended => {
                    pending = true;
                }
            },
            Err(ImportError::Incremental(IncrementalError::Pending)) => {}
            Err(error) => return env.failed(import_outcome(&error, &env.fence)),
        }
        match reconcile::run(env, ports) {
            Ok(Reconcile::Applied) => continue,
            Ok(Reconcile::Idle) => {}
            Ok(Reconcile::Pending) => pending = true,
            Err(error) => return env.failed(error.outcome(&env.fence)),
        }
        if !env.fence.is_current() {
            return env.stale(None, None);
        }
        let journal = env.journal();
        let mut pass = match Incremental::open(&journal, ports.version) {
            Ok(pass) => pass,
            Err(error) => return env.failed(incremental_outcome(&error, &env.fence)),
        };
        let evidence = match collect_evidence(env) {
            Ok(evidence) => evidence,
            Err(error) => return env.failed(error.outcome(&env.fence)),
        };
        let ready = reconcile::originals_ready(env, pass.catalog(), &evidence);
        let finished = match pass.finish(&journal, ports.version, ready) {
            Ok(finished) => finished,
            Err(IncrementalError::Store(StoreError::Changed)) => {
                pending = true;
                false
            }
            Err(error) => return env.failed(incremental_outcome(&error, &env.fence)),
        };
        let state = pass.state().clone();
        let version = pass.catalog().snapshot().head.version;
        let complete =
            finished && state.frontier.complete == Some(version) && !pass.has_pending() && ready;
        let outcome = if complete && !pending {
            RoundOutcome::Synced { version }
        } else {
            RoundOutcome::Pending
        };
        let mut summary = env.summary(outcome, &state, version);
        summary.pending_incoming = pass.remaining();
        return summary;
    }
    env.failed(RoundOutcome::Pending)
}

fn import_items(
    manifest: &LocalManifest,
    evidence: &echo_core::application::object_store::identity::Evidence,
) -> Vec<ImportItem> {
    manifest
        .songs
        .iter()
        .filter(|(local, _)| evidence.verified.contains_key(local))
        .map(|(&local, song)| ImportItem {
            local,
            mime: audio_mime(&song.record.media_path),
        })
        .collect()
}

fn audio_paths(manifest: &LocalManifest) -> BTreeMap<Digest, LibraryRelativePath> {
    let mut paths = BTreeMap::new();
    for song in manifest.songs.values() {
        paths
            .entry(song.digest)
            .or_insert_with(|| song.record.media_path.clone());
    }
    paths
}
