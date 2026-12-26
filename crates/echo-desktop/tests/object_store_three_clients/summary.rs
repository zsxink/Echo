//! Logical per-song digests and projections used to compare the three clients
//! and the remote catalog. Everything printed is redacted: short UUID/digest
//! prefixes and logical media paths only.

use super::client::TestClient;
use echo_core::application::object_store::join::audio_mime;
use echo_core::application::object_store::Catalog;
use echo_core::domain::ids::{PlaylistId, SongId};
use echo_core::domain::object_store::identity::Status;
use echo_core::domain::object_store::{
    Digest, Mode, Outcome, Receipt, Record, Resource, ResourceKind,
};
use echo_desktop::ipc::dto::QualityTierDto;
use echo_object_store::S3Client;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Logical song view independent of the owning client's local UUID.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublishedSong {
    pub shared: Uuid,
    pub audio_digest: Digest,
    pub audio_len: u64,
    pub path: String,
    pub added_at: u64,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub lyrics: Option<Digest>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublishedOverlay {
    pub song: Uuid,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub lyrics: Option<Digest>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublishedPlaylist {
    pub id: Uuid,
    pub name: String,
    pub created_at: Option<u64>,
    pub cover: Option<Digest>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublishedMember {
    pub id: Uuid,
    pub playlist: Uuid,
    pub song: Uuid,
    pub append_key: u64,
    pub added_at: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublishedResource {
    pub digest: Digest,
    pub byte_len: u64,
    pub kind: ResourceKind,
    pub mime: String,
    pub songs: Vec<Uuid>,
}

/// Complete logical content of the shared library.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PublishedState {
    pub songs: BTreeMap<Uuid, PublishedSong>,
    pub favorites: BTreeMap<Uuid, bool>,
    pub overlays: BTreeMap<Uuid, PublishedOverlay>,
    pub playlists: BTreeMap<Uuid, PublishedPlaylist>,
    pub members: BTreeMap<Uuid, PublishedMember>,
    pub stats: BTreeMap<Uuid, u64>,
    pub resources: BTreeMap<Digest, PublishedResource>,
}

impl PublishedState {
    /// Derive the logical shared view from one client's verified directory.
    #[allow(clippy::too_many_lines)] // One ordered logical-state derivation.
    pub fn from_client(client: &TestClient) -> Self {
        let manifest = client.local_manifest();
        let identities = client.identity_map();
        let shared_of = |local: Uuid| -> Uuid {
            identities
                .by_local(local)
                .filter(|mapping| mapping.status == Status::Confirmed)
                .map_or(local, |mapping| mapping.shared)
        };
        let mut state = Self::default();
        let mut audio = BTreeMap::<Digest, (u64, String, BTreeSet<Uuid>)>::new();
        for (&local, song) in &manifest.songs {
            let shared = shared_of(local);
            let Some(evidence) = song.audio else {
                panic!(
                    "{}: local song has no verified audio evidence",
                    client.label
                );
            };
            let path = shared_path(song.record.media_path.as_str());
            let lyrics = lyrics_digest(manifest.overrides.get(&local));
            state.songs.insert(
                shared,
                PublishedSong {
                    shared,
                    audio_digest: evidence.digest,
                    audio_len: evidence.byte_len,
                    path,
                    added_at: song.record.added_at,
                    title: song.record.title.clone(),
                    artist: song.record.artist.clone(),
                    album: song.record.album.clone(),
                    lyrics,
                },
            );
            let mime = audio_mime(&song.record.media_path);
            let entry = audio
                .entry(evidence.digest)
                .or_insert_with(|| (evidence.byte_len, mime.clone(), BTreeSet::new()));
            assert_eq!(
                entry.0, evidence.byte_len,
                "{}: audio length drift",
                client.label
            );
            assert_eq!(entry.1, mime, "{}: audio mime drift", client.label);
            entry.2.insert(shared);
        }
        for (digest, (byte_len, mime, songs)) in audio {
            state.resources.insert(
                digest,
                PublishedResource {
                    digest,
                    byte_len,
                    kind: ResourceKind::Audio,
                    mime,
                    songs: songs.into_iter().collect(),
                },
            );
        }
        for (&local, favorite) in &manifest.favorites {
            state
                .favorites
                .insert(shared_of(local), favorite.is_favorite);
        }
        for (&local, overlay) in &manifest.overrides {
            let shared = shared_of(local);
            let lyrics = lyrics_digest(Some(overlay));
            state.overlays.insert(
                shared,
                PublishedOverlay {
                    song: shared,
                    title: overlay.title.clone(),
                    artist: overlay.artist.clone(),
                    album: overlay.album.clone(),
                    lyrics,
                },
            );
            if let (Some(text), Some(digest)) = (non_empty(overlay.lyrics_text.as_deref()), lyrics)
            {
                let byte_len = u64::try_from(text.len()).expect("lyrics length fits in u64");
                state.resources.insert(
                    digest,
                    PublishedResource {
                        digest,
                        byte_len,
                        kind: ResourceKind::Lyrics,
                        mime: "text/plain".into(),
                        songs: Vec::new(),
                    },
                );
            }
        }
        for (&id, playlist) in &manifest.playlists {
            let cover = playlist.cover_asset.as_ref().map(|asset| {
                let digest: Digest = asset
                    .content_hash
                    .parse()
                    .unwrap_or_else(|_| panic!("{}: invalid cover digest", client.label));
                state.resources.insert(
                    digest,
                    PublishedResource {
                        digest,
                        byte_len: asset.byte_len,
                        kind: ResourceKind::Image,
                        mime: asset.mime.clone(),
                        songs: Vec::new(),
                    },
                );
                digest
            });
            state.playlists.insert(
                id,
                PublishedPlaylist {
                    id,
                    name: playlist.display_name.clone(),
                    created_at: playlist.created_at,
                    cover,
                },
            );
        }
        for (&id, member) in &manifest.members {
            state.members.insert(
                id,
                PublishedMember {
                    id,
                    playlist: member.playlist_uuid,
                    song: shared_of(member.song_uuid),
                    append_key: member.position,
                    added_at: member.added_at,
                },
            );
        }
        for (&local, stats) in &manifest.stats {
            let total = stats.total();
            if total > 0 {
                state.stats.insert(shared_of(local), total);
            }
        }
        state
    }

    /// Compare with the remote state, optionally tolerating a different
    /// `added_at` for the named songs (the losing concurrent importer keeps
    /// its own local addition time by design).
    pub fn assert_matches(&self, other: &Self, tolerate_added_at: &BTreeSet<Uuid>, context: &str) {
        let left = self.without_tolerated_added_at(tolerate_added_at);
        let right = other.without_tolerated_added_at(tolerate_added_at);
        if left != right {
            let diff = describe_difference(&left, &right);
            panic!("{context}: logical state mismatch: {diff}");
        }
    }

    /// Whether both states match after normalizing the tolerated addition
    /// times.
    pub fn matches_tolerant(&self, other: &Self, tolerate_added_at: &BTreeSet<Uuid>) -> bool {
        self.without_tolerated_added_at(tolerate_added_at)
            == other.without_tolerated_added_at(tolerate_added_at)
    }

    fn without_tolerated_added_at(&self, tolerate_added_at: &BTreeSet<Uuid>) -> Self {
        let mut normalized = self.clone();
        for &shared in tolerate_added_at {
            let Some(song) = normalized.songs.get_mut(&shared) else {
                continue;
            };
            assert!(
                song.added_at > 0,
                "tolerated song {} must carry a real added_at",
                short(shared)
            );
            song.added_at = 0;
        }
        normalized
    }

    /// Redacted one-line-per-song digest used in the evidence output.
    pub fn print_digest(&self, label: &str) {
        println!(
            "[three-clients] {label}: songs={} favorites={} overlays={} playlists={} members={} \
             stats={} resources={}",
            self.songs.len(),
            self.favorites.len(),
            self.overlays.len(),
            self.playlists.len(),
            self.members.len(),
            self.stats.len(),
            self.resources.len(),
        );
        for (shared, song) in &self.songs {
            let lyrics = song
                .lyrics
                .map_or_else(|| "none".to_owned(), |d| short_digest(&d));
            println!(
                "[three-clients] {label}: song {} audio={}/{} path={} added_at={} \
                 title={} lyrics={}",
                short(*shared),
                short_digest(&song.audio_digest),
                song.audio_len,
                song.path,
                song.added_at,
                song.title.as_deref().unwrap_or("-"),
                lyrics,
            );
        }
        for (shared, overlay) in &self.overlays {
            println!(
                "[three-clients] {label}: overlay {} title={} lyrics={}",
                short(*shared),
                overlay.title.as_deref().unwrap_or("-"),
                overlay
                    .lyrics
                    .map_or_else(|| "none".to_owned(), |d| short_digest(&d)),
            );
        }
        for (id, playlist) in &self.playlists {
            let cover = playlist
                .cover
                .map_or_else(|| "none".to_owned(), |d| short_digest(&d));
            println!(
                "[three-clients] {label}: playlist {} name={} cover={}",
                short(*id),
                playlist.name,
                cover,
            );
        }
        for (song, total) in &self.stats {
            println!(
                "[three-clients] {label}: stats {} total={}",
                short(*song),
                total
            );
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReceiptSummary {
    pub writer: Uuid,
    pub batch_id: u64,
    pub result: Outcome,
    pub result_version: u64,
}

/// Remote head and catalog summary read with the sync credential.
#[derive(Clone, Debug)]
pub struct RemoteSummary {
    pub version: u64,
    pub generation: u64,
    pub library_id: Uuid,
    pub mode: Mode,
    pub resource_space_id: Uuid,
    pub initial_writer: Uuid,
    pub initial_complete: bool,
    pub initial_confirmed_batches: u64,
    pub receipts: Vec<ReceiptSummary>,
    pub tombstones: usize,
    pub artist_covers: usize,
    pub counters: BTreeMap<Uuid, Vec<(Uuid, u64)>>,
    pub resource_records: BTreeMap<Digest, Resource>,
    pub published: PublishedState,
}

impl RemoteSummary {
    #[allow(clippy::too_many_lines)] // One ordered remote catalog summary.
    pub fn load(client: &S3Client) -> Self {
        let catalog = Catalog::load(client).expect("load the remote catalog");
        let head = &catalog.snapshot().head;
        let mut published = PublishedState::default();
        let mut counters = BTreeMap::new();
        let mut resource_records = BTreeMap::new();
        let mut tombstones = 0;
        let mut artist_covers = 0;
        for record in catalog.records() {
            match record {
                Record::Resource { resource } => {
                    resource_records.insert(resource.digest, resource.clone());
                    published.resources.insert(
                        resource.digest,
                        PublishedResource {
                            digest: resource.digest,
                            byte_len: resource.byte_len,
                            kind: resource.kind,
                            mime: resource.mime.clone(),
                            songs: resource.songs.clone(),
                        },
                    );
                }
                Record::Playlist {
                    playlist_id,
                    name,
                    created_at,
                    cover,
                } => {
                    published.playlists.insert(
                        *playlist_id,
                        PublishedPlaylist {
                            id: *playlist_id,
                            name: name.clone(),
                            created_at: *created_at,
                            cover: *cover,
                        },
                    );
                }
                Record::Member {
                    member_id,
                    playlist_id,
                    song_id,
                    append_key,
                    added_at,
                    ..
                } => {
                    published.members.insert(
                        *member_id,
                        PublishedMember {
                            id: *member_id,
                            playlist: *playlist_id,
                            song: *song_id,
                            append_key: *append_key,
                            added_at: *added_at,
                        },
                    );
                }
                Record::Favorite { song_id, liked } => {
                    published.favorites.insert(*song_id, *liked);
                }
                Record::Overlay {
                    song_id,
                    title,
                    artist,
                    album,
                    lyrics,
                    ..
                } => {
                    published.overlays.insert(
                        *song_id,
                        PublishedOverlay {
                            song: *song_id,
                            title: title.clone(),
                            artist: artist.clone(),
                            album: album.clone(),
                            lyrics: *lyrics,
                        },
                    );
                }
                Record::Statistics {
                    song_id,
                    counters: list,
                } => {
                    let total = list.iter().map(|counter| counter.count).sum();
                    published.stats.insert(*song_id, total);
                    counters.insert(
                        *song_id,
                        list.iter()
                            .map(|counter| (counter.writer_id, counter.count))
                            .collect(),
                    );
                }
                Record::Song {
                    song_id,
                    audio,
                    path,
                    added_at,
                    title,
                    artist,
                    album,
                    lyrics,
                    cover,
                } => {
                    assert!(cover.is_none(), "unexpected song cover link in remote");
                    published.songs.insert(
                        *song_id,
                        PublishedSong {
                            shared: *song_id,
                            audio_digest: *audio,
                            audio_len: 0,
                            path: path.normalized().to_owned(),
                            added_at: *added_at,
                            title: title.clone(),
                            artist: artist.clone(),
                            album: album.clone(),
                            lyrics: *lyrics,
                        },
                    );
                }
                Record::Tombstone { .. } => tombstones += 1,
                Record::ArtistCover { .. } => artist_covers += 1,
            }
        }
        for song in published.songs.values_mut() {
            let resource = published
                .resources
                .get(&song.audio_digest)
                .unwrap_or_else(|| {
                    panic!("remote song {} has no audio resource", short(song.shared))
                });
            assert_eq!(resource.kind, ResourceKind::Audio);
            song.audio_len = resource.byte_len;
        }
        Self {
            version: head.version,
            generation: head.generation,
            library_id: head.library_id,
            mode: head.mode,
            resource_space_id: head.resource_space_id,
            initial_writer: head.initial_publish.writer_id,
            initial_complete: head.initial_publish.complete,
            initial_confirmed_batches: head.initial_publish.confirmed_batches,
            receipts: head.receipts.iter().map(receipt_summary).collect(),
            tombstones,
            artist_covers,
            counters,
            resource_records,
            published,
        }
    }

    pub fn receipt_for(&self, writer: Uuid) -> Vec<&ReceiptSummary> {
        self.receipts
            .iter()
            .filter(|receipt| receipt.writer == writer)
            .collect()
    }

    pub fn counters_for(&self, song: Uuid) -> Vec<(Uuid, u64)> {
        self.counters.get(&song).cloned().unwrap_or_default()
    }
}

const fn receipt_summary(receipt: &Receipt) -> ReceiptSummary {
    ReceiptSummary {
        writer: receipt.writer_id,
        batch_id: receipt.batch_id,
        result: receipt.result,
        result_version: receipt.result_version,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SongViewSummary {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub artist_key: Option<String>,
    pub album_key: Option<String>,
    pub duration_s: Option<u64>,
    pub favorite: bool,
    pub play_count: u64,
    pub availability: String,
    pub relative_path: String,
    pub quality: Option<QualityTierDto>,
}

impl SongViewSummary {
    fn from_view(view: &echo_desktop::ipc::dto::SongView) -> Self {
        Self {
            title: view.title.clone(),
            artist: view.artist.clone(),
            album: view.album.clone(),
            artist_key: view.artist_key.clone(),
            album_key: view.album_key.clone(),
            duration_s: view.duration_s,
            favorite: view.favorite,
            play_count: view.play_count,
            availability: view.availability.clone(),
            relative_path: view.relative_path.clone(),
            quality: view.quality,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DetailSummary {
    pub relative_path: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub artist_key: Option<String>,
    pub album_key: Option<String>,
    pub duration_s: Option<u64>,
    pub format: Option<String>,
    pub play_count: u64,
    pub favorite: bool,
    pub has_cover: bool,
    pub lyrics: String,
    pub availability: String,
}

impl DetailSummary {
    fn from_detail(detail: &echo_desktop::ipc::dto::SongDetailView) -> Self {
        Self {
            relative_path: detail.relative_path.clone(),
            title: detail.title.clone(),
            artist: detail.artist.clone(),
            album: detail.album.clone(),
            artist_key: detail.artist_key.clone(),
            album_key: detail.album_key.clone(),
            duration_s: detail.duration_s,
            format: detail.format.clone(),
            play_count: detail.play_count,
            favorite: detail.favorite,
            has_cover: detail.has_cover,
            lyrics: detail.lyrics.clone(),
            availability: detail.availability.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LyricsSummary {
    pub source: Option<String>,
    pub timed: bool,
    pub lines: Vec<(f64, String)>,
    pub plain_text: String,
    pub parse_error: Option<String>,
}

impl LyricsSummary {
    fn from_lyrics(lyrics: &echo_core::application::detail::SongLyrics) -> Self {
        Self {
            source: lyrics.source.clone(),
            timed: lyrics.timed,
            lines: lyrics
                .lines
                .iter()
                .map(|line| (line.seconds, line.text.clone()))
                .collect(),
            plain_text: lyrics.plain_text.clone(),
            parse_error: lyrics.parse_error.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SongProjection {
    pub view: SongViewSummary,
    pub detail: DetailSummary,
    pub lyrics: LyricsSummary,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlaylistProjection {
    pub id: String,
    pub name: String,
    pub member_count: usize,
    pub cover_key: Option<String>,
    pub automatic_cover_key: Option<String>,
    pub has_custom_cover: bool,
    pub members: Vec<Uuid>,
}

/// SQLite read-model projection keyed by shared song id.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectionSummary {
    pub songs: BTreeMap<Uuid, SongProjection>,
    pub playlists: BTreeMap<Uuid, PlaylistProjection>,
    pub favorite_songs: Vec<Uuid>,
    pub search_echo: Vec<Uuid>,
    pub search_fixture: Vec<Uuid>,
}

impl ProjectionSummary {
    pub fn capture(client: &TestClient) -> Self {
        let identities = client.identity_map();
        let shared_of = |local: Uuid| -> Uuid {
            identities
                .by_local(local)
                .filter(|mapping| mapping.status == Status::Confirmed)
                .map_or(local, |mapping| mapping.shared)
        };
        let parse = |id: &str| -> Uuid {
            id.parse()
                .unwrap_or_else(|_| panic!("{}: non-UUID song view id", client.label))
        };
        let mut songs = BTreeMap::new();
        for view in client.all_songs() {
            let local = parse(&view.id);
            let shared = shared_of(local);
            let song = SongId::from_uuid(local);
            let detail = client.song_detail(song);
            let lyrics = client.get_lyrics(song);
            assert_eq!(
                detail.relative_path, view.relative_path,
                "{}: detail path differs from view",
                client.label
            );
            songs.insert(
                shared,
                SongProjection {
                    view: SongViewSummary::from_view(&view),
                    detail: DetailSummary::from_detail(&detail),
                    lyrics: LyricsSummary::from_lyrics(&lyrics),
                },
            );
        }
        let mut playlists = BTreeMap::new();
        for playlist in client.playlists() {
            let id: PlaylistId = playlist
                .id
                .parse()
                .unwrap_or_else(|_| panic!("{}: non-UUID playlist id", client.label));
            let members = client
                .playlist_members(id)
                .iter()
                .map(|view| shared_of(parse(&view.id)))
                .collect();
            playlists.insert(
                id.as_uuid(),
                PlaylistProjection {
                    id: playlist.id.clone(),
                    name: playlist.name.clone(),
                    member_count: playlist.member_count,
                    cover_key: playlist.cover_key.clone(),
                    automatic_cover_key: playlist.automatic_cover_key.clone(),
                    has_custom_cover: playlist.has_custom_cover,
                    members,
                },
            );
        }
        let mut favorite_songs: Vec<Uuid> = client
            .favorites()
            .iter()
            .map(|view| shared_of(parse(&view.id)))
            .collect();
        favorite_songs.sort_unstable();
        let mut search_echo: Vec<Uuid> = client
            .search("Echo")
            .iter()
            .map(|view| shared_of(parse(&view.id)))
            .collect();
        search_echo.sort_unstable();
        let mut search_fixture: Vec<Uuid> = client
            .search("Fixture")
            .iter()
            .map(|view| shared_of(parse(&view.id)))
            .collect();
        search_fixture.sort_unstable();
        Self {
            songs,
            playlists,
            favorite_songs,
            search_echo,
            search_fixture,
        }
    }
}

fn shared_path(local: &str) -> String {
    local.strip_prefix("media/").unwrap_or(local).to_owned()
}

fn non_empty(text: Option<&str>) -> Option<&str> {
    text.filter(|value| !value.is_empty())
}

fn lyrics_digest(overlay: Option<&echo_core::domain::library::OverrideRecord>) -> Option<Digest> {
    overlay
        .and_then(|record| non_empty(record.lyrics_text.as_deref()))
        .map(|text| Digest::of(text.as_bytes()))
}

/// Short redacted identifier prefix for logs and assertions.
pub fn short(id: Uuid) -> String {
    id.to_string()[..8].to_owned()
}

/// Short redacted digest prefix for logs and assertions.
pub fn short_digest(digest: &Digest) -> String {
    digest.to_string()[..8].to_owned()
}

fn describe_difference(left: &PublishedState, right: &PublishedState) -> String {
    let mut parts = Vec::new();
    if left.songs != right.songs {
        parts.push(format!(
            "songs left={} right={} ids_left={:?} ids_right={:?}",
            left.songs.len(),
            right.songs.len(),
            left.songs.keys().map(|id| short(*id)).collect::<Vec<_>>(),
            right.songs.keys().map(|id| short(*id)).collect::<Vec<_>>(),
        ));
        for (id, song) in &left.songs {
            match right.songs.get(id) {
                Some(other) if other != song => {
                    parts.push(format!("song {} left={song:?} right={other:?}", short(*id)));
                }
                None => parts.push(format!("song {} missing on right", short(*id))),
                Some(_) => {}
            }
        }
    }
    if left.favorites != right.favorites {
        parts.push("favorites differ".into());
    }
    if left.overlays != right.overlays {
        parts.push(format!(
            "overlays left={:?} right={:?}",
            left.overlays
                .keys()
                .map(|id| short(*id))
                .collect::<Vec<_>>(),
            right
                .overlays
                .keys()
                .map(|id| short(*id))
                .collect::<Vec<_>>()
        ));
    }
    if left.playlists != right.playlists {
        parts.push("playlists differ".into());
    }
    if left.members != right.members {
        parts.push(format!(
            "members left={} right={}",
            left.members.len(),
            right.members.len()
        ));
    }
    if left.stats != right.stats {
        parts.push(format!(
            "stats left={:?} right={:?}",
            left.stats, right.stats
        ));
    }
    if left.resources != right.resources {
        parts.push(format!(
            "resources left={} right={}",
            left.resources.len(),
            right.resources.len()
        ));
    }
    if parts.is_empty() {
        "unknown difference".into()
    } else {
        parts.join("; ")
    }
}
