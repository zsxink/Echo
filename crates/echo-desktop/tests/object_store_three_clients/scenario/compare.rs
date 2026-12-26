//! Phase 6: compare per-song logical digests and relations across A's
//! published seed, the final remote catalog, and B's and C's local
//! directories and SQLite projections.

use super::seed::{OVERLAY_TITLE, PLAIN_LYRICS, TIMED_LYRICS};
use super::World;
use crate::client::fixture_bytes;
use crate::summary::{short, ProjectionSummary, PublishedState};
use echo_core::domain::ids::{PlaylistId, SongId};
use echo_core::domain::object_store::{Digest, Mode, Outcome};
use std::collections::BTreeSet;
use uuid::Uuid;

const NEW_PATH: &str = "Echo Fixtures/Echo Fixtures - M4A Tone.m4a";

#[allow(clippy::too_many_lines)] // One ordered final comparison across all three clients.
pub fn run(world: &World) {
    let seed = world.seed();
    let tolerate = world.tolerate();
    let shared_new = world.shared_new.expect("concurrent phase");
    let remote = world.remote();
    let b_pub = PublishedState::from_client(world.b());
    let c_pub = PublishedState::from_client(world.c());
    let b_proj = ProjectionSummary::capture(world.b());
    let c_proj = ProjectionSummary::capture(world.c());

    // Remote catalog shape: initial publish complete, no tombstones or
    // artist covers, one latest receipt per writer.
    assert_eq!(remote.mode, Mode::Normal);
    assert!(remote.initial_complete);
    assert_eq!(remote.tombstones, 0);
    assert_eq!(remote.artist_covers, 0);
    assert_eq!(remote.published.songs.len(), 4);
    assert_eq!(remote.published.favorites.len(), 1);
    assert_eq!(remote.published.overlays.len(), 2);
    assert_eq!(remote.published.playlists.len(), 5);
    assert_eq!(remote.published.members.len(), 10);
    assert_eq!(remote.published.stats.len(), 2);
    assert_eq!(remote.published.resources.len(), 7);
    assert_eq!(remote.receipts.len(), 3);
    let writers: BTreeSet<Uuid> = remote
        .receipts
        .iter()
        .map(|receipt| receipt.writer)
        .collect();
    assert_eq!(
        writers,
        BTreeSet::from([
            world.a_writer(),
            world.b().writer_id(),
            world.c().writer_id()
        ])
    );
    assert!(remote
        .receipts
        .iter()
        .all(|receipt| receipt.result == Outcome::Applied));

    // A's published seed content is preserved: songs, favorite, overlays,
    // Road Trip playlist + members, and the renamed Empty Mix metadata.
    let seed_pub = world.seed_published();
    for (id, song) in &seed_pub.songs {
        assert_eq!(
            remote.published.songs.get(id),
            Some(song),
            "seed song {} changed on the remote",
            short(*id)
        );
    }
    for (id, liked) in &seed_pub.favorites {
        assert_eq!(remote.published.favorites.get(id), Some(liked));
    }
    for (id, overlay) in &seed_pub.overlays {
        assert_eq!(
            remote.published.overlays.get(id),
            Some(overlay),
            "seed overlay {} changed",
            short(*id)
        );
    }
    let road_trip = seed.road_trip.as_uuid();
    assert_eq!(
        remote.published.playlists.get(&road_trip),
        seed_pub.playlists.get(&road_trip),
        "Road Trip playlist unchanged"
    );
    for member in seed_pub
        .members
        .values()
        .filter(|member| member.playlist == road_trip)
    {
        assert_eq!(
            remote.published.members.get(&member.id),
            Some(member),
            "Road Trip member {} changed",
            short(member.id)
        );
    }
    let empty = remote
        .published
        .playlists
        .get(&seed.empty_mix.as_uuid())
        .expect("remote Empty Mix playlist");
    let seed_empty = seed_pub
        .playlists
        .get(&seed.empty_mix.as_uuid())
        .expect("seed Empty Mix playlist");
    assert_eq!(empty.name, super::edits::RENAMED_EMPTY);
    assert_eq!(
        empty.created_at, seed_empty.created_at,
        "Empty Mix created_at preserved"
    );
    assert_eq!(empty.cover, seed_empty.cover, "Empty Mix cover preserved");
    assert_eq!(
        songs_of(&remote, seed.empty_mix),
        BTreeSet::from([seed.flac.as_uuid()])
    );

    // Statistics: flac 1 from B, mp3 3 from A(2) + C(1).
    assert_eq!(remote.published.stats.get(&seed.flac.as_uuid()), Some(&1));
    assert_eq!(
        remote.counters_for(seed.flac.as_uuid()),
        vec![(world.b().writer_id(), 1)]
    );
    assert_eq!(remote.published.stats.get(&seed.mp3.as_uuid()), Some(&3));
    let mut mp3_counters = remote.counters_for(seed.mp3.as_uuid());
    mp3_counters.sort_unstable();
    let mut expected_counters = vec![(world.a_writer(), 2), (world.c().writer_id(), 1)];
    expected_counters.sort_unstable();
    assert_eq!(mp3_counters, expected_counters);

    // New concurrent song: one shared song with the fixture bytes.
    let new_bytes = fixture_bytes("tone-short.m4a");
    let new_digest = Digest::of(&new_bytes);
    let new_song = remote
        .published
        .songs
        .get(&shared_new)
        .expect("remote concurrent song");
    assert_eq!(new_song.audio_digest, new_digest);
    assert_eq!(
        new_song.audio_len,
        u64::try_from(new_bytes.len()).expect("len fits")
    );
    assert_eq!(new_song.path, NEW_PATH);

    // B and C local directories match the remote and each other; the winner
    // matches exactly, the loser only tolerates its retained local added_at.
    b_pub.assert_matches(&remote.published, &tolerate, "B final vs remote");
    c_pub.assert_matches(&remote.published, &tolerate, "C final vs remote");
    let b_map = world.b().identity_map();
    let c_map = world.c().identity_map();
    let b_local_new = b_map
        .by_shared(shared_new)
        .expect("B mapping for concurrent song")
        .local;
    let c_local_new = c_map
        .by_shared(shared_new)
        .expect("C mapping for concurrent song")
        .local;
    assert_ne!(b_local_new, c_local_new, "both local UUIDs are retained");
    let b_is_winner = b_local_new == shared_new;
    assert!(
        b_is_winner || c_local_new == shared_new,
        "exactly one local UUID equals the shared song UUID"
    );
    let (
        winner_label,
        winner,
        winner_local,
        winner_pub,
        loser_label,
        loser,
        loser_local,
        loser_pub,
    ) = if b_is_winner {
        (
            "B",
            world.b(),
            b_local_new,
            &b_pub,
            "C",
            world.c(),
            c_local_new,
            &c_pub,
        )
    } else {
        (
            "C",
            world.c(),
            c_local_new,
            &c_pub,
            "B",
            world.b(),
            b_local_new,
            &b_pub,
        )
    };
    assert_eq!(winner_local, shared_new);
    assert_ne!(loser_local, shared_new);
    winner_pub.assert_matches(&remote.published, &BTreeSet::new(), "winner exact");
    loser_pub.assert_matches(&remote.published, &tolerate, "loser tolerant");
    let winner_record = winner.song_record(SongId::from_uuid(winner_local));
    assert_eq!(winner_record.song_uuid, shared_new);
    assert_eq!(winner_record.added_at, new_song.added_at);
    let loser_record = loser.song_record(SongId::from_uuid(loser_local));
    assert_eq!(
        loser_record.song_uuid, loser_local,
        "loser local UUID retained"
    );
    assert!(
        loser_record.added_at > 0,
        "loser keeps a real local added_at"
    );
    assert_eq!(
        loser.audio_bytes(SongId::from_uuid(loser_local)),
        new_bytes,
        "loser audio bytes intact"
    );
    println!(
        "[three-clients] final logical compare: winner={winner_label} loser={loser_label} \
         shared_song={} loser_local={}",
        short(shared_new),
        short(loser_local)
    );

    // B and C SQLite projections are identical.
    assert_eq!(
        b_proj, c_proj,
        "B and C SQLite projections must be identical"
    );

    // Projection vs remote logical relations.
    for (label, projection) in [("B", &b_proj), ("C", &c_proj)] {
        assert_eq!(projection.songs.len(), 4, "{label}: four projected songs");
        for (shared, song_proj) in &projection.songs {
            let remote_song = remote.published.songs.get(shared).unwrap_or_else(|| {
                panic!("{label}: projected song {} not on remote", short(*shared))
            });
            let overlay = remote.published.overlays.get(shared);
            let expected_title = overlay
                .and_then(|value| value.title.clone())
                .or_else(|| remote_song.title.clone());
            let expected_artist = overlay
                .and_then(|value| value.artist.clone())
                .or_else(|| remote_song.artist.clone());
            let expected_album = overlay
                .and_then(|value| value.album.clone())
                .or_else(|| remote_song.album.clone());
            let expected_favorite = remote
                .published
                .favorites
                .get(shared)
                .copied()
                .unwrap_or(false);
            let expected_plays = remote.published.stats.get(shared).copied().unwrap_or(0);
            assert_eq!(
                song_proj.view.availability, "available",
                "{label}: availability"
            );
            assert_eq!(
                song_proj.view.relative_path,
                format!("media/{}", remote_song.path),
                "{label}: local media path for {}",
                short(*shared)
            );
            assert_eq!(song_proj.detail.relative_path, song_proj.view.relative_path);
            assert_eq!(
                song_proj.view.favorite, expected_favorite,
                "{label}: favorite"
            );
            assert_eq!(song_proj.detail.favorite, expected_favorite);
            assert_eq!(
                song_proj.view.play_count, expected_plays,
                "{label}: play count"
            );
            assert_eq!(song_proj.detail.play_count, expected_plays);
            assert_eq!(
                song_proj.detail.title, expected_title,
                "{label}: effective title"
            );
            assert_eq!(song_proj.detail.artist, expected_artist);
            assert_eq!(song_proj.detail.album, expected_album);
            assert_eq!(song_proj.detail.availability, "available");
            assert_eq!(
                song_proj.detail.has_cover,
                *shared == seed.flac.as_uuid(),
                "{label}: cover"
            );
            let expects_lyrics = overlay.and_then(|value| value.lyrics).is_some();
            assert_eq!(
                song_proj.detail.lyrics,
                if expects_lyrics { "Override" } else { "None" },
                "{label}: detail lyrics source for {}",
                short(*shared)
            );
            assert_eq!(song_proj.lyrics.source.is_some(), expects_lyrics);
        }
        // Explicit lyrics content for the two overridden songs.
        let mp3 = &projection.songs[&seed.mp3.as_uuid()].lyrics;
        assert_eq!(mp3.source.as_deref(), Some("override"));
        assert!(mp3.timed);
        assert_eq!(mp3.lines.len(), TIMED_LYRICS.lines().count());
        assert_eq!(mp3.lines[0], (0.5, "First line".to_owned()));
        assert_eq!(mp3.lines[1], (0.8, "Second line".to_owned()));
        let ogg = &projection.songs[&seed.ogg.as_uuid()].lyrics;
        assert_eq!(ogg.source.as_deref(), Some("override"));
        assert!(!ogg.timed);
        assert_eq!(ogg.plain_text, PLAIN_LYRICS.trim_end());
        assert_eq!(
            projection.songs[&seed.mp3.as_uuid()]
                .detail
                .title
                .as_deref(),
            Some(OVERLAY_TITLE)
        );
        let flac_lyrics = &projection.songs[&seed.flac.as_uuid()].lyrics;
        assert_eq!(flac_lyrics.source, None);
        assert!(flac_lyrics.lines.is_empty());
        let new_lyrics = &projection.songs[&shared_new].lyrics;
        assert_eq!(new_lyrics.source, None);

        // Playlists and members.
        assert_eq!(projection.playlists.len(), 5, "{label}: five playlists");
        for (playlist_id, playlist) in &remote.published.playlists {
            let projected = projection.playlists.get(playlist_id).unwrap_or_else(|| {
                panic!(
                    "{label}: playlist {} missing from projection",
                    short(*playlist_id)
                )
            });
            let remote_members = songs_of(&remote, PlaylistId::from_uuid(*playlist_id));
            let projected_members: BTreeSet<Uuid> = projected.members.iter().copied().collect();
            assert_eq!(projected.name, playlist.name, "{label}: playlist name");
            assert_eq!(
                projected.member_count,
                remote_members.len(),
                "{label}: playlist count"
            );
            assert_eq!(
                projected_members, remote_members,
                "{label}: playlist member set"
            );
            assert_eq!(
                projected.members.len(),
                remote_members.len(),
                "{label}: no duplicate members"
            );
            assert_eq!(projected.has_custom_cover, playlist.cover.is_some());
            assert_eq!(
                projected.cover_key.is_some(),
                playlist.cover.is_some() || projected.automatic_cover_key.is_some(),
                "{label}: effective cover key"
            );
        }
        // Road Trip order: newest first [mp3, ogg, flac].
        assert_eq!(
            projection.playlists[&road_trip].members,
            vec![seed.mp3.as_uuid(), seed.ogg.as_uuid(), seed.flac.as_uuid()],
            "{label}: Road Trip member order"
        );
        // Favorite and search relations.
        assert_eq!(projection.favorite_songs, vec![seed.flac.as_uuid()]);
        let mut all_shared: Vec<Uuid> = remote.published.songs.keys().copied().collect();
        all_shared.sort_unstable();
        assert_eq!(projection.search_echo, all_shared, "{label}: search Echo");
        assert_eq!(
            projection.search_fixture, all_shared,
            "{label}: search Fixture"
        );
    }

    world.seed_published().print_digest("A-published");
    remote.published.print_digest("remote-final");
    b_pub.print_digest("B-local-final");
    c_pub.print_digest("C-local-final");
    println!(
        "[three-clients] final compare ok: songs=4 favorites=1 overlays=2 playlists=5 members=10 \
         stats=2 resources=7 receipts=3",
    );
}

fn songs_of(remote: &crate::summary::RemoteSummary, playlist: PlaylistId) -> BTreeSet<Uuid> {
    remote
        .published
        .members
        .values()
        .filter(|member| member.playlist == playlist.as_uuid())
        .map(|member| member.song)
        .collect()
}
