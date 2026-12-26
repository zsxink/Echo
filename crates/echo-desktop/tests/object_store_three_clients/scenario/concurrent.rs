//! Phase 4: after reconnecting, B and C concurrently import the same new
//! audio file under distinct local UUIDs, trigger sync at the same time, and
//! converge on one shared song with one uploaded original and one claim.

use super::World;
use crate::client::{failure_kind, is_converged, outcome_label};
use crate::summary::{PublishedState, RemoteSummary};
use echo_core::application::ports::object_store::claims::ClaimStore;
use echo_core::application::ports::object_store::maintenance::MaintenanceStore;
use echo_core::application::ports::object_store::StoreError;
use echo_core::domain::object_store::identity::{Basis, Status};
use echo_core::domain::object_store::{claim_key, ClaimState, Digest, Resource, ResourceKind};
use echo_desktop::runtime::object_store::RoundOutcome;
use std::collections::BTreeSet;
use uuid::Uuid;

const B_SIDE: &str = "B Side";
const C_SIDE: &str = "C Side";
const NEW_PATH: &str = "Echo Fixtures/Echo Fixtures - M4A Tone.m4a";

#[allow(clippy::too_many_lines)] // One ordered concurrent-import verification.
pub fn run(world: &mut World) {
    let seed = world.seed();
    let flac = seed.flac;
    let ogg = seed.ogg;

    // Independent playlist edits by both clients before the concurrent import.
    let b = world.b();
    let b_side = b.create_playlist(B_SIDE);
    b.add_to_playlists(flac, &[b_side]);
    let c = world.c();
    let c_side = c.create_playlist(C_SIDE);
    c.add_to_playlists(ogg, &[c_side]);
    world.sync_both(&BTreeSet::new());

    // Same new audio bytes, two distinct local UUIDs.
    let new_bytes = crate::client::fixture_bytes("tone-short.m4a");
    let new_digest = Digest::of(&new_bytes);
    let new_len = u64::try_from(new_bytes.len()).expect("new fixture length fits in u64");
    let b_local = world.b().import_audio("m4a", "tone-short.m4a");
    let c_local = world.c().import_audio("m4a", "tone-short.m4a");
    assert_ne!(
        b_local, c_local,
        "each client owns a distinct local song UUID"
    );
    assert_eq!(world.b().audio_bytes(b_local), new_bytes);
    assert_eq!(world.c().audio_bytes(c_local), new_bytes);
    let b_added_at = world.b().song_record(b_local).added_at;
    let c_added_at = world.c().song_record(c_local).added_at;
    assert!(b_added_at > 0 && c_added_at > 0);
    world.b().add_to_playlists(b_local, &[b_side]);
    world.c().add_to_playlists(c_local, &[c_side]);

    // Trigger both sync rounds concurrently: both runtimes spawn their own
    // round worker at the same instant.
    world.b().transport.stats().reset();
    world.c().transport.stats().reset();
    let (b_first, c_first) = std::thread::scope(|scope| {
        let b_handle = scope.spawn(|| {
            let client = world.b();
            client.sync_now();
            client.wait_round()
        });
        let c_handle = scope.spawn(|| {
            let client = world.c();
            client.sync_now();
            client.wait_round()
        });
        (
            b_handle.join().expect("B concurrent sync thread"),
            c_handle.join().expect("C concurrent sync thread"),
        )
    });
    for (label, round) in [("B", &b_first), ("C", &c_first)] {
        assert!(
            matches!(
                round.outcome,
                RoundOutcome::Synced { .. } | RoundOutcome::Pending
            ),
            "{label}: concurrent round must sync or wait, got {}",
            outcome_label(&round.outcome)
        );
        assert_ne!(
            failure_kind(round),
            Some(echo_desktop::runtime::object_store::FailureKind::Conflict),
            "{label}: concurrent import must not end in a conflict"
        );
    }
    println!(
        "[three-clients] concurrent first rounds: B={} C={}",
        outcome_label(&b_first.outcome),
        outcome_label(&c_first.outcome),
    );

    // Converge: repeat rounds until both clients are synced and match one
    // single shared song for the new audio digest.
    let sync_client = world.env.sync_client(&world.store_prefix);
    let mut shared = None;
    let mut remote = RemoteSummary::load(&sync_client);
    for _ in 0..12 {
        let b_round = world.b().sync_round();
        let c_round = world.c().sync_round();
        remote = RemoteSummary::load(&sync_client);
        let new_songs: Vec<Uuid> = remote
            .published
            .songs
            .values()
            .filter(|song| song.audio_digest == new_digest)
            .map(|song| song.shared)
            .collect();
        if new_songs.len() == 1
            && is_converged(&b_round)
            && is_converged(&c_round)
            && PublishedState::from_client(world.b())
                .matches_tolerant(&remote.published, &new_songs.iter().copied().collect())
            && PublishedState::from_client(world.c())
                .matches_tolerant(&remote.published, &new_songs.iter().copied().collect())
        {
            shared = Some(new_songs[0]);
            break;
        }
        println!(
            "[three-clients] concurrent converge retry: B={} C={} new_songs={}",
            outcome_label(&b_round.outcome),
            outcome_label(&c_round.outcome),
            new_songs.len(),
        );
    }
    let shared = shared.unwrap_or_else(|| {
        panic!(
            "concurrent import did not converge to one shared song: new_songs={}",
            remote
                .published
                .songs
                .values()
                .filter(|song| song.audio_digest == new_digest)
                .count()
        )
    });
    let tolerate = BTreeSet::from([shared]);

    // Exactly one guarded original transfer happened across both clients.
    let (b_calls, b_bytes) = world.b().transport.stats().for_digest(new_digest);
    let (c_calls, c_bytes) = world.c().transport.stats().for_digest(new_digest);
    assert_eq!(
        b_calls + c_calls,
        1,
        "only one writer uploads the new audio original (B={b_calls} C={c_calls})"
    );
    assert_eq!(
        b_bytes + c_bytes,
        new_len,
        "uploaded bytes equal one original"
    );

    // Remote catalog: one song, one audio resource pointing at it.
    let remote_song = remote
        .published
        .songs
        .get(&shared)
        .expect("remote new song");
    assert_eq!(remote_song.audio_digest, new_digest);
    assert_eq!(remote_song.audio_len, new_len);
    assert_eq!(remote_song.path, NEW_PATH);
    let resource = remote
        .resource_records
        .get(&new_digest)
        .expect("remote audio resource for the new song");
    assert_eq!(resource.kind, ResourceKind::Audio);
    assert_eq!(resource.byte_len, new_len);
    assert_eq!(resource.songs, vec![shared]);

    // Both local UUIDs are retained and mapped to the single shared UUID.
    let b_mapping = world
        .b()
        .identity_map()
        .by_local(b_local.as_uuid())
        .copied()
        .expect("B mapping for the concurrent import");
    let c_mapping = world
        .c()
        .identity_map()
        .by_local(c_local.as_uuid())
        .copied()
        .expect("C mapping for the concurrent import");
    for (label, mapping) in [("B", &b_mapping), ("C", &c_mapping)] {
        assert_eq!(
            mapping.shared, shared,
            "{label}: maps to the one shared song"
        );
        assert_eq!(mapping.status, Status::Confirmed);
        assert_eq!(mapping.audio.digest, new_digest);
        assert_eq!(mapping.audio.byte_len, new_len);
    }
    let (
        winner_label,
        winner,
        winner_local,
        winner_basis,
        loser_label,
        loser,
        loser_local,
        loser_basis,
    ) = if shared == b_local.as_uuid() {
        (
            "B",
            world.b(),
            b_local,
            Basis::LocalCreation,
            "C",
            world.c(),
            c_local,
            Basis::UniqueAudio,
        )
    } else {
        assert_eq!(
            shared,
            c_local.as_uuid(),
            "the winner's local UUID becomes the shared song UUID"
        );
        (
            "C",
            world.c(),
            c_local,
            Basis::LocalCreation,
            "B",
            world.b(),
            b_local,
            Basis::UniqueAudio,
        )
    };
    assert_eq!(
        b_mapping.basis,
        if winner_label == "B" {
            winner_basis
        } else {
            loser_basis
        }
    );
    assert_eq!(
        c_mapping.basis,
        if winner_label == "C" {
            winner_basis
        } else {
            loser_basis
        }
    );
    assert_eq!(winner.song_record(winner_local).song_uuid, shared);
    assert_eq!(
        winner.song_record(winner_local).added_at,
        remote_song.added_at,
        "{winner_label}: winner's added_at is the shared added_at"
    );
    assert_eq!(
        loser.song_record(loser_local).song_uuid,
        loser_local.as_uuid(),
        "{loser_label}: losing local UUID is retained"
    );
    let loser_added_at = if winner_label == "B" {
        c_added_at
    } else {
        b_added_at
    };
    assert_eq!(
        loser.song_record(loser_local).added_at,
        loser_added_at,
        "{loser_label}: loser keeps its own local added_at"
    );

    // Both clients see four songs, the new one playable and searchable, and
    // both independent playlist edits survive on both sides.
    for (label, client) in [("B", world.b()), ("C", world.c())] {
        let songs = client.all_songs();
        assert_eq!(
            songs.len(),
            4,
            "{label}: four songs after concurrent import"
        );
        let local = if label == "B" { b_local } else { c_local };
        assert_eq!(client.audio_bytes(local), new_bytes);
        assert_eq!(
            client.relative_path(local),
            "media/Echo Fixtures/Echo Fixtures - M4A Tone.m4a"
        );
        let detail = client.song_detail(local);
        assert_eq!(detail.title.as_deref(), Some("M4A Tone"));
        assert_eq!(detail.availability, "available");
        assert_eq!(
            client.search("Echo").len(),
            4,
            "{label}: search finds the new song"
        );
        let b_members = client.playlist_members(b_side);
        assert_eq!(b_members.len(), 2, "{label}: B Side has two members");
        let c_members = client.playlist_members(c_side);
        assert_eq!(c_members.len(), 2, "{label}: C Side has two members");
    }
    let b_view_members: Vec<String> = world
        .b()
        .playlist_members(b_side)
        .into_iter()
        .map(|v| v.id)
        .collect();
    assert!(b_view_members.contains(&b_local.to_string()));
    assert!(b_view_members.contains(&flac.to_string()));
    let c_view_members: Vec<String> = world
        .c()
        .playlist_members(c_side)
        .into_iter()
        .map(|v| v.id)
        .collect();
    assert!(c_view_members.contains(&c_local.to_string()));
    assert!(c_view_members.contains(&ogg.to_string()));
    let b_side_remote = remote
        .published
        .playlists
        .get(&b_side.as_uuid())
        .expect("remote B Side");
    assert_eq!(b_side_remote.name, B_SIDE);
    let c_side_remote = remote
        .published
        .playlists
        .get(&c_side.as_uuid())
        .expect("remote C Side");
    assert_eq!(c_side_remote.name, C_SIDE);
    let b_side_songs: BTreeSet<Uuid> = remote
        .published
        .members
        .values()
        .filter(|member| member.playlist == b_side.as_uuid())
        .map(|member| member.song)
        .collect();
    assert_eq!(
        b_side_songs,
        BTreeSet::from([flac.as_uuid(), shared]),
        "remote B Side members"
    );
    let c_side_songs: BTreeSet<Uuid> = remote
        .published
        .members
        .values()
        .filter(|member| member.playlist == c_side.as_uuid())
        .map(|member| member.song)
        .collect();
    assert_eq!(
        c_side_songs,
        BTreeSet::from([ogg.as_uuid(), shared]),
        "remote C Side members"
    );

    // The claim belongs to the client whose guarded upload actually stored the
    // original; that uploader is not necessarily the local-creation winner of
    // the shared song UUID.
    let (uploader_label, uploader_writer) = if b_calls == 1 {
        ("B", world.b().writer_id())
    } else {
        ("C", world.c().writer_id())
    };
    check_claim(
        world,
        &remote,
        resource,
        new_digest,
        new_len,
        uploader_label,
        uploader_writer,
        shared,
    );

    // Logical comparison: winner matches the remote exactly, the loser only
    // differs in the tolerated local `added_at` of its retained song record.
    for (label, client) in [("B", world.b()), ("C", world.c())] {
        let state = PublishedState::from_client(client);
        state.assert_matches(
            &remote.published,
            &tolerate,
            &format!("{label} after concurrent import"),
        );
    }
    PublishedState::from_client(winner).assert_matches(
        &remote.published,
        &BTreeSet::new(),
        &format!("{winner_label} winner exact"),
    );
    PublishedState::from_client(loser).assert_matches(
        &remote.published,
        &tolerate,
        &format!("{loser_label} loser tolerant"),
    );
    println!(
        "[three-clients] concurrent import: shared_song={} audio={} winner={} loser_local={} \
         upload_calls={} upload_bytes={}",
        crate::summary::short(shared),
        crate::summary::short_digest(&new_digest),
        winner_label,
        crate::summary::short(loser_local.as_uuid()),
        b_calls + c_calls,
        b_bytes + c_bytes,
    );
    world.shared_new = Some(shared);
}

#[allow(clippy::too_many_arguments)]
fn check_claim(
    world: &World,
    remote: &RemoteSummary,
    resource: &Resource,
    digest: Digest,
    new_len: u64,
    uploader_label: &str,
    uploader_writer: Uuid,
    shared: Uuid,
) {
    let sync = world.env.sync_client(&world.store_prefix);
    let observed = ClaimStore::read_claim(&sync, remote.resource_space_id, digest)
        .expect("read claim with the sync credential")
        .expect("claim record exists for the concurrently imported audio");
    let claim = &observed.claim;
    assert!(
        claim.matches_resource(remote.library_id, resource),
        "claim must describe the shared resource"
    );
    assert_eq!(claim.byte_len, new_len);
    assert_eq!(
        claim.writer_id, uploader_writer,
        "claim is owned by the uploading client"
    );
    assert!(
        matches!(claim.state, ClaimState::Complete { .. }),
        "claim is complete after publication"
    );
    let original = ClaimStore::head_original(&sync, resource)
        .expect("head the final original")
        .expect("final original exists");
    assert_eq!(original.byte_len, new_len);
    assert_eq!(
        claim.completion_etag(),
        Some(original.token.as_str()),
        "completion etag matches the final object"
    );
    let claim_object = claim_key(remote.resource_space_id, digest);
    let admin = world.env.admin_client(&world.store_prefix);
    let objects = MaintenanceStore::list_objects(&admin, "").expect("list prefix objects");
    let claim_listed = objects.iter().find(|object| object.key == claim_object);
    assert!(
        claim_listed.is_some(),
        "claim object is listed under the prefix"
    );
    let blob_listed = objects
        .iter()
        .find(|object| object.key == resource.key())
        .expect("audio original is listed under the prefix");
    assert_eq!(blob_listed.byte_len, new_len);

    // The ordinary sync credential cannot delete the claim record; the admin
    // cleanup credential removes it at the end (asserted by CleanupGuard).
    let mut fresh = world.env.sync_client(&world.store_prefix);
    fresh
        .verify_conditions()
        .expect("sync credential passes the condition probe");
    let denied =
        ClaimStore::delete_claim(&fresh, remote.resource_space_id, digest, &observed.token);
    assert_eq!(
        denied,
        Err(StoreError::Denied),
        "ordinary sync credential must not delete claims"
    );
    println!(
        "[three-clients] claims: claim={} state=complete owner={} shared_song={} \
         original_bytes={} sync_delete=denied admin_cleanup=deferred",
        crate::summary::short_digest(&digest),
        uploader_label,
        crate::summary::short(shared),
        original.byte_len,
    );
}
