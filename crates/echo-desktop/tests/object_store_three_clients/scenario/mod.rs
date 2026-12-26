//! Explicit three-client acceptance orchestration over an isolated `RustFS`
//! prefix: A publishes and powers off, B and C join at different times,
//! restart offline, edit offline, concurrently import the same new audio, and
//! recover from one lost publication response.

pub mod compare;
pub mod concurrent;
pub mod edits;
pub mod join;
pub mod recovery;
pub mod seed;

use super::client::{is_converged, outcome_label, TestClient};
use super::env::{CleanupGuard, RustfsEnv};
use super::summary::{ProjectionSummary, PublishedState, RemoteSummary};
use echo_core::domain::ids::{PlaylistId, SongId};
use echo_desktop::runtime::object_store::RoundSummary;
use std::collections::BTreeSet;
use std::time::Instant;
use tempfile::TempDir;
use uuid::Uuid;

pub struct SeedIds {
    pub flac: SongId,
    pub mp3: SongId,
    pub ogg: SongId,
    pub road_trip: PlaylistId,
    pub empty_mix: PlaylistId,
}

pub struct World {
    pub env: RustfsEnv,
    /// Cleanup root `three-<UUID>`; the object-store prefix is its `pages/`
    /// child so the cleanup adapter may delete every object, including
    /// `head.json`, without relaxing the production delete guard.
    pub prefix: String,
    pub store_prefix: String,
    pub cleanup: Option<CleanupGuard>,
    pub a_archive: Option<TempDir>,
    pub b: Option<TestClient>,
    pub c: Option<TestClient>,
    pub seed: Option<SeedIds>,
    pub seed_published: Option<PublishedState>,
    pub seed_projection: Option<ProjectionSummary>,
    pub seed_remote: Option<RemoteSummary>,
    pub a_writer: Option<Uuid>,
    pub shared_new: Option<Uuid>,
    pub started: Instant,
}

impl World {
    pub const fn seed(&self) -> &SeedIds {
        self.seed.as_ref().expect("seed phase")
    }

    pub const fn b(&self) -> &TestClient {
        self.b.as_ref().expect("join phase")
    }

    pub const fn c(&self) -> &TestClient {
        self.c.as_ref().expect("join phase")
    }

    pub const fn seed_published(&self) -> &PublishedState {
        self.seed_published.as_ref().expect("seed phase")
    }

    pub const fn seed_projection(&self) -> &ProjectionSummary {
        self.seed_projection.as_ref().expect("seed phase")
    }

    pub const fn seed_remote(&self) -> &RemoteSummary {
        self.seed_remote.as_ref().expect("seed phase")
    }

    pub const fn a_writer(&self) -> Uuid {
        self.a_writer.expect("seed phase")
    }

    /// Read the current remote head and catalog with the sync credential.
    pub fn remote(&self) -> RemoteSummary {
        RemoteSummary::load(&self.env.sync_client(&self.store_prefix))
    }

    /// Shared ids whose `added_at` may legitimately differ from the remote
    /// record (the losing concurrent importer keeps its own local time).
    pub fn tolerate(&self) -> BTreeSet<Uuid> {
        self.shared_new.into_iter().collect()
    }

    /// Run manual rounds on B and C until both are converged and their local
    /// directories match the remote catalog.
    pub fn sync_both(&self, tolerate: &BTreeSet<Uuid>) -> (RoundSummary, RoundSummary) {
        let sync_client = self.env.sync_client(&self.store_prefix);
        let mut last = None;
        for _ in 0..12 {
            let b_round = self.b().sync_round();
            let c_round = self.c().sync_round();
            if is_converged(&b_round) && is_converged(&c_round) {
                let remote = RemoteSummary::load(&sync_client);
                let b_state = PublishedState::from_client(self.b());
                let c_state = PublishedState::from_client(self.c());
                if b_state.matches_tolerant(&remote.published, tolerate)
                    && c_state.matches_tolerant(&remote.published, tolerate)
                {
                    return (b_round, c_round);
                }
            }
            last = Some((b_round, c_round));
        }
        let (b_round, c_round) = last.expect("at least one sync round ran");
        panic!(
            "clients did not converge with the remote catalog: B={} C={}",
            outcome_label(&b_round.outcome),
            outcome_label(&c_round.outcome),
        );
    }
}

pub fn run() {
    let env = RustfsEnv::load();
    let prefix = RustfsEnv::prefix();
    let cleanup = CleanupGuard::begin(&env, &prefix);
    let store_prefix = format!("{prefix}/pages");
    let mut world = World {
        env,
        prefix,
        store_prefix,
        cleanup: Some(cleanup),
        a_archive: None,
        b: None,
        c: None,
        seed: None,
        seed_published: None,
        seed_projection: None,
        seed_remote: None,
        a_writer: None,
        shared_new: None,
        started: Instant::now(),
    };
    seed::run(&mut world);
    join::run(&mut world);
    edits::run(&world);
    concurrent::run(&mut world);
    recovery::run(&world);
    compare::run(&world);
    if let Some(b) = world.b.take() {
        b.shutdown();
    }
    if let Some(c) = world.c.take() {
        c.shutdown();
    }
    drop(world.a_archive.take());
    let elapsed = world.started.elapsed();
    println!(
        "[three-clients] acceptance elapsed_ms={}",
        elapsed.as_millis()
    );
    if let Some(cleanup) = world.cleanup.take() {
        cleanup.finish();
    }
}
