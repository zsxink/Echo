//! Verified page encoding and event-driven held-page contracts.

use super::*;

/// The page body must stay byte-identical to the `CommitPageDto` encoding peers
/// already parse. The host now embeds the ledger's verified `canonical_json`
/// instead of re-encoding a decoded commit, so this pins the wire shape.
#[tokio::test]
async fn a_page_embeds_the_verified_commit_bytes_without_re_encoding() {
    let fixture = Fixture::new();
    fixture
        .ledger
        .commits
        .lock()
        .unwrap()
        .push(published_commit(&fixture.mutation));
    let response = fixture
        .request("GET", &commits_uri(3, 3, 10), Some(TOKEN), String::new())
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), MAX_SYNC_PAGE_BYTES)
        .await
        .unwrap();
    let page: CommitPageDto = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(page.entries.len(), 1);
    let expected = serde_json::to_vec(&page).unwrap();
    assert_eq!(
        bytes.as_ref(),
        expected.as_slice(),
        "embedding the verified bytes must not change the page on the wire"
    );
    // The single authoritative check is the ledger read; the host must not
    // reject a commit whose stored digest already matches its own bytes.
    assert_eq!(
        page.entries[0].digest,
        commit_digest(&page.entries[0].commit).unwrap(),
        "the ledger-verified digest must equal the decoded commit's digest"
    );
}

/// A host with the change signal wired: an idle hold must perform exactly one
/// ledger read and then wait, instead of rechecking every 500 ms.
fn event_driven_fixture() -> (Fixture, Arc<crate::server::HostChangeSignal>) {
    let fixture = Fixture::new();
    let signal = crate::server::host_change_signal();
    let state = fixture
        .state
        .clone()
        .with_change_signal(Arc::clone(&signal));
    (Fixture { state, ..fixture }, signal)
}

#[tokio::test]
async fn an_idle_event_driven_hold_reads_once_and_keeps_the_page_for_the_whole_budget() {
    let (fixture, _signal) = event_driven_fixture();
    let started = Instant::now();
    let response = fixture
        .request(
            "GET",
            &format!("{}&wait_ms=1200", commits_uri(3, 3, 10)),
            Some(TOKEN),
            String::new(),
        )
        .await;
    let elapsed = started.elapsed();
    assert_eq!(response.status(), StatusCode::OK);
    let page = commit_page_body(response).await;
    assert!(
        page.entries.is_empty(),
        "an idle hold must not invent a commit"
    );
    assert!(
        elapsed >= Duration::from_millis(1100),
        "an idle hold must keep the page for the whole budget: {elapsed:?}"
    );
    assert_eq!(
        fixture.ledger.reads.load(Ordering::Relaxed),
        1,
        "an idle event-driven hold must not recheck the ledger"
    );
}

#[tokio::test]
async fn a_publication_ends_an_event_driven_hold_without_waiting_for_the_budget() {
    let (fixture, signal) = event_driven_fixture();
    let commit = published_commit(&fixture.mutation);
    let ledger = Arc::clone(&fixture.ledger);
    let uri = format!("{}&wait_ms=20000", commits_uri(3, 3, 10));
    let started = Instant::now();
    let joined = tokio::join!(
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            ledger.commits.lock().unwrap().push(commit);
            // Only after the publication is durable.
            signal.send_modify(|version| *version = version.wrapping_add(1));
        },
        fixture.request("GET", &uri, Some(TOKEN), String::new()),
    );
    let ((), response) = joined;
    let elapsed = started.elapsed();
    assert_eq!(response.status(), StatusCode::OK);
    let page = commit_page_body(response).await;
    assert_eq!(
        page.entries.len(),
        1,
        "the hold must deliver the new commit"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "the hold must end on the publication, not on the budget: {elapsed:?}"
    );
}

#[tokio::test]
async fn revoking_a_peer_ends_its_event_driven_hold_as_unauthorized() {
    let (fixture, signal) = event_driven_fixture();
    let authorization = Arc::clone(&fixture.authorization);
    let uri = format!("{}&wait_ms=20000", commits_uri(3, 3, 10));
    let started = Instant::now();
    let joined = tokio::join!(
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            authorization.0.store(false, Ordering::Relaxed);
            signal.send_modify(|version| *version = version.wrapping_add(1));
        },
        fixture.request("GET", &uri, Some(TOKEN), String::new()),
    );
    let ((), response) = joined;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "a revoked device must not keep its hold until the budget elapses"
    );
}
