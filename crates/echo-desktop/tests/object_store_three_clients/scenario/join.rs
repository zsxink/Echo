//! Phase 2: B and C join the shared library at different times from empty
//! directories through the real preview/confirm service flow, download every
//! original, then restart offline and prove local search and real playback.

use super::seed::{OVERLAY_ALBUM, OVERLAY_ARTIST, OVERLAY_TITLE, PLAIN_LYRICS, TIMED_LYRICS};
use super::World;
use crate::client::{failure_kind, fixture_bytes, is_converged, outcome_label, TestClient};
use crate::playback::verify_playback;
use crate::summary::{ProjectionSummary, PublishedState, RemoteSummary};
use echo_core::domain::ids::PlaylistId;
use echo_core::domain::object_store::identity::{Basis, Status};
use echo_core::domain::object_store::Digest;
use echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind;
use echo_desktop::runtime::object_store::{FailureKind, RoundOutcome};
use std::collections::BTreeSet;

const FLAC_PATH: &str = "media/Echo Fixtures/Echo Fixtures - Flac Tone.flac";
const MP3_PATH: &str = "media/Echo Fixtures/Echo Fixtures - Echo Tone.mp3";
const OGG_PATH: &str = "media/Echo Fixtures/Echo Fixtures - Ogg Tone.ogg";

pub fn run(world: &mut World) {
    let seed_remote = world.seed_remote().clone();
    let expected_bytes = fixture_bytes("tone-short.flac").len() as u64
        + fixture_bytes("tone-short.mp3").len() as u64
        + fixture_bytes("tone-short.ogg").len() as u64;

    // B joins first; C joins only after B has fully joined, verified and
    // restarted (staggered join).
    let b = join_empty_client("B", world, expected_bytes, &seed_remote);
    verify_joined(world, &b, "B");
    let b_published = PublishedState::from_client(&b);
    let b_projection = ProjectionSummary::capture(&b);
    b_published.print_digest("B-joined");
    world.b = Some(b);

    let c = join_empty_client("C", world, expected_bytes, &seed_remote);
    verify_joined(world, &c, "C");
    let c_published = PublishedState::from_client(&c);
    let c_projection = ProjectionSummary::capture(&c);
    c_published.print_digest("C-joined");
    world.c = Some(c);

    // Both local directories and the remote catalog carry the same logical
    // content, and the read-model projections match A's published seed.
    let remote = world.remote();
    b_published.assert_matches(&remote.published, &BTreeSet::new(), "B joined vs remote");
    c_published.assert_matches(&remote.published, &BTreeSet::new(), "C joined vs remote");
    b_published.assert_matches(world.seed_published(), &BTreeSet::new(), "B joined vs A");
    c_published.assert_matches(world.seed_published(), &BTreeSet::new(), "C joined vs A");
    assert_eq!(
        b_projection,
        *world.seed_projection(),
        "B projection must equal A's seed projection"
    );
    assert_eq!(
        c_projection,
        *world.seed_projection(),
        "C projection must equal A's seed projection"
    );
    assert_eq!(b_projection, c_projection, "B and C projections must match");
    assert_eq!(remote.published, world.seed_published().clone());
    let b_writer = world.b().writer_id();
    let c_writer = world.c().writer_id();
    assert_ne!(b_writer, world.a_writer());
    assert_ne!(c_writer, world.a_writer());
    assert_ne!(b_writer, c_writer);

    // Close the store and restart both clients over their persisted
    // directories: offline search, detail, lyrics and playback must still work.
    let b = world.b.take().expect("B joined");
    world.b = Some(b.reopen(&world.env, false));
    let c = world.c.take().expect("C joined");
    world.c = Some(c.reopen(&world.env, false));
    verify_offline_after_restart(world, "B-offline-restart");
    verify_offline_after_restart(world, "C-offline-restart");
}

fn join_empty_client(
    label: &'static str,
    world: &World,
    expected_bytes: u64,
    seed_remote: &RemoteSummary,
) -> TestClient {
    let client = TestClient::new(label, &world.env, true, 64);
    client.configure(&world.env, &world.store_prefix, false);
    let preview = client.preview();
    assert_eq!(
        preview.download.items, 3,
        "{label}: preview downloads every original"
    );
    assert_eq!(
        preview.download.bytes, expected_bytes,
        "{label}: preview byte total"
    );
    assert_eq!(
        preview.upload.items, 0,
        "{label}: empty library uploads nothing"
    );
    assert_eq!(preview.upload.bytes, 0);
    assert_eq!(
        preview.reuse.items, 0,
        "{label}: empty library reuses nothing"
    );
    assert_eq!(preview.reuse.bytes, 0);
    assert_eq!(preview.pending_review, 0);
    assert!(preview.conflicts.is_empty(), "{label}: no merge conflicts");
    assert!(
        preview.path_collisions.is_empty(),
        "{label}: no path collisions"
    );
    assert!(preview.mapping_candidates.is_empty());
    assert!(
        preview.initial_complete,
        "{label}: remote initial publish is complete"
    );
    assert!(!preview.awaiting_initial_completion);
    assert!(!preview.has_existing_local_songs);
    assert!(!preview.stale);
    assert_eq!(preview.remote_version, seed_remote.version);
    assert_eq!(preview.remote_generation, seed_remote.generation);

    let confirm = client.preview_confirm(&preview.preview_id);
    assert_eq!(
        confirm.outcome.kind,
        ObjectStoreActionOutcomeKind::Completed,
        "{label}: merge confirm must complete"
    );
    assert!(confirm.complete, "{label}: merge confirm complete");
    assert_eq!(confirm.downloaded.items, 3);
    assert_eq!(confirm.downloaded.bytes, expected_bytes);
    assert_eq!(confirm.uploaded.items, 0);
    assert_eq!(confirm.uploaded.bytes, 0);
    assert_eq!(confirm.reused.items, 0);
    assert_eq!(confirm.links, 0);
    assert_eq!(confirm.mapped, 3, "{label}: three confirmed mappings");
    assert_eq!(confirm.missing_count, 0);
    assert_eq!(confirm.pending_count, 0);
    assert_eq!(confirm.version, Some(seed_remote.version));
    assert_eq!(client.scope_shared_library(), seed_remote.library_id);

    let round = client.enable_and_wait();
    assert!(
        matches!(round.outcome, RoundOutcome::Synced { .. }),
        "{label}: post-join round outcome {}",
        outcome_label(&round.outcome)
    );
    assert!(
        is_converged(&round),
        "{label}: post-join round must converge (pending_operations={} pending_candidates={} \
         pending_incoming={} frozen={})",
        round.pending_operations,
        round.pending_candidates,
        round.pending_incoming,
        round.frozen_batch,
    );
    // Real desktop scan indexes the downloaded originals so the rows become
    // available, searchable and playable (join itself leaves them `missing`).
    client.scan();
    client
}

#[allow(clippy::too_many_lines)] // One complete verification of a joined client.
fn verify_joined(world: &World, client: &TestClient, label: &str) {
    let seed = world.seed();
    let seed_published = world.seed_published();
    let expected = [
        (seed.flac, "tone-short.flac", FLAC_PATH, "flac"),
        (seed.mp3, "tone-short.mp3", MP3_PATH, "mp3"),
        (seed.ogg, "tone-short.ogg", OGG_PATH, "ogg"),
    ];
    let identities = client.identity_map();
    for (song, fixture, path, _ext) in expected {
        let bytes = fixture_bytes(fixture);
        assert_eq!(
            client.audio_bytes(song),
            bytes,
            "{label}: downloaded original bytes for {path}"
        );
        assert_eq!(
            client.relative_path(song),
            path,
            "{label}: local media path"
        );
        let mapping = identities
            .by_local(song.as_uuid())
            .unwrap_or_else(|| panic!("{label}: missing confirmed mapping for {path}"));
        assert_eq!(mapping.local, song.as_uuid());
        assert_eq!(
            mapping.shared,
            song.as_uuid(),
            "{label}: empty join keeps shared id"
        );
        assert_eq!(mapping.status, Status::Confirmed);
        assert_eq!(mapping.basis, Basis::SharedRestore);
        assert_eq!(mapping.audio.digest, Digest::of(&bytes));
        assert_eq!(
            mapping.audio.byte_len,
            u64::try_from(bytes.len()).expect("fixture length fits in u64")
        );
        let record = client.song_record(song);
        let published = seed_published
            .songs
            .get(&song.as_uuid())
            .unwrap_or_else(|| panic!("{label}: seed song missing from published state"));
        assert_eq!(
            record.added_at, published.added_at,
            "{label}: original added_at must be restored for {path}"
        );
    }

    let songs = client.all_songs();
    assert_eq!(songs.len(), 3, "{label}: all downloaded songs listed");
    for song in &songs {
        assert_eq!(
            song.availability, "available",
            "{label}: scanned song is available"
        );
    }
    let favorites = client.favorites();
    assert_eq!(favorites.len(), 1, "{label}: one favorite");
    assert_eq!(favorites[0].id, seed.flac.to_string());

    let detail = client.song_detail(seed.mp3);
    assert_eq!(detail.title.as_deref(), Some(OVERLAY_TITLE));
    assert_eq!(detail.artist.as_deref(), Some(OVERLAY_ARTIST));
    assert_eq!(detail.album.as_deref(), Some(OVERLAY_ALBUM));
    assert_eq!(detail.play_count, 2, "{label}: restored play statistics");
    assert_eq!(detail.availability, "available");
    let timed = client.get_lyrics(seed.mp3);
    assert_eq!(timed.source.as_deref(), Some("override"));
    assert!(timed.timed);
    assert_eq!(timed.lines.len(), 2);
    assert!((timed.lines[0].seconds - 0.5).abs() < 1e-9);
    assert_eq!(timed.lines[0].text, "First line");
    assert_eq!(timed.lines[1].text, "Second line");
    let plain = client.get_lyrics(seed.ogg);
    assert_eq!(plain.source.as_deref(), Some("override"));
    assert!(!plain.timed);
    assert_eq!(plain.plain_text, PLAIN_LYRICS.trim_end());
    assert!(plain.lines.is_empty());
    let none = client.get_lyrics(seed.flac);
    assert_eq!(none.source, None);
    assert!(none.lines.is_empty());
    let timed_detail = client.song_detail(seed.mp3);
    assert_eq!(timed_detail.lyrics, "Override");
    let plain_detail = client.song_detail(seed.ogg);
    assert_eq!(plain_detail.lyrics, "Override");
    assert_eq!(client.song_detail(seed.flac).lyrics, "None");
    assert_eq!(
        client.get_lyrics(seed.mp3).lines.len(),
        TIMED_LYRICS.lines().count()
    );

    let playlists = client.playlists();
    assert_eq!(playlists.len(), 2, "{label}: two playlists");
    let road_trip = playlist_view(client, seed.road_trip, label);
    assert_eq!(road_trip.name, "Road Trip");
    assert_eq!(road_trip.member_count, 3);
    assert!(road_trip.has_custom_cover, "{label}: custom cover restored");
    assert!(road_trip.cover_key.is_some());
    assert!(road_trip.automatic_cover_key.is_some());
    let empty = playlist_view(client, seed.empty_mix, label);
    assert_eq!(empty.name, "Empty Mix");
    assert_eq!(empty.member_count, 0);
    assert_eq!(empty.cover_key, None);
    assert!(!empty.has_custom_cover);

    let order: Vec<String> = client
        .playlist_members(seed.road_trip)
        .into_iter()
        .map(|view| view.id)
        .collect();
    assert_eq!(
        order,
        vec![
            seed.mp3.to_string(),
            seed.ogg.to_string(),
            seed.flac.to_string()
        ],
        "{label}: playlist member order restored"
    );
    assert!(client.playlist_members(seed.empty_mix).is_empty());
    assert_eq!(
        client.search("Echo").len(),
        3,
        "{label}: local search after join"
    );
    assert_eq!(client.search("Fixture").len(), 3);
}

fn playlist_view(
    client: &TestClient,
    id: PlaylistId,
    label: &str,
) -> echo_desktop::ipc::dto::PlaylistView {
    client
        .playlists()
        .into_iter()
        .find(|playlist| playlist.id == id.to_string())
        .unwrap_or_else(|| panic!("{label}: playlist {} missing", id.as_uuid()))
}

fn verify_offline_after_restart(world: &World, label: &str) {
    let client = if label.starts_with('B') {
        world.b()
    } else {
        world.c()
    };
    let seed = world.seed();
    let round = client.sync_round();
    assert_eq!(
        failure_kind(&round),
        Some(FailureKind::Network),
        "{label}: offline sync reports a network failure, got {}",
        outcome_label(&round.outcome)
    );
    assert_eq!(
        client.all_songs().len(),
        3,
        "{label}: offline search still lists songs"
    );
    assert_eq!(
        client.search("Echo").len(),
        3,
        "{label}: offline search 'Echo'"
    );
    assert_eq!(
        client.search("Fixture").len(),
        3,
        "{label}: offline search 'Fixture'"
    );
    let detail = client.song_detail(seed.mp3);
    assert_eq!(detail.title.as_deref(), Some(OVERLAY_TITLE));
    assert_eq!(
        detail.availability, "available",
        "{label}: song stays playable offline"
    );
    let lyrics = client.get_lyrics(seed.mp3);
    assert_eq!(lyrics.source.as_deref(), Some("override"));
    assert!(lyrics.timed);
    assert_eq!(lyrics.lines.len(), 2);
    let playlists = client.playlists();
    assert_eq!(
        playlists.len(),
        2,
        "{label}: playlists persist across restart"
    );
    assert_eq!(client.playlist_members(seed.road_trip).len(), 3);
    let timed_detail = client.song_detail(seed.ogg);
    assert_eq!(timed_detail.lyrics, "Override");
    assert_eq!(client.song_detail(seed.flac).lyrics, "None");

    let tracks = [
        (seed.flac, seed.flac.as_uuid()),
        (seed.mp3, seed.mp3.as_uuid()),
        (seed.ogg, seed.ogg.as_uuid()),
    ];
    let evidence = verify_playback(client, &tracks, label);
    if cfg!(target_os = "macos") {
        assert!(
            evidence.verified,
            "{label}: macOS real playback evidence required"
        );
    } else {
        assert!(
            !evidence.verified,
            "{label}: non-macOS hosts must report unverified playback"
        );
    }
    evidence.print(label);
}
