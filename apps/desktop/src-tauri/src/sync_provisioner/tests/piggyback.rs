//! A native merge drains a piggybacked page before requesting its successor.

use super::*;
use echo_core::application::playlist::durable::DurableLibraryEdits;
use echo_core::application::ports::PlaylistRepository;

#[tokio::test]
async fn native_push_uses_its_ack_page_and_fetches_only_a_required_successor() {
    for cap_ack_page in [false, true] {
        let fixture = LanMergeFixture::new().await;
        fixture
            .provisioner
            .enroll_peer_snapshot(&fixture.client, &fixture.peer, &fixture.endpoint)
            .await
            .unwrap();
        let before = fixture
            .replica
            .replica_checkpoint(fixture.peer.host_device_id)
            .unwrap();
        fixture
            .commit_requests
            .cap_ack_page
            .store(cap_ack_page, Ordering::Relaxed);
        let deps = &fixture.provisioner.scan_deps;
        let edits = DurableLibraryEdits {
            control: deps.control.as_ref(),
            songs: deps.songs.as_ref(),
            playlists: deps.playlists.as_ref(),
            unit: deps.uow.as_ref(),
            device: deps.device_id.current_device_id(),
        };
        let first = edits.create_playlist(fixture.root, "First edit").unwrap();
        let second = edits.create_playlist(fixture.root, "Second edit").unwrap();

        fixture
            .provisioner
            .merge_peer_library(
                &fixture.client,
                &fixture.peer,
                &fixture.endpoint,
                &fixture.resources,
                fixture.root,
            )
            .await
            .unwrap();

        assert!(fixture
            .replica
            .pending_local_mutations(10)
            .unwrap()
            .is_empty());
        let commits = fixture
            .host
            .published_commits_after(fixture.peer.binding, before.sequence, before.digest, 2)
            .unwrap();
        assert_eq!(commits.len(), 2);
        assert_eq!(
            fixture
                .replica
                .replica_checkpoint(fixture.peer.host_device_id)
                .unwrap()
                .digest,
            commits[1].digest,
        );
        assert_eq!(
            PlaylistRepository::name(fixture.host.as_ref(), first)
                .unwrap()
                .as_deref(),
            Some("First edit"),
        );
        assert_eq!(
            PlaylistRepository::name(fixture.host.as_ref(), second)
                .unwrap()
                .as_deref(),
            Some("Second edit"),
        );

        let gets = std::mem::take(&mut *fixture.commit_requests.gets.lock().unwrap());
        // One catch-up GET precedes the push. A truncated ACK page requires
        // exactly one more GET, anchored to the commit it already applied.
        assert_eq!(gets.len(), 1 + usize::from(cap_ack_page));
        assert_get_anchor(&gets[0], before.sequence, before.digest);
        if let Some(continuation) = gets.get(1) {
            assert_get_anchor(continuation, commits[0].sequence, commits[0].digest);
        }
    }
}

fn assert_get_anchor(uri: &axum::http::Uri, sequence: CommitSeq, digest: [u8; 32]) {
    let query = uri.query().unwrap();
    let expected = format!(
        "after={}&previous_digest={}&",
        sequence.as_u64(),
        blake3::Hash::from_bytes(digest).to_hex(),
    );
    assert!(
        query.starts_with(&expected),
        "GET query {query} does not continue the expected anchor"
    );
}
