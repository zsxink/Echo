//! Playback-stats recorder sink + watcher (task 8.10).

use echo_core::application::local_activity::ActivityKind;
use echo_core::application::ports::{
    ControlPlanePort, DeviceIdProvider, LibraryProjectionPort, LibraryRepository,
    PlaybackRecordRequest, ProjectionReplayMode, SongRepository,
};
use echo_core::domain::ids::{LibraryRootId, PlaybackSessionId};
use echo_core::domain::library::durability::{PlaybackEvent, StateKind};
use echo_core::domain::library::DeviceId;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::PlaybackCoordinator;
use super::PlayerPort;
use super::QueueItem;
use crate::platform::playback_retry::{
    PendingPlayback, PlaybackRetryReason, PlaybackRetryStatus, PlaybackRetryStore,
};
use crate::player::recording::{PlaybackRecorder, PlaybackStatsRecorder};

/// The production [`PlaybackRecorder`] sink: Core saves the private session
/// event, shared device buckets and frozen candidate in one directory commit,
/// then catches SQLite up in commit order. The session remains idempotent after
/// a lost response or rebuilt database. Storage errors reach the accumulator
/// without ever stopping playback.
pub struct CorePlaybackRecorder {
    activity: Arc<echo_core::application::local_activity::LocalActivity>,
    database: Arc<echo_core::infrastructure::sqlite::SqliteDatabase>,
    /// The portable control surface (`echo/records/play-stats/`).
    control: Arc<dyn ControlPlanePort>,
    /// This device's stable identity — the per-device bucket the count lands
    /// in, so two devices merge additively instead of overwriting each other.
    device_id: Arc<dyn DeviceIdProvider>,
    /// Resolves the active root the record is written under.
    roots: Arc<dyn LibraryRepository>,
    retries: PlaybackRetryStore,
    next_retry: Mutex<Instant>,
    retry_after: Mutex<std::collections::HashMap<PlaybackSessionId, Instant>>,
    admission_closed_warned: AtomicBool,
}

impl CorePlaybackRecorder {
    /// A sink bound to the shared `SQLite` database and the portable control
    /// surface of the active library.
    #[must_use]
    pub fn new(
        database: Arc<echo_core::infrastructure::sqlite::SqliteDatabase>,
        control: Arc<dyn ControlPlanePort>,
        device_id: Arc<dyn DeviceIdProvider>,
        roots: Arc<dyn LibraryRepository>,
        activity: Arc<echo_core::application::local_activity::LocalActivity>,
    ) -> Self {
        let retries = PlaybackRetryStore::beside_database(database.path());
        Self {
            activity,
            database,
            control,
            device_id,
            roots,
            retries,
            next_retry: Mutex::new(Instant::now()),
            retry_after: Mutex::new(std::collections::HashMap::new()),
            admission_closed_warned: AtomicBool::new(false),
        }
    }

    /// # Errors
    /// Reports protected or unreadable app-local intent bytes without discarding them.
    pub fn retry_status(&self, root: LibraryRootId) -> Result<Vec<PlaybackRetryStatus>, String> {
        self.retries.status(root)
    }

    #[allow(clippy::too_many_lines)] // One ordered retry decision per saved intent.
    fn attempt(&self, entry: &PendingPlayback) -> Result<bool, String> {
        self.attempt_batch(std::slice::from_ref(entry))?
            .into_iter()
            .next()
            .unwrap_or_else(|| Err("playback batch produced no outcome".to_owned()))
    }

    /// Attempt a set of pending intents, committing every still-unsaved listen
    /// of one `(root, author)` pair in a single directory commit and a single
    /// projection.
    ///
    /// The outer `Err` means the whole batch could not be attempted at all
    /// (admission closed, unreadable queue). Every other decision — blocked
    /// intents, already-proven intents, partially failed batches — is reported
    /// per entry, in input order, so the caller can back off each intent on its
    /// own schedule.
    fn attempt_batch(
        &self,
        entries: &[PendingPlayback],
    ) -> Result<Vec<Result<bool, String>>, String> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let _activity = match self.activity.enter(ActivityKind::PlaybackRecord) {
            Ok(activity) => activity,
            Err(error) if self.activity.is_closed() => {
                tracing::debug!(
                    target: "echo::shutdown",
                    operation = "playback_record",
                    phase = "admission_closed",
                    "playback record skipped after admission closed"
                );
                return Err(error.to_string());
            }
            Err(error) => return Err(error.to_string()),
        };
        let blocked_reason =
            |entry: &PendingPlayback| -> Result<Option<PlaybackRetryReason>, String> {
                if self
                    .roots
                    .active_root()
                    .map_err(|error| error.to_string())?
                    .is_none_or(|root| root.id() != entry.root)
                {
                    Ok(Some(PlaybackRetryReason::InactiveLibrary))
                } else if self
                    .control
                    .read_manifest(entry.root)
                    .map_err(|error| error.to_string())?
                    .is_none_or(|manifest| manifest.library_id != entry.library)
                {
                    Ok(Some(PlaybackRetryReason::LibraryChanged))
                } else if self
                    .roots
                    .replica_enrollment_pending(entry.root)
                    .map_err(|error| error.to_string())?
                {
                    Ok(Some(PlaybackRetryReason::EnrollmentPending))
                } else {
                    Ok(None)
                }
            };
        let mut outcomes: Vec<Option<Result<bool, String>>> = vec![None; entries.len()];
        let mut candidates: Vec<usize> = Vec::new();
        for (index, entry) in entries.iter().enumerate() {
            if let Some(reason) = blocked_reason(entry)? {
                self.retries.failed(entry, reason)?;
                outcomes[index] = Some(Err(
                    "qualified playback remains pending its original library and author".into(),
                ));
            } else {
                candidates.push(index);
            }
        }
        // Order-preserving grouping: intents of one (root, author) pair share a
        // directory commit, and every group stays in the caller's order.
        let mut groups: Vec<((LibraryRootId, DeviceId), Vec<usize>)> = Vec::new();
        for index in candidates {
            let entry = &entries[index];
            let key = (entry.root, entry.author);
            match groups.iter_mut().find(|(existing, _)| *existing == key) {
                Some((_, members)) => members.push(index),
                None => groups.push((key, vec![index])),
            }
        }
        for ((root, author), members) in groups {
            self.attempt_group(root, author, entries, &members, &mut outcomes)?;
        }
        Ok(outcomes
            .into_iter()
            .enumerate()
            .map(|(index, outcome)| {
                outcome.unwrap_or_else(|| {
                    Err(format!(
                        "playback batch left intent {} undecided",
                        entries[index].session
                    ))
                })
            })
            .collect())
    }

    /// Attempt every intent of one `(root, author)` pair: prove what the
    /// directory already holds, then commit the rest in one batch.
    #[allow(clippy::too_many_lines)] // One replay, one batch commit, one verification replay.
    fn attempt_group(
        &self,
        root: LibraryRootId,
        author: DeviceId,
        entries: &[PendingPlayback],
        members: &[usize],
        outcomes: &mut [Option<Result<bool, String>>],
    ) -> Result<(), String> {
        let directory = self
            .control
            .durability()
            .ok_or_else(|| "playback directory adapter is unavailable".to_owned())?;
        // Playback counts are a high-frequency confirmation, not a
        // verification boundary: use the incremental catch-up replay (the port
        // path behind `RetryLibraryOperation::catch_up_incremental`) so a saved
        // event is proven from the authenticated journal without auditing every
        // materialized byte. The recorder keeps its own projection call because
        // a projection failure must stay distinguishable from a directory
        // failure for the retry reason.
        let replay = match directory.replay_projection(root, ProjectionReplayMode::Materialize) {
            Ok(replay) => replay,
            Err(error) => {
                for index in members {
                    self.retries
                        .failed(&entries[*index], PlaybackRetryReason::LibraryUnavailable)?;
                    outcomes[*index] = Some(Err(error.to_string()));
                }
                return Ok(());
            }
        };
        let proven = |entry: &PendingPlayback| {
            replay.states().any(|state| {
                state.kind == StateKind::PlaybackEvent
                    && state.id == entry.session.as_uuid()
                    && state
                        .payload
                        .decode::<PlaybackEvent>()
                        .is_ok_and(|event| event.song_uuid == entry.song.as_uuid())
            })
        };
        // A saved event is projected as its original absolute device bucket.
        // A replacement app/device identity must never create another play.
        let already_saved: Vec<usize> = members
            .iter()
            .copied()
            .filter(|index| proven(&entries[*index]))
            .collect();
        if !already_saved.is_empty() {
            match self.database.project_library_commits(root, &replay) {
                Ok(()) => {
                    for index in already_saved {
                        self.retries.complete(&entries[index])?;
                        outcomes[index] = Some(Ok(false));
                    }
                }
                Err(error) => {
                    for index in already_saved {
                        self.retries
                            .failed(&entries[index], PlaybackRetryReason::SavedPendingProjection)?;
                        outcomes[index] = Some(Err(error.to_string()));
                    }
                }
            }
        }
        let current_author = self.device_id.current_device_id();
        let mut unsaved: Vec<usize> = Vec::new();
        for index in members {
            if outcomes[*index].is_some() {
                continue;
            }
            let entry = &entries[*index];
            let reason = if entry.author != current_author {
                Some(PlaybackRetryReason::AuthorChanged)
            } else if SongRepository::by_id(self.database.as_ref(), entry.song)
                .map_err(|error| error.to_string())?
                .is_none_or(|song| song.root() != entry.root || !song.availability().is_visible())
            {
                Some(PlaybackRetryReason::MissingSong)
            } else {
                None
            };
            if let Some(reason) = reason {
                self.retries.failed(entry, reason)?;
                outcomes[*index] = Some(Err(
                    "qualified playback remains pending its original library and author".into(),
                ));
            } else {
                unsaved.push(*index);
            }
        }
        // A batch carries at most one mutation per object, so two listens of
        // the same song must not share a commit.
        let mut rounds: Vec<Vec<usize>> = Vec::new();
        for index in unsaved {
            let song = entries[index].song;
            match rounds
                .iter_mut()
                .find(|round| round.iter().all(|other| entries[*other].song != song))
            {
                Some(round) => round.push(index),
                None => rounds.push(vec![index]),
            }
        }
        for round in rounds {
            let requests: Vec<PlaybackRecordRequest> = round
                .iter()
                .map(|index| PlaybackRecordRequest {
                    session: entries[*index].session,
                    song: entries[*index].song,
                    qualified_at: entries[*index].qualified_at,
                })
                .collect();
            let counted =
                match echo_core::application::playback_recording::record_qualified_playbacks(
                    self.control.as_ref(),
                    self.database.as_ref(),
                    author,
                    root,
                    &requests,
                ) {
                    Ok(counted) => counted,
                    Err(error) => {
                        let reason = match error.code() {
                            "library_saved_pending_recovery" => {
                                PlaybackRetryReason::SavedPendingRecovery
                            }
                            "library_saved_pending_projection" => {
                                PlaybackRetryReason::SavedPendingProjection
                            }
                            _ => PlaybackRetryReason::NotSaved,
                        };
                        for index in &round {
                            self.retries.failed(&entries[*index], reason)?;
                            outcomes[*index] = Some(Err(error.to_string()));
                        }
                        continue;
                    }
                };
            // Core also returns false for missing/hidden rows. Only a
            // matching committed event proves that the queue can be cleared.
            // Same incremental proof as above: no full byte audit.
            let verification = directory.replay_projection(root, ProjectionReplayMode::Materialize);
            for (position, index) in round.iter().enumerate() {
                let entry = &entries[*index];
                let verified = verification.as_ref().is_ok_and(|replay| {
                    replay.states().any(|state| {
                        state.kind == StateKind::PlaybackEvent
                            && state.id == entry.session.as_uuid()
                            && state
                                .payload
                                .decode::<PlaybackEvent>()
                                .is_ok_and(|event| event.song_uuid == entry.song.as_uuid())
                    })
                });
                if verified {
                    self.retries.complete(entry)?;
                    outcomes[*index] = Some(Ok(counted.get(position).copied().unwrap_or(false)));
                } else {
                    self.retries.failed(entry, PlaybackRetryReason::NotSaved)?;
                    outcomes[*index] = Some(Err(
                        "qualified playback has no matching directory event".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}

impl PlaybackRecorder for CorePlaybackRecorder {
    fn record(&self, session: PlaybackSessionId, song: super::SongId) -> Result<bool, String> {
        let Some(local_song) = SongRepository::by_id(self.database.as_ref(), song)
            .map_err(|error| error.to_string())?
        else {
            return Ok(false);
        };
        let root = local_song.root();
        let library = self
            .control
            .read_manifest(root)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "playback library identity is unavailable".to_owned())?
            .library_id;
        let entry = PendingPlayback {
            root,
            library,
            author: self.device_id.current_device_id(),
            session,
            song,
            qualified_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |value| {
                    u64::try_from(value.as_millis()).unwrap_or(u64::MAX)
                }),
            reason: PlaybackRetryReason::NotSaved,
            attempts: 0,
        };
        // This stores a request, never a count. A crash before directory commit
        // can retry the same author/session after restart.
        self.retries.enqueue(entry.clone())?;
        self.attempt(&entry)
    }

    fn retry_pending(&self) -> Result<(), String> {
        if self.activity.is_closed() {
            if self.admission_closed_warned.swap(true, Ordering::AcqRel) {
                tracing::debug!(
                    target: "echo::shutdown",
                    operation = "playback_record",
                    phase = "admission_closed",
                    "playback record retries paused after admission closed"
                );
            } else {
                tracing::warn!(
                    target: "echo::shutdown",
                    operation = "playback_record",
                    phase = "admission_closed",
                    "playback record retries paused after admission closed"
                );
            }
            return Ok(());
        }
        let now = Instant::now();
        let mut next = self
            .next_retry
            .lock()
            .map_err(|_| "playback retry timer failed")?;
        if now < *next {
            return Ok(());
        }
        *next = now + Duration::from_secs(1);
        drop(next);
        let pending = self.retries.pending()?;
        let (ready, mut due) = {
            let due = self
                .retry_after
                .lock()
                .map_err(|_| "playback retry timer failed")?;
            let ready: Vec<_> = pending
                .into_iter()
                .filter(|entry| {
                    due.get(&entry.session)
                        .is_none_or(|deadline| *deadline <= now)
                })
                .take(16)
                .collect();
            (ready, due.clone())
        };
        // One batch attempt per drain: every still-unsaved listen of a
        // (root, author) pair shares a single directory commit and projection.
        let outcomes: Vec<Result<bool, String>> = match self.attempt_batch(&ready) {
            Ok(outcomes) => outcomes,
            Err(error) => ready.iter().map(|_| Err(error.clone())).collect(),
        };
        for (entry, outcome) in ready.iter().zip(outcomes) {
            match outcome {
                Ok(_) => {
                    due.remove(&entry.session);
                }
                Err(error) => {
                    let delay = 1u64 << entry.attempts.saturating_add(1).min(6);
                    due.insert(entry.session, now + Duration::from_secs(delay));
                    if self.activity.is_closed() {
                        // Closure won the race after the initial check: keep
                        // the retry state, but do not repeat the warning.
                        if self.admission_closed_warned.swap(true, Ordering::AcqRel) {
                            tracing::debug!(
                                target: "echo::shutdown",
                                operation = "playback_record",
                                phase = "admission_closed",
                                "playback record retry skipped after admission closed"
                            );
                        } else {
                            tracing::warn!(
                                target: "echo::shutdown",
                                operation = "playback_record",
                                phase = "admission_closed",
                                "playback record retries paused after admission closed"
                            );
                        }
                    } else {
                        tracing::warn!(operation = %entry.session, %error, "qualified playback remains pending (non-fatal)");
                    }
                }
            }
        }
        *self
            .retry_after
            .lock()
            .map_err(|_| "playback retry timer failed")? = due;
        Ok(())
    }
}

/// Spawn the playback-statistics watcher (task 8.10): the missing production
/// half of the accumulator.
///
/// `PlaybackStatsRecorder` had no production caller — every state transition
/// went to the UI and the auto-advance watcher only, so `play_count` never
/// moved and 最近播放 stayed empty. This thread subscribes to the actor's
/// snapshot stream (subscribers fan out) and feeds the accumulator:
///
/// - a changed coordinator `active_load_session` begins a fresh listen session
///   (`begin_library` for library entries; `begin_temporary` never records);
/// - each snapshot updates the known duration and the transport state, then
///   ticks the monotonic clock so mid-play listens still fire exactly once.
///
/// All accumulator state lives on this thread — no locking beyond the
/// coordinator reads it already shares with the forwarder/auto-advance pair.
///
/// # Panics
///
/// If the `echo-stats-recorder` worker thread cannot be spawned. This happens
/// at composition time, before any playback exists, so it is a fatal startup
/// fault rather than a recoverable runtime error.
#[allow(clippy::needless_pass_by_value)] // The port is moved into the recorder thread.
pub fn spawn_stats_recorder(
    port: Arc<dyn PlayerPort>,
    coordinator: Arc<Mutex<PlaybackCoordinator<Arc<dyn PlayerPort>>>>,
    sink: Arc<dyn PlaybackRecorder>,
) {
    let rx = port.subscribe_snapshots();
    std::thread::Builder::new()
        .name("echo-stats-recorder".into())
        .spawn(move || {
            let mut recorder = PlaybackStatsRecorder::new(sink);
            let mut last_active: Option<(echo_core::domain::ids::QueueEntryId, PlaybackSessionId)> =
                None;
            loop {
                let snap = match rx.recv_timeout(Duration::from_secs(1)) {
                    Ok(snapshot) => snapshot,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        recorder.retry_pending();
                        continue;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                };
                // Detect a fresh load session: the coordinator issues a new
                // PlaybackSessionId on every load_entry. Read the session and
                // the current entry under one lock so they describe the same
                // load.
                let active = coordinator.lock().ok().map(|coord| {
                    (
                        coord.active_load_session(),
                        coord.current().map(|e| e.item.clone()),
                    )
                });
                if let Some((session, item)) = active {
                    if session != last_active {
                        match (session, item) {
                            (Some((_, session_id)), Some(QueueItem::Library(song))) => {
                                recorder.begin_library(session_id, song);
                            }
                            (Some((_, session_id)), _) => {
                                // Temporary (or a session with no current
                                // entry): never recorded (spec: 临时播放项不计统计).
                                recorder.begin_temporary(session_id);
                            }
                            (None, _) => {}
                        }
                        last_active = session;
                    }
                }
                if let Some(duration) = snap.duration {
                    recorder.set_duration(duration);
                }
                recorder.on_state(snap.state);
                recorder.tick();
            }
        })
        .expect("spawn stats recorder thread");
}

#[cfg(test)]
mod retry_tests;
