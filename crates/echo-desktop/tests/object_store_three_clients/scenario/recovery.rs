//! Phase 5: one lost publication response recovers from the frozen batch and
//! receipt without duplicating members or counters and without overwriting a
//! concurrent peer edit; then a second disconnect proves offline playback and
//! offline edits with pending work retained.

use super::seed::{OVERLAY_TITLE, TIMED_LYRICS};
use super::World;
use crate::client::{failure_kind, is_converged, outcome_label, TestClient, FAULT_DONE};
use crate::playback::verify_playback;
use crate::summary::{PublishedState, RemoteSummary};
use echo_core::domain::ids::{PlaylistId, SongId};
use echo_core::domain::object_store::Outcome;
use echo_desktop::runtime::object_store::FailureKind;
use std::collections::BTreeSet;
use uuid::Uuid;

const C_SIDE_EDITED: &str = "C Side Edited";
const PENDING_OFFLINE: &str = "Pending Offline";

#[allow(clippy::too_many_lines)] // One ordered lost-response recovery scenario.
pub fn run(world: &World) {
    let seed = world.seed();
    let flac = seed.flac;
    let mp3 = seed.mp3;
    let shared_new = world.shared_new.expect("concurrent phase");
    let b_side = playlist_id_by_name(world.b(), "B Side");
    let c_side = playlist_id_by_name(world.c(), "C Side");
    let tolerate: BTreeSet<Uuid> = BTreeSet::from([shared_new]);

    // B adds a member and records a play; the publication response is lost
    // after the server applied the batch.
    let b = world.b();
    b.add_to_playlists(mp3, &[b_side]);
    b.record_play(flac);
    let before_lost = world.remote();
    assert!(!before_lost.published.stats.contains_key(&flac.as_uuid()));
    b.transport.arm_lost_response();
    let lost = b.sync_round();
    assert_eq!(
        failure_kind(&lost),
        Some(FailureKind::Network),
        "lost response must surface as a network failure, got {}",
        outcome_label(&lost.outcome)
    );
    assert!(
        lost.frozen_batch,
        "the exact batch stays frozen after the lost response"
    );
    assert_eq!(
        b.transport.fault_state(),
        FAULT_DONE,
        "the single lost-response fault was consumed"
    );

    // The server already applied the batch and recorded the receipt.
    let after_lost = world.remote();
    assert_eq!(
        after_lost.counters_for(flac.as_uuid()),
        vec![(b.writer_id(), 1)],
        "lost-response batch applied the play counter exactly once"
    );
    assert_eq!(after_lost.published.stats.get(&flac.as_uuid()), Some(&1));
    assert_eq!(
        songs_of_playlist(&after_lost, b_side),
        BTreeSet::from([flac.as_uuid(), shared_new, mp3.as_uuid()]),
        "lost-response batch applied the new B Side member once"
    );
    let b_receipts = after_lost.receipt_for(b.writer_id());
    assert_eq!(b_receipts.len(), 1);
    assert_eq!(b_receipts[0].result, Outcome::Applied);
    let frozen_receipt_batch = b_receipts[0].batch_id;
    let frozen_receipt_version = b_receipts[0].result_version;

    // While B holds the frozen batch, C records a play and renames its own
    // playlist, then syncs. Recovery must not overwrite these.
    let c = world.c();
    c.record_play(mp3);
    c.rename_playlist(c_side, C_SIDE_EDITED);
    let c_round = c.wait_for_synced(10);
    assert!(
        is_converged(&c_round),
        "C sync must converge: {}",
        outcome_label(&c_round.outcome)
    );
    let after_c = world.remote();
    assert_eq!(after_c.published.stats.get(&mp3.as_uuid()), Some(&3));
    let mut mp3_counters = after_c.counters_for(mp3.as_uuid());
    mp3_counters.sort_unstable();
    let mut expected_counters = vec![(world.a_writer(), 2), (c.writer_id(), 1)];
    expected_counters.sort_unstable();
    assert_eq!(
        mp3_counters, expected_counters,
        "peer buckets combine without overwriting A"
    );
    assert_eq!(
        after_c
            .published
            .playlists
            .get(&c_side.as_uuid())
            .map(|p| p.name.as_str()),
        Some(C_SIDE_EDITED)
    );
    assert_eq!(after_c.published.stats.get(&flac.as_uuid()), Some(&1));
    assert_eq!(
        after_c.counters_for(flac.as_uuid()),
        vec![(b.writer_id(), 1)],
        "B's applied counter is not lost"
    );
    assert_eq!(
        songs_of_playlist(&after_c, b_side),
        BTreeSet::from([flac.as_uuid(), shared_new, mp3.as_uuid()])
    );

    // B reconnects: the next round resumes from the frozen batch, observes the
    // applied receipt and reconciles C's concurrent edits.
    let recovered = b.wait_for_synced(10);
    assert!(
        matches!(
            recovered.outcome,
            echo_desktop::runtime::object_store::RoundOutcome::Synced { .. }
        ),
        "B recovery must converge, got {}",
        outcome_label(&recovered.outcome)
    );
    assert!(
        !recovered.frozen_batch,
        "frozen batch is cleared after receipt confirmation"
    );
    assert!(is_converged(&recovered));
    let after_recovery = world.remote();
    assert_eq!(
        members_for_song(&after_recovery, b_side, mp3.as_uuid()),
        1,
        "recovery must not duplicate the B Side member"
    );
    assert_eq!(
        members_count(&after_recovery, b_side),
        3,
        "B Side keeps exactly three members"
    );
    assert_eq!(
        after_recovery.published.stats.get(&flac.as_uuid()),
        Some(&1)
    );
    assert_eq!(
        after_recovery.counters_for(flac.as_uuid()),
        vec![(b.writer_id(), 1)],
        "recovery must not double-count the play"
    );
    assert_eq!(after_recovery.published.stats.get(&mp3.as_uuid()), Some(&3));
    let mut recovered_counters = after_recovery.counters_for(mp3.as_uuid());
    recovered_counters.sort_unstable();
    let mut expected_counters = vec![(world.a_writer(), 2), (c.writer_id(), 1)];
    expected_counters.sort_unstable();
    assert_eq!(recovered_counters, expected_counters);
    assert_eq!(
        after_recovery
            .published
            .playlists
            .get(&c_side.as_uuid())
            .map(|p| p.name.as_str()),
        Some(C_SIDE_EDITED),
        "recovery preserves C's concurrent rename"
    );
    let b_receipts = after_recovery.receipt_for(b.writer_id());
    assert_eq!(b_receipts.len(), 1);
    assert_eq!(
        b_receipts[0].batch_id, frozen_receipt_batch,
        "no new batch was published during recovery"
    );
    assert_eq!(b_receipts[0].result, Outcome::Applied);
    assert_eq!(b_receipts[0].result_version, frozen_receipt_version);
    assert_eq!(
        after_recovery.receipts.len(),
        3,
        "one latest receipt per writer"
    );

    for (label, client) in [("B", world.b()), ("C", world.c())] {
        assert_eq!(
            client.song_detail(flac).play_count,
            1,
            "{label}: flac play count"
        );
        assert_eq!(
            client.song_detail(mp3).play_count,
            3,
            "{label}: mp3 play count"
        );
        let edited = client
            .playlists()
            .into_iter()
            .find(|playlist| playlist.id == c_side.to_string())
            .unwrap_or_else(|| panic!("{label}: edited C Side playlist missing"));
        assert_eq!(edited.name, C_SIDE_EDITED, "{label}: C Side rename applied");
        let b_members = client.playlist_members(b_side);
        assert_eq!(b_members.len(), 3, "{label}: B Side has three members");
        let state = PublishedState::from_client(client);
        state.assert_matches(
            &after_recovery.published,
            &tolerate,
            &format!("{label} after lost-response recovery"),
        );
    }
    println!(
        "[three-clients] lost-response recovered: frozen_batch={} receipt_version={} \
         b_side_members={} flac_plays=1 mp3_plays=3 c_side_edited=true",
        frozen_receipt_batch,
        frozen_receipt_version,
        members_count(&after_recovery, b_side),
    );

    second_disconnect(world, &b_side, &tolerate);
}

#[allow(clippy::too_many_lines)] // One ordered second-disconnect scenario.
fn second_disconnect(world: &World, b_side: &PlaylistId, tolerate: &BTreeSet<Uuid>) {
    let seed = world.seed();
    let flac = seed.flac;
    let mp3 = seed.mp3;
    let ogg = seed.ogg;
    let shared_new = world.shared_new.expect("concurrent phase");
    let b = world.b();
    b.transport.set_online(false);
    let offline = b.sync_round();
    assert_eq!(failure_kind(&offline), Some(FailureKind::Network));

    // Offline search, detail, lyrics and real playback of all four songs.
    assert_eq!(b.all_songs().len(), 4, "offline library lists four songs");
    assert_eq!(b.search("Echo").len(), 4, "offline search 'Echo'");
    assert_eq!(b.search("Fixture").len(), 4, "offline search 'Fixture'");
    let detail = b.song_detail(mp3);
    assert_eq!(detail.title.as_deref(), Some(OVERLAY_TITLE));
    assert_eq!(detail.play_count, 3);
    assert_eq!(detail.availability, "available");
    let lyrics = b.get_lyrics(mp3);
    assert!(lyrics.timed);
    assert_eq!(lyrics.lines.len(), TIMED_LYRICS.lines().count());
    assert_eq!(b.playlist_members(*b_side).len(), 3);
    let new_local = b
        .identity_map()
        .by_shared(shared_new)
        .expect("mapping for the concurrent song")
        .local;
    let tracks = [
        (flac, flac.as_uuid()),
        (mp3, mp3.as_uuid()),
        (ogg, ogg.as_uuid()),
        (SongId::from_uuid(new_local), shared_new),
    ];
    let evidence = verify_playback(b, &tracks, "B-offline-second");
    if cfg!(target_os = "macos") {
        assert!(evidence.verified, "macOS real playback evidence required");
    } else {
        assert!(
            !evidence.verified,
            "non-macOS hosts report unverified playback"
        );
    }
    evidence.print("B-offline-second");

    // Offline edits remain local, pending and visible while disconnected.
    let pending = b.create_playlist(PENDING_OFFLINE);
    b.add_to_playlists(mp3, &[pending]);
    b.flush();
    let local = playlist_id_by_name(b, PENDING_OFFLINE);
    assert_eq!(local, pending);
    let view = b
        .playlists()
        .into_iter()
        .find(|playlist| playlist.id == pending.to_string())
        .expect("pending playlist exists locally");
    assert_eq!(view.name, PENDING_OFFLINE);
    assert_eq!(view.member_count, 1);
    let members: Vec<String> = b
        .playlist_members(pending)
        .into_iter()
        .map(|song| song.id)
        .collect();
    assert_eq!(members, vec![mp3.to_string()]);

    let before_pending = world.remote();
    let offline_pending = b.sync_round();
    assert_eq!(
        failure_kind(&offline_pending),
        Some(FailureKind::Network),
        "offline round with pending edits still reports network"
    );
    assert!(
        offline_pending.pending_candidates > 0,
        "pending offline edits are retained across a failed round"
    );
    let after_pending_offline = world.remote();
    assert_eq!(
        after_pending_offline.version, before_pending.version,
        "offline pending edit does not reach the remote"
    );
    assert!(
        !after_pending_offline
            .published
            .playlists
            .values()
            .any(|playlist| playlist.name == PENDING_OFFLINE),
        "remote has no pending offline playlist yet"
    );
    let still_local = b
        .playlists()
        .into_iter()
        .find(|playlist| playlist.id == pending.to_string())
        .expect("pending playlist still visible locally");
    assert_eq!(still_local.member_count, 1);

    // Reconnect: B publishes the pending playlist and both clients converge.
    b.transport.set_online(true);
    world.sync_both(tolerate);
    let final_remote = world.remote();
    let pending_remote = final_remote
        .published
        .playlists
        .values()
        .find(|playlist| playlist.name == PENDING_OFFLINE)
        .expect("remote has the pending offline playlist after reconnect");
    assert_eq!(
        songs_of_playlist(&final_remote, PlaylistId::from_uuid(pending_remote.id)),
        BTreeSet::from([mp3.as_uuid()]),
        "pending playlist has exactly its member"
    );
    for (label, client) in [("B", world.b()), ("C", world.c())] {
        let view = client
            .playlists()
            .into_iter()
            .find(|playlist| playlist.name == PENDING_OFFLINE)
            .unwrap_or_else(|| panic!("{label}: Pending Offline playlist missing"));
        assert_eq!(view.member_count, 1);
        let members: Vec<String> = client
            .playlist_members(PlaylistId::from_uuid(pending_remote.id))
            .into_iter()
            .map(|song| song.id)
            .collect();
        assert_eq!(members, vec![mp3.to_string()], "{label}: pending member");
        let state = PublishedState::from_client(client);
        state.assert_matches(
            &final_remote.published,
            tolerate,
            &format!("{label} after pending offline edit synced"),
        );
    }
    let converged = world.b().sync_round();
    assert!(is_converged(&converged), "B converged after pending edit");
    assert_eq!(
        converged.pending_candidates, 0,
        "no pending candidates remain"
    );
    println!(
        "[three-clients] second disconnect: offline playback verified and pending edit \
         published at version {}",
        final_remote.version
    );
}

fn playlist_id_by_name(client: &TestClient, name: &str) -> PlaylistId {
    let view = client
        .playlists()
        .into_iter()
        .find(|playlist| playlist.name == name)
        .unwrap_or_else(|| panic!("{}: playlist '{name}' missing", client.label));
    view.id
        .parse()
        .unwrap_or_else(|_| panic!("{}: playlist id is not a UUID", client.label))
}

fn songs_of_playlist(remote: &RemoteSummary, playlist: PlaylistId) -> BTreeSet<Uuid> {
    remote
        .published
        .members
        .values()
        .filter(|member| member.playlist == playlist.as_uuid())
        .map(|member| member.song)
        .collect()
}

fn members_for_song(remote: &RemoteSummary, playlist: PlaylistId, song: Uuid) -> usize {
    remote
        .published
        .members
        .values()
        .filter(|member| member.playlist == playlist.as_uuid() && member.song == song)
        .count()
}

fn members_count(remote: &RemoteSummary, playlist: PlaylistId) -> usize {
    remote
        .published
        .members
        .values()
        .filter(|member| member.playlist == playlist.as_uuid())
        .count()
}
