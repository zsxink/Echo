//! OS-05 claim coordination: planning, acquisition, guarded upload,
//! completion, takeover and local task merging.
#![allow(clippy::too_many_lines)]

#[path = "support/object_store.rs"]
mod memory;
#[path = "support/object_store_claims.rs"]
mod support;

use echo_core::application::object_store::claims::{
    ClaimError, ClaimOutcome, ClaimPolicy, ReclaimOutcome, ReclaimReason, TaskBegin, TransferPlan,
    TransferState, UploadClaims,
};
use echo_core::application::ports::object_store::claims::{
    ClaimGuard, ClaimStore, OriginalTransfer, UploadedOriginal,
};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_core::domain::object_store::claims::TransferKey;
use echo_core::domain::object_store::{blob_key, ClaimState, Head, Mode, Resource};
use std::time::Duration;
use support::ManualClock;
use support::{
    complete_claim, held_claim, publish_head, replace_head, resource, shared_head, FakeClaims,
};
use uuid::Uuid;

const LIB: Uuid = Uuid::from_u128(0x100);
const WRITER: Uuid = Uuid::from_u128(0x101);
const OTHER: Uuid = Uuid::from_u128(0x102);
const SPACE: Uuid = Uuid::from_u128(0x103);

const fn policy() -> ClaimPolicy {
    ClaimPolicy {
        ttl_seconds: 1,
        renew_interval: Duration::from_millis(300),
        takeover_margin: Duration::from_millis(100),
        wait_backoff: Duration::from_millis(50),
    }
}

struct Fixture {
    store: memory::MemoryStore,
    claims: FakeClaims,
    clock: ManualClock,
    snapshot: Snapshot,
}

struct Snapshot {
    head: Head,
}

impl Fixture {
    fn new() -> Self {
        let store = memory::MemoryStore::default();
        let snapshot = publish_head(&store, &shared_head(LIB, WRITER, SPACE));
        Self {
            store,
            claims: FakeClaims::new(),
            clock: ManualClock::new(),
            snapshot: Snapshot {
                head: snapshot.head,
            },
        }
    }

    fn upload(&self) -> UploadClaims<'_> {
        UploadClaims::new(&self.store, &self.claims, &self.clock, LIB, WRITER).with_policy(policy())
    }
}

struct Indexed;
impl OriginalTransfer for Indexed {
    fn transfer(&mut self, _: &Resource, _: &mut dyn ClaimGuard) -> StoreResult<UploadedOriginal> {
        Ok(UploadedOriginal::Indexed)
    }
}

struct Verified {
    token: &'static str,
    calls: usize,
    guard: bool,
    clock: Option<ManualClock>,
}
impl Verified {
    const fn new(token: &'static str) -> Self {
        Self {
            token,
            calls: 0,
            guard: true,
            clock: None,
        }
    }
    const fn advancing(token: &'static str, clock: ManualClock) -> Self {
        Self {
            token,
            calls: 0,
            guard: true,
            clock: Some(clock),
        }
    }
}
impl OriginalTransfer for Verified {
    fn transfer(
        &mut self,
        _: &Resource,
        guard: &mut dyn ClaimGuard,
    ) -> StoreResult<UploadedOriginal> {
        self.calls += 1;
        if let Some(clock) = &self.clock {
            clock.advance_ms(400);
        }
        if self.guard {
            guard.check()?;
            guard.before_write()?;
            guard.before_complete()?;
        }
        Ok(UploadedOriginal::Verified {
            token: self.token.into(),
        })
    }
}

struct PanicTransfer;
impl OriginalTransfer for PanicTransfer {
    fn transfer(&mut self, _: &Resource, _: &mut dyn ClaimGuard) -> StoreResult<UploadedOriginal> {
        panic!("transfer must not run")
    }
}

struct RootMutation<'a> {
    store: &'a memory::MemoryStore,
    base: Head,
    change: fn(&mut Head),
}
impl OriginalTransfer for RootMutation<'_> {
    fn transfer(
        &mut self,
        _: &Resource,
        guard: &mut dyn ClaimGuard,
    ) -> StoreResult<UploadedOriginal> {
        let mut next = self.base.clone();
        (self.change)(&mut next);
        replace_head(self.store, next);
        let _ = guard.before_write();
        Ok(UploadedOriginal::Verified {
            token: "unused".into(),
        })
    }
}

struct LoseClaim<'a> {
    claims: &'a FakeClaims,
    resource: Resource,
}
impl OriginalTransfer for LoseClaim<'_> {
    fn transfer(
        &mut self,
        _: &Resource,
        guard: &mut dyn ClaimGuard,
    ) -> StoreResult<UploadedOriginal> {
        let (claim, token) = self
            .claims
            .get(SPACE, self.resource.digest)
            .expect("claim exists");
        let mut next = claim;
        next.writer_id = OTHER;
        next.attempt_id = Uuid::from_u128(0x888);
        self.claims
            .replace_claim(SPACE, self.resource.digest, &token, &next)
            .unwrap();
        let _ = guard.before_write();
        Ok(UploadedOriginal::Verified { token: "x".into() })
    }
}

#[test]
fn plan_groups_duplicate_digests_and_rejects_contradictions() {
    let first = resource(SPACE, b"plan-audio");
    let mut second = first.clone();
    second.songs = vec![Uuid::from_u128(0x51)];
    let plan = TransferPlan::new(LIB, SPACE, [first.clone(), second]).unwrap();
    assert_eq!(plan.len(), 1);
    assert!(!plan.is_empty());
    assert_eq!(plan.iter().next().unwrap().references.len(), 2);
    assert_eq!(plan.iter().next().unwrap().key.library_id, LIB);

    let mut inconsistent = first.clone();
    inconsistent.mime = "audio/ogg".into();
    assert!(matches!(
        TransferPlan::new(LIB, SPACE, [first.clone(), inconsistent]),
        Err(ClaimError::Invalid(
            "same digest has inconsistent resource metadata"
        ))
    ));
    assert!(matches!(
        TransferPlan::new(LIB, Uuid::from_u128(9), [first.clone()]),
        Err(ClaimError::Invalid(
            "resource space does not match the transfer plan"
        ))
    ));
    let mut invalid = first;
    invalid.songs.clear();
    assert!(matches!(
        TransferPlan::new(LIB, SPACE, [invalid]),
        Err(ClaimError::Protocol(_))
    ));
}

#[test]
fn transfer_state_starts_joins_resumes_and_clears_results() {
    let r = resource(SPACE, b"state");
    let key = TransferKey::new(LIB, SPACE, r.digest);
    let mut state = TransferState::default();
    let attempt = Uuid::from_u128(0x777);
    state.resume_attempt(key, attempt);
    assert!(matches!(state.begin(key), TaskBegin::Start(id) if id == attempt));
    assert!(matches!(state.begin(key), TaskBegin::Running));
    let mut done = TransferState::default();
    done.resume_attempt(key, attempt);
    let _ = done.begin(key);
    done.clear_results();
}

#[test]
fn fresh_claim_is_completed_and_returned() {
    let fixture = Fixture::new();
    let resource = resource(SPACE, b"fresh");
    let mut state = TransferState::default();
    let mut transfer = Verified::new("\"final\"");
    let outcome = fixture
        .upload()
        .run(&mut state, &resource, &mut |_| false, &mut transfer)
        .unwrap();
    assert_eq!(transfer.calls, 1);
    let ClaimOutcome::Uploaded {
        token, completion, ..
    } = outcome
    else {
        panic!("expected upload");
    };
    assert_eq!(token, "\"final\"");
    assert_eq!(completion.completion_etag(), Some("\"final\""));
    let (stored, _) = fixture.claims.get(SPACE, resource.digest).unwrap();
    assert_eq!(
        stored.state,
        ClaimState::Complete {
            key: blob_key(SPACE, resource.digest),
            etag: "\"final\"".into()
        }
    );
}

#[test]
fn completed_completion_record_reuses_without_transfer() {
    let fixture = Fixture::new();
    let resource = resource(SPACE, b"reuse");
    let claim = complete_claim(LIB, &resource, WRITER, Uuid::from_u128(7), "\"done\"");
    fixture.claims.seed(claim, "etag-complete");
    fixture
        .claims
        .set_original(resource.digest, resource.byte_len, "\"done\"");
    let mut state = TransferState::default();
    let outcome = fixture
        .upload()
        .run(&mut state, &resource, &mut |_| false, &mut PanicTransfer)
        .unwrap();
    assert_eq!(
        outcome,
        ClaimOutcome::Reused {
            token: Some("\"done\"".into()),
            source: echo_core::application::object_store::claims::ReuseSource::CompletionRecord
        }
    );
}

#[test]
fn completed_record_without_matching_original_replaces_and_uploads() {
    let fixture = Fixture::new();
    let resource = resource(SPACE, b"replace");
    let claim = complete_claim(LIB, &resource, OTHER, Uuid::from_u128(7), "\"old\"");
    fixture.claims.seed(claim, "etag-old");
    fixture
        .claims
        .set_original(resource.digest, resource.byte_len + 1, "\"old\"");
    let mut state = TransferState::default();
    let mut transfer = Verified::new("\"new\"");
    let outcome = fixture
        .upload()
        .run(&mut state, &resource, &mut |_| false, &mut transfer)
        .unwrap();
    assert!(matches!(outcome, ClaimOutcome::Uploaded { .. }));
    assert_eq!(transfer.calls, 1);
}

#[test]
fn trusted_resource_short_circuits_before_any_root_or_claim_read() {
    let fixture = Fixture::new();
    let resource = resource(SPACE, b"trusted");
    let mut state = TransferState::default();
    let outcome = fixture
        .upload()
        .run(&mut state, &resource, &mut |_| true, &mut PanicTransfer)
        .unwrap();
    assert!(matches!(outcome, ClaimOutcome::Reused { token: None, .. }));
    assert_eq!(fixture.claims.counts(), (0, 0, 0, 0));
}

#[test]
fn foreign_claim_waits_until_takeover_window_then_replaces() {
    let fixture = Fixture::new();
    let resource = resource(SPACE, b"takeover");
    let mut foreign = held_claim(LIB, &resource, OTHER, Uuid::from_u128(8));
    foreign.state = ClaimState::Held { ttl_seconds: 1 };
    fixture.claims.seed(foreign, "etag-foreign");
    let mut state = TransferState::default();
    let first = fixture
        .upload()
        .run(&mut state, &resource, &mut |_| false, &mut PanicTransfer)
        .unwrap();
    assert!(matches!(
        first,
        ClaimOutcome::Waiting {
            retry_after: Some(_)
        }
    ));
    fixture.clock.advance_ms(2_000);
    let mut transfer = Verified::new("\"won\"");
    let second = fixture
        .upload()
        .run(&mut state, &resource, &mut |_| false, &mut transfer)
        .unwrap();
    assert!(matches!(second, ClaimOutcome::Uploaded { .. }));
    assert_eq!(transfer.calls, 1);
    assert_eq!(
        fixture
            .claims
            .get(SPACE, resource.digest)
            .unwrap()
            .0
            .writer_id,
        WRITER
    );
}

#[test]
fn create_race_rereads_and_unknown_result_confirms_owned_claim() {
    let fixture = Fixture::new();
    let resource = resource(SPACE, b"race");
    fixture.claims.fail_create(StoreError::Changed, true);
    let mut state = TransferState::default();
    let mut transfer = Verified::new("\"race\"");
    fixture
        .upload()
        .run(&mut state, &resource, &mut |_| false, &mut transfer)
        .unwrap();
    assert_eq!(transfer.calls, 1);

    fixture.claims.fail_create(StoreError::Unknown, true);
    let mut state = TransferState::default();
    fixture
        .upload()
        .run(&mut state, &resource, &mut |_| false, &mut Indexed)
        .unwrap();
}

#[test]
fn unknown_create_without_owned_record_is_unconfirmed() {
    let fixture = Fixture::new();
    let resource = resource(SPACE, b"unknown");
    fixture.claims.fail_create(StoreError::Unknown, false);
    let mut state = TransferState::default();
    assert!(matches!(
        fixture
            .upload()
            .run(&mut state, &resource, &mut |_| false, &mut PanicTransfer),
        Err(ClaimError::Unconfirmed)
    ));
}

#[test]
fn root_rechecks_map_to_binding_space_and_maintenance_errors() {
    type HeadChange = (fn(&mut Head), &'static str);
    let changes: [HeadChange; 3] = [
        (|head| head.library_id = Uuid::from_u128(0x999), "root"),
        (
            |head| head.resource_space_id = Uuid::from_u128(0x998),
            "space",
        ),
        (
            |head| {
                head.mode = Mode::Maintenance;
                head.maintenance = Some(echo_core::domain::object_store::Maintenance {
                    task_id: Uuid::from_u128(0x990),
                    purpose: echo_core::domain::object_store::MaintenancePurpose::Cleanup,
                });
            },
            "maintenance",
        ),
    ];
    for (change, expected) in changes {
        let fixture = Fixture::new();
        let resource = resource(SPACE, b"root-change");
        let mut state = TransferState::default();
        let mut transfer = RootMutation {
            store: &fixture.store,
            base: fixture.snapshot.head.clone(),
            change,
        };
        let result = fixture
            .upload()
            .run(&mut state, &resource, &mut |_| false, &mut transfer);
        let error = result.expect_err("root mutation must fail");
        match expected {
            "root" => assert!(matches!(error, ClaimError::RootChanged)),
            "space" => assert!(matches!(error, ClaimError::SpaceChanged)),
            _ => assert!(matches!(error, ClaimError::Maintenance)),
        }
    }
}

#[test]
fn guard_renews_expired_claim_and_detects_loss() {
    let fixture = Fixture::new();
    let renewed = resource(SPACE, b"renew");
    let mut state = TransferState::default();
    fixture.clock.advance_ms(500);
    let mut transfer = Verified::advancing("\"renewed\"", fixture.clock.clone());
    fixture
        .upload()
        .run(&mut state, &renewed, &mut |_| false, &mut transfer)
        .unwrap();
    assert_eq!(transfer.calls, 1);
    let (claim, _) = fixture.claims.get(SPACE, renewed.digest).unwrap();
    assert!(
        claim.sequence >= 3,
        "renew then complete expected: {claim:?}"
    );

    let fixture = Fixture::new();
    let lost = resource(SPACE, b"lost");
    let mut state = TransferState::default();
    let mut transfer = LoseClaim {
        claims: &fixture.claims,
        resource: lost.clone(),
    };
    let result = fixture
        .upload()
        .run(&mut state, &lost, &mut |_| false, &mut transfer);
    assert!(matches!(result, Err(ClaimError::Lost)));
}

#[test]
fn exclusive_initial_requires_owner_and_accepts_verified_or_indexed() {
    let store = memory::MemoryStore::default();
    let mut initial = Head::initial(LIB, OTHER);
    initial.resource_space_id = SPACE;
    publish_head(&store, &initial);
    let claims = FakeClaims::new();
    let clock = ManualClock::new();
    let resource = resource(SPACE, b"exclusive");
    let upload = UploadClaims::new(&store, &claims, &clock, LIB, WRITER);
    let mut state = TransferState::default();
    assert!(matches!(
        upload.run(&mut state, &resource, &mut |_| false, &mut PanicTransfer),
        Err(ClaimError::NotInitialOwner)
    ));

    let store = memory::MemoryStore::default();
    let mut initial = Head::initial(LIB, WRITER);
    initial.resource_space_id = SPACE;
    publish_head(&store, &initial);
    let upload = UploadClaims::new(&store, &claims, &clock, LIB, WRITER);
    let mut state = TransferState::default();
    let mut transfer = Verified::new("\"exclusive\"");
    let outcome = upload
        .run(&mut state, &resource, &mut |_| false, &mut transfer)
        .unwrap();
    assert_eq!(
        outcome,
        ClaimOutcome::Exclusive {
            token: "\"exclusive\"".into()
        }
    );
    let outcome = upload
        .run(&mut state, &resource, &mut |_| false, &mut Indexed)
        .unwrap();
    assert!(matches!(outcome, ClaimOutcome::Reused { token: None, .. }));
}

#[test]
fn invalid_policy_resource_and_missing_or_wrong_root_fail_closed() {
    let fixture = Fixture::new();
    let resource = resource(SPACE, b"validation");
    let mut state = TransferState::default();
    let invalid = UploadClaims::new(&fixture.store, &fixture.claims, &fixture.clock, LIB, WRITER)
        .with_policy(ClaimPolicy {
            ttl_seconds: 0,
            ..policy()
        });
    assert!(matches!(
        invalid.run(&mut state, &resource, &mut |_| false, &mut PanicTransfer),
        Err(ClaimError::InvalidPolicy)
    ));
    let mut invalid_resource = resource.clone();
    invalid_resource.mime = "text/plain".into();
    assert!(matches!(
        fixture.upload().run(
            &mut state,
            &invalid_resource,
            &mut |_| false,
            &mut PanicTransfer
        ),
        Err(ClaimError::Protocol(_))
    ));
    let empty = memory::MemoryStore::default();
    let upload = UploadClaims::new(&empty, &fixture.claims, &fixture.clock, LIB, WRITER)
        .with_policy(policy());
    assert!(matches!(
        upload.run(&mut state, &resource, &mut |_| false, &mut PanicTransfer),
        Err(ClaimError::Store(StoreError::Missing))
    ));
    let wrong = memory::MemoryStore::default();
    publish_head(&wrong, &shared_head(Uuid::from_u128(0x777), WRITER, SPACE));
    let upload = UploadClaims::new(&wrong, &fixture.claims, &fixture.clock, LIB, WRITER)
        .with_policy(policy());
    assert!(matches!(
        upload.run(&mut state, &resource, &mut |_| false, &mut PanicTransfer),
        Err(ClaimError::RootChanged)
    ));
}

#[test]
fn run_batch_reports_each_digest_and_rejects_foreign_plan() {
    let fixture = Fixture::new();
    let first = resource(SPACE, b"batch-a");
    let second = resource(SPACE, b"batch-b");
    let plan = TransferPlan::new(LIB, SPACE, [first, second]).unwrap();
    let mut state = TransferState::default();
    let results = fixture
        .upload()
        .run_batch(&mut state, &plan, &mut |_| false, &mut Indexed);
    assert_eq!(results.len(), 2);
    assert!(results
        .iter()
        .all(|(_, result)| matches!(result, Ok(ClaimOutcome::Reused { token: None, .. }))));
    let foreign =
        TransferPlan::new(Uuid::from_u128(0x999), SPACE, [resource(SPACE, b"foreign")]).unwrap();
    let results = fixture
        .upload()
        .run_batch(&mut state, &foreign, &mut |_| false, &mut Indexed);
    assert!(matches!(results[0].1, Err(ClaimError::RootChanged)));
}

#[test]
fn reclaim_covers_every_retention_reason_and_success() {
    let fixture = Fixture::new();
    let resource = resource(SPACE, b"reclaim");
    let upload = fixture.upload();
    assert_eq!(
        upload.reclaim(&resource, false, true).unwrap(),
        ReclaimOutcome::Retained(ReclaimReason::NotPublished)
    );
    assert_eq!(
        upload.reclaim(&resource, true, true).unwrap(),
        ReclaimOutcome::Absent
    );

    fixture.claims.seed(
        held_claim(LIB, &resource, WRITER, Uuid::from_u128(3)),
        "held",
    );
    assert_eq!(
        upload.reclaim(&resource, true, true).unwrap(),
        ReclaimOutcome::Retained(ReclaimReason::NotComplete)
    );

    let claim = complete_claim(LIB, &resource, OTHER, Uuid::from_u128(3), "\"one\"");
    fixture.claims.seed(claim, "complete-other");
    assert_eq!(
        upload.reclaim(&resource, true, true).unwrap(),
        ReclaimOutcome::Retained(ReclaimReason::NotOwned)
    );

    let claim = complete_claim(LIB, &resource, WRITER, Uuid::from_u128(3), "\"one\"");
    fixture.claims.seed(claim, "complete");
    assert_eq!(
        upload.reclaim(&resource, true, false).unwrap(),
        ReclaimOutcome::Retained(ReclaimReason::Permission)
    );
    for (error, reason) in [
        (StoreError::Denied, ReclaimReason::Permission),
        (StoreError::Changed, ReclaimReason::Changed),
        (StoreError::Incompatible, ReclaimReason::Unsupported),
        (StoreError::Unknown, ReclaimReason::Unknown),
    ] {
        fixture.claims.fail_delete(error);
        assert_eq!(
            upload.reclaim(&resource, true, true).unwrap(),
            ReclaimOutcome::Retained(reason)
        );
    }
    assert_eq!(
        upload.reclaim(&resource, true, true).unwrap(),
        ReclaimOutcome::Removed
    );
}

#[test]
fn direct_tracker_begin_busy_and_done_paths() {
    let first = resource(SPACE, b"tracker-a");
    let second = resource(SPACE, b"tracker-b");
    let mut state = TransferState::default();
    let key = TransferKey::new(LIB, SPACE, first.digest);
    assert!(matches!(state.begin(key), TaskBegin::Start(_)));
    let other = TransferKey::new(LIB, SPACE, second.digest);
    assert!(matches!(state.begin(other), TaskBegin::Busy));
    let upload = Fixture::new();
    let mut transfer = Indexed;
    upload.clock.advance_ms(10);
    let _ = upload.upload().run(
        &mut TransferState::default(),
        &first,
        &mut |_| false,
        &mut transfer,
    );
    let fixture = Fixture::new();
    let mut transfer = Indexed;
    let mut fresh_state = TransferState::default();
    fixture
        .upload()
        .run(&mut fresh_state, &first, &mut |_| false, &mut transfer)
        .unwrap();
    assert!(matches!(fresh_state.begin(key), TaskBegin::Done(_)));
    fresh_state.clear_results();
    assert!(matches!(fresh_state.begin(key), TaskBegin::Start(_)));
}

#[path = "support/object_store_claim_faults.rs"]
mod faults;
