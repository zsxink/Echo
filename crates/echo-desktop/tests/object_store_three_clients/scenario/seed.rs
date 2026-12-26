//! Phase 1: A imports seed songs through the real local library path, confirms
//! the initial scope, publishes in batches, and then powers off.

use super::SeedIds;
use super::World;
use crate::client::{fixture_bytes, is_converged, outcome_label, TestClient};
use crate::summary::{ProjectionSummary, PublishedState, RemoteSummary};
use echo_core::domain::object_store::{Mode, Outcome};
use echo_desktop::ipc::object_store_sync::{
    ObjectStoreActionOutcomeKind, ObjectStoreRecoveryModeDto,
};
use echo_desktop::runtime::object_store::RoundOutcome;
use std::collections::BTreeSet;

pub const TIMED_LYRICS: &str = "[00:00.50]First line\n[00:00.80]Second line\n";
pub const PLAIN_LYRICS: &str = "Plain first line\nPlain second line\n";
pub const OVERLAY_TITLE: &str = "Echo Tone Live";
pub const OVERLAY_ARTIST: &str = "Echo Fixtures Live";
pub const OVERLAY_ALBUM: &str = "Fixture Live Album";

#[allow(clippy::too_many_lines)] // One ordered seed-publication scenario.
pub fn run(world: &mut World) {
    let a = TestClient::new("A", &world.env, true, 2);
    a.configure(&world.env, &world.store_prefix, false);

    // Seed songs: audio, embedded cover, tags, overlay metadata, timed and
    // plain lyrics, favorite, ordered playlist members, empty playlist,
    // custom playlist cover and play statistics through real local edits.
    let flac = a.import_audio("flac", "tone-short.flac");
    let mp3 = a.import_audio("mp3", "tone-short.mp3");
    let ogg = a.import_audio("ogg", "tone-short.ogg");
    assert!(
        flac != mp3 && mp3 != ogg && flac != ogg,
        "A: seed songs must have distinct identities"
    );
    a.set_favorite(flac, true);
    a.save_overlay(
        mp3,
        Some(OVERLAY_TITLE),
        Some(OVERLAY_ARTIST),
        Some(OVERLAY_ALBUM),
        Some(TIMED_LYRICS),
    );
    a.save_overlay(ogg, None, None, None, Some(PLAIN_LYRICS));
    let road_trip = a.create_playlist("Road Trip");
    a.add_to_playlists(flac, &[road_trip]);
    a.add_to_playlists(ogg, &[road_trip]);
    a.add_to_playlists(mp3, &[road_trip]);
    let empty_mix = a.create_playlist("Empty Mix");
    let cover = fixture_bytes("cover-256.png");
    a.set_playlist_cover(road_trip, &cover, "image/png");
    a.record_play(mp3);
    a.record_play(mp3);
    a.flush();

    assert_eq!(a.all_songs().len(), 3, "A: three local songs");
    assert_eq!(a.favorites().len(), 1);
    assert_eq!(a.favorites()[0].id, flac.to_string());
    assert_eq!(a.playlists().len(), 2);
    let order: Vec<String> = a
        .playlist_members(road_trip)
        .into_iter()
        .map(|view| view.id)
        .collect();
    assert_eq!(
        order,
        vec![mp3.to_string(), ogg.to_string(), flac.to_string()],
        "A: ordered playlist members"
    );
    assert!(a.playlist_members(empty_mix).is_empty());
    let detail = a.song_detail(mp3);
    assert_eq!(detail.title.as_deref(), Some(OVERLAY_TITLE));
    assert_eq!(detail.play_count, 2);
    let timed = a.get_lyrics(mp3);
    assert_eq!(timed.source.as_deref(), Some("override"));
    assert!(timed.timed);
    assert_eq!(timed.lines.len(), 2);
    assert!((timed.lines[0].seconds - 0.5).abs() < 1e-9);
    let plain = a.get_lyrics(ogg);
    assert_eq!(plain.source.as_deref(), Some("override"));
    assert!(!plain.timed);
    assert!(plain.plain_text.contains("Plain first line"));

    // Initial scope: a fresh scope has no changes to confirm; the desktop
    // confirms the preview before enabling publication.
    let scope = a.initial_scope();
    assert_eq!(scope.status.mode, "initial");
    assert_eq!(scope.status.pending_songs, 3);
    assert_eq!(scope.status.published_songs, 0);
    assert_eq!(scope.status.scope_version, 1);
    assert_eq!(scope.status.confirmed_batches, 0);
    assert!(!scope.status.complete);
    assert!(scope.changes.is_empty());
    assert!(scope.dependents.is_empty());
    assert_eq!(scope.deferred_new, 0);
    assert!(scope.unreadable.is_empty());
    assert_eq!(
        scope.original_recovery.mode,
        ObjectStoreRecoveryModeDto::OriginalOwner
    );
    let preview_id = scope
        .preview_id
        .clone()
        .expect("A: initial scope preview id");
    let confirm = a.initial_scope_confirm(&preview_id, scope.scope_version);
    assert_eq!(
        confirm.outcome.kind,
        ObjectStoreActionOutcomeKind::Completed
    );
    assert!(!confirm.complete);
    assert_eq!(confirm.status.pending_songs, 3);
    assert_eq!(confirm.scope_version, 1);
    assert_eq!(confirm.status.mode, "initial");

    // Enabling runs the exclusive first publication with batch size 2: three
    // songs need two confirmed batches before finish.
    let round = a.enable_and_wait();
    assert!(
        matches!(round.outcome, RoundOutcome::Synced { .. }),
        "A: initial round outcome {}",
        outcome_label(&round.outcome)
    );
    assert!(
        is_converged(&round),
        "A: initial round must converge (pending_operations={} pending_candidates={} pending_incoming={} frozen={})",
        round.pending_operations,
        round.pending_candidates,
        round.pending_incoming,
        round.frozen_batch,
    );

    // The binding exists once the initial scope is persisted; capture the
    // logical local seed state through the verified identity map now.
    let published = PublishedState::from_client(&a);
    assert_eq!(published.songs.len(), 3);
    assert_eq!(published.favorites.len(), 1);
    assert_eq!(published.overlays.len(), 2);
    assert_eq!(published.playlists.len(), 2);
    assert_eq!(published.members.len(), 3);
    assert_eq!(published.stats.get(&mp3.as_uuid()), Some(&2));
    assert_eq!(published.resources.len(), 6, "3 audio + 1 image + 2 lyrics");
    for song in published.songs.values() {
        assert!(song.path.starts_with("Echo Fixtures/"));
        assert!(song.added_at > 0);
    }
    let projection = ProjectionSummary::capture(&a);

    let a_writer = a.writer_id();
    let remote = RemoteSummary::load(&world.env.sync_client(&world.store_prefix));
    assert_eq!(remote.mode, Mode::Normal);
    assert!(remote.initial_complete);
    assert_eq!(remote.initial_confirmed_batches, 2);
    assert_eq!(remote.initial_writer, a_writer);
    assert_eq!(remote.receipts.len(), 1);
    assert_eq!(remote.receipts[0].writer, a_writer);
    assert_eq!(remote.receipts[0].batch_id, 2);
    assert_eq!(remote.receipts[0].result, Outcome::Applied);
    assert!(remote.receipts[0].result_version <= remote.version);
    assert_eq!(remote.tombstones, 0);
    assert_eq!(remote.artist_covers, 0);
    assert_eq!(remote.counters_for(mp3.as_uuid()), vec![(a_writer, 2)]);
    remote
        .published
        .assert_matches(&published, &BTreeSet::new(), "A published vs remote");
    published.print_digest("A-local-seed");
    remote.published.print_digest("remote-after-A");
    println!(
        "[three-clients] A published: head_version={} batches={} receipts={}",
        remote.version,
        remote.initial_confirmed_batches,
        remote.receipts.len(),
    );

    // Simulated power-off: drop runtime and services, keep the directory.
    let archive = a.shutdown_archive();
    world.a_archive = Some(archive);
    world.seed = Some(SeedIds {
        flac,
        mp3,
        ogg,
        road_trip,
        empty_mix,
    });
    world.seed_published = Some(published);
    world.seed_projection = Some(projection);
    world.seed_remote = Some(remote);
    world.a_writer = Some(a_writer);
}
