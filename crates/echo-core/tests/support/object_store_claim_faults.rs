//! Conditional claim writes must be proven before completing or retrying.
use super::*;

#[test]
fn completion_lost_response_requires_matching_readback() {
    for (fault, applied, expected) in [
        (StoreError::Unknown, true, None),
        (StoreError::Unknown, false, Some(ClaimError::Unconfirmed)),
        (StoreError::Changed, false, Some(ClaimError::Lost)),
        (
            StoreError::Denied,
            false,
            Some(ClaimError::Store(StoreError::Denied)),
        ),
    ] {
        let f = Fixture::new();
        let r = resource(SPACE, b"complete");
        f.claims.fail_replace(fault, applied);
        let result = f.upload().run(
            &mut TransferState::default(),
            &r,
            &mut |_| false,
            &mut Verified::new("proof"),
        );
        if let Some(error) = expected {
            assert_eq!(result.unwrap_err(), error);
        } else {
            assert!(matches!(result, Ok(ClaimOutcome::Uploaded{ref token,..}) if token=="proof"));
        }
        let (current, _) = f.claims.get(SPACE, r.digest).unwrap();
        assert_eq!(current.completion_etag(), applied.then_some("proof"));
    }
}

struct Interrupted(StoreError);
impl OriginalTransfer for Interrupted {
    fn transfer(&mut self, _: &Resource, _: &mut dyn ClaimGuard) -> StoreResult<UploadedOriginal> {
        Err(self.0)
    }
}

#[test]
fn cancelled_and_changed_sources_abandon_then_reacquire_without_a_ttl_wait() {
    for error in [StoreError::Changed, StoreError::Cancelled] {
        let f = Fixture::new();
        let r = resource(SPACE, b"changed");
        f.claims.fail_replace(StoreError::Unknown, true);
        let mut state = TransferState::default();
        assert_eq!(
            f.upload()
                .run(&mut state, &r, &mut |_| false, &mut Interrupted(error)),
            Err(ClaimError::Store(error))
        );
        let (abandoned, _) = f.claims.get(SPACE, r.digest).unwrap();
        assert_eq!(abandoned.state, ClaimState::Abandoned {});
        f.claims.fail_replace(StoreError::Unknown, true);
        let outcome = f
            .upload()
            .run(
                &mut state,
                &r,
                &mut |_| false,
                &mut Verified::new("recovered"),
            )
            .unwrap();
        let ClaimOutcome::Uploaded { completion, .. } = outcome else {
            unreachable!()
        };
        assert_ne!(completion.attempt_id, abandoned.attempt_id);
        assert!(completion.sequence > abandoned.sequence);
    }
}

#[test]
fn lost_takeover_and_ambiguous_creation_do_not_allow_an_unproven_transfer() {
    for (fault, expected) in [
        (StoreError::Changed, None),
        (StoreError::Unknown, None),
        (
            StoreError::Denied,
            Some(ClaimError::Store(StoreError::Denied)),
        ),
    ] {
        let f = Fixture::new();
        let r = resource(SPACE, b"takeover");
        let mut previous = held_claim(LIB, &r, OTHER, Uuid::new_v4());
        previous.state = ClaimState::Abandoned {};
        f.claims.seed(previous.clone(), "seen");
        f.claims.fail_replace(fault, false);
        let result = f.upload().run(
            &mut TransferState::default(),
            &r,
            &mut |_| false,
            &mut PanicTransfer,
        );
        if let Some(error) = expected {
            assert_eq!(result.unwrap_err(), error);
        } else {
            assert!(matches!(result, Ok(ClaimOutcome::Waiting { .. })));
        }
        assert_eq!(f.claims.get(SPACE, r.digest).unwrap().0, previous);
    }
    let f = Fixture::new();
    let r = resource(SPACE, b"unknown-create");
    f.claims.fail_create(StoreError::Unknown, true);
    assert!(matches!(
        f.upload().run(
            &mut TransferState::default(),
            &r,
            &mut |_| false,
            &mut Verified::new("recovered")
        ),
        Ok(ClaimOutcome::Uploaded { .. })
    ));
    let other = resource(SPACE, b"other-library");
    f.claims
        .seed(held_claim(OTHER, &other, OTHER, Uuid::new_v4()), "foreign");
    assert_eq!(
        f.upload().run(
            &mut TransferState::default(),
            &other,
            &mut |_| false,
            &mut PanicTransfer
        ),
        Err(ClaimError::InvalidClaim)
    );
}

#[test]
fn trusted_index_appearing_during_acquisition_prevents_redundant_writes() {
    for complete in [true, false] {
        let f = Fixture::new();
        let r = resource(SPACE, b"indexed");
        if complete {
            f.claims.seed(
                complete_claim(LIB, &r, OTHER, Uuid::new_v4(), "done"),
                "complete",
            );
        }
        let mut checked = false;
        let result = f
            .upload()
            .run(
                &mut TransferState::default(),
                &r,
                &mut |_| std::mem::replace(&mut checked, true),
                &mut PanicTransfer,
            )
            .unwrap();
        assert!(matches!(result, ClaimOutcome::Reused { token: None, .. }));
        let (claim, _) = f.claims.get(SPACE, r.digest).unwrap();
        if complete {
            assert_eq!(claim.completion_etag(), Some("done"));
        } else {
            assert_eq!(claim.state, ClaimState::Abandoned {});
        }
    }
}

#[test]
fn renewal_requires_proof_of_the_same_claim_before_any_further_upload() {
    for (fault, applied, expected) in [
        (StoreError::Changed, false, Some(ClaimError::Lost)),
        (StoreError::Unknown, false, Some(ClaimError::Lost)),
        (StoreError::Unknown, true, None),
        (
            StoreError::Denied,
            false,
            Some(ClaimError::Store(StoreError::Denied)),
        ),
    ] {
        let f = Fixture::new();
        let r = resource(SPACE, b"renew-response");
        f.claims.fail_replace(fault, applied);
        let result = f.upload().run(
            &mut TransferState::default(),
            &r,
            &mut |_| false,
            &mut Verified::advancing("renewed", f.clock.clone()),
        );
        if let Some(error) = expected {
            assert_eq!(result.unwrap_err(), error);
            assert!(f
                .claims
                .get(SPACE, r.digest)
                .unwrap()
                .0
                .completion_etag()
                .is_none());
        } else {
            assert!(matches!(result, Ok(ClaimOutcome::Uploaded { .. })));
            assert_eq!(
                f.claims.get(SPACE, r.digest).unwrap().0.completion_etag(),
                Some("renewed")
            );
        }
    }
}
