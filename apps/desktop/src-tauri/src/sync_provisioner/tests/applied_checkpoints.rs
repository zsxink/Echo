//! Pinned TLS fixture covering download-only replica progress.

use super::*;
use echo_core::domain::sync::CommitSeq;

#[tokio::test]
async fn applied_reports_wait_for_complete_snapshot_and_coalesce_download_pages() {
    let fixture = LanMergeFixture::build(false, true).await;
    let (snapshot_head, second) = publish_test_song(
        &fixture.host,
        fixture.peer.binding,
        echo_core::domain::ids::SongId::new(),
        2,
        Some(fixture.host_mutation),
        vec![],
    );
    let cycle = || {
        fixture.provisioner.merge_peer_library(
            &fixture.client,
            &fixture.peer,
            &fixture.endpoint,
            &fixture.resources,
            fixture.root,
        )
    };
    let reports = || std::mem::take(&mut *fixture.commit_requests.applied_reports.lock().unwrap());
    fixture
        .commit_requests
        .fail_snapshot_continuation
        .store(true, Ordering::Relaxed);
    assert!(cycle().await.is_err());
    assert!(fixture
        .replica
        .replica_snapshot_progress(fixture.peer.host_device_id)
        .unwrap()
        .is_some());
    assert_eq!(
        fixture
            .replica
            .replica_checkpoint(fixture.peer.host_device_id)
            .unwrap()
            .sequence,
        CommitSeq::GENESIS
    );
    assert!(reports().is_empty());

    fixture
        .commit_requests
        .fail_snapshot_continuation
        .store(false, Ordering::Relaxed);
    cycle().await.unwrap();
    let after_snapshot = reports();
    assert_eq!(after_snapshot.len(), 1);
    assert_eq!(after_snapshot[0].commit_seq, snapshot_head.sequence);
    assert_eq!(after_snapshot[0].digest, snapshot_head.digest);
    cycle().await.unwrap();
    assert!(
        reports().is_empty(),
        "an already applied checkpoint sends no traffic"
    );

    let (_, third) = publish_test_song(
        &fixture.host,
        fixture.peer.binding,
        echo_core::domain::ids::SongId::new(),
        3,
        Some(second),
        vec![],
    );
    let (head, _) = publish_test_song(
        &fixture.host,
        fixture.peer.binding,
        echo_core::domain::ids::SongId::new(),
        4,
        Some(third),
        vec![],
    );
    fixture.commit_requests.gets.lock().unwrap().clear();
    fixture
        .commit_requests
        .cap_pull_page
        .store(true, Ordering::Relaxed);
    cycle().await.unwrap();
    assert!(fixture.commit_requests.gets.lock().unwrap().len() >= 2);
    let outbound = reports();
    assert_eq!(outbound.len(), 1);
    assert_eq!(outbound[0].binding, fixture.peer.binding);
    assert_eq!(outbound[0].commit_seq, head.sequence);
    assert_eq!(outbound[0].digest, head.digest);
    assert_eq!(
        fixture
            .replica
            .replica_checkpoint(fixture.peer.host_device_id)
            .unwrap(),
        head
    );
}
