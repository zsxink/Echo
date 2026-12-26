//! Phase 3: B edits a playlist while offline; the change is invisible to the
//! remote until reconnection, then propagates to the remote and to C.

use super::World;
use crate::client::{failure_kind, is_converged, outcome_label};
use crate::summary::PublishedState;
use echo_desktop::runtime::object_store::FailureKind;
use std::collections::BTreeSet;

pub const RENAMED_EMPTY: &str = "Empty Mix Offline";

#[allow(clippy::too_many_lines)] // One ordered offline playlist edit scenario.
pub fn run(world: &World) {
    let seed = world.seed();
    let empty_mix = seed.empty_mix;
    let flac = seed.flac;
    let remote_before = world.remote();
    assert_eq!(remote_before.version, world.seed_remote().version);

    // B is offline: real local playlist edits must succeed locally and stay
    // pending until reconnection.
    let b = world.b();
    b.rename_playlist(empty_mix, RENAMED_EMPTY);
    b.add_to_playlists(flac, &[empty_mix]);
    b.flush();

    let local = b
        .playlists()
        .into_iter()
        .find(|playlist| playlist.id == empty_mix.to_string())
        .expect("B: renamed playlist present locally");
    assert_eq!(local.name, RENAMED_EMPTY);
    assert_eq!(local.member_count, 1);
    let members: Vec<String> = b
        .playlist_members(empty_mix)
        .into_iter()
        .map(|view| view.id)
        .collect();
    assert_eq!(members, vec![flac.to_string()]);
    assert_eq!(b.search("Echo").len(), 3, "B offline search unaffected");

    let remote_after_edit = world.remote();
    assert_eq!(
        remote_after_edit.version, remote_before.version,
        "offline edits must not reach the remote"
    );
    let remote_playlist = remote_after_edit
        .published
        .playlists
        .get(&empty_mix.as_uuid())
        .expect("remote Empty Mix playlist");
    assert_eq!(remote_playlist.name, "Empty Mix");
    assert!(
        !remote_after_edit
            .published
            .members
            .values()
            .any(|member| member.playlist == empty_mix.as_uuid()),
        "remote Empty Mix must still be empty"
    );

    let offline_round = b.sync_round();
    assert_eq!(
        failure_kind(&offline_round),
        Some(FailureKind::Network),
        "B offline round must fail with network, got {}",
        outcome_label(&offline_round.outcome)
    );
    assert!(
        offline_round.pending_candidates > 0,
        "B offline round must retain pending local candidates"
    );

    // Reconnect B alone: the edit is published while C is still offline.
    b.transport.set_online(true);
    let b_round = b.wait_for_synced(10);
    assert!(
        is_converged(&b_round),
        "B reconnected round must converge: {}",
        outcome_label(&b_round.outcome)
    );
    let remote_published = world.remote();
    assert!(
        remote_published.version > remote_before.version,
        "reconnecting B publishes its pending edit"
    );
    let remote_playlist = remote_published
        .published
        .playlists
        .get(&empty_mix.as_uuid())
        .expect("remote playlist after rename");
    assert_eq!(remote_playlist.name, RENAMED_EMPTY);
    assert_eq!(
        remote_playlist.created_at,
        world
            .seed_published()
            .playlists
            .get(&empty_mix.as_uuid())
            .and_then(|playlist| playlist.created_at),
        "rename must preserve created_at"
    );
    let remote_members: Vec<_> = remote_published
        .published
        .members
        .values()
        .filter(|member| member.playlist == empty_mix.as_uuid())
        .collect();
    assert_eq!(remote_members.len(), 1, "renamed playlist has one member");
    assert_eq!(remote_members[0].song, flac.as_uuid());

    // Reconnect C: it observes B's published edit and converges.
    world.c().transport.set_online(true);
    world.sync_both(&BTreeSet::new());
    for (label, client) in [("B", world.b()), ("C", world.c())] {
        let view = client
            .playlists()
            .into_iter()
            .find(|playlist| playlist.id == empty_mix.to_string())
            .unwrap_or_else(|| panic!("{label}: renamed playlist missing"));
        assert_eq!(
            view.name, RENAMED_EMPTY,
            "{label}: renamed playlist visible"
        );
        assert_eq!(view.member_count, 1, "{label}: new member visible");
        let members: Vec<String> = client
            .playlist_members(empty_mix)
            .into_iter()
            .map(|view| view.id)
            .collect();
        assert_eq!(members, vec![flac.to_string()], "{label}: member list");
    }
    let remote_final = world.remote();
    for (label, client) in [("B", world.b()), ("C", world.c())] {
        let state = PublishedState::from_client(client);
        state.assert_matches(
            &remote_final.published,
            &BTreeSet::new(),
            &format!("{label} after offline playlist edit"),
        );
    }
    println!(
        "[three-clients] offline playlist edit propagated: version {} -> {} members={}",
        remote_before.version,
        remote_final.version,
        remote_members.len()
    );
}
