//! Claim acquisition, holder recheck, guarded transfer, completion and
//! conditional abandonment. Every transition uses the observed `ETag`.
use std::time::Duration;

use super::{ClaimError, ClaimOutcome, ReuseSource, TransferState, UploadClaims};
use crate::application::ports::object_store::claims::{
    ClaimGuard, ClaimStore, ObservedClaim, OriginalTransfer, UploadedOriginal,
};
use crate::application::ports::object_store::{Snapshot, StoreError, StoreResult, VersionStore};
use crate::application::ports::Clock;
use crate::domain::object_store::claims::{
    abandon_claim, complete_claim, new_claim, renew_claim, renew_ready, successor_attempt,
    takeover_ready, takeover_remaining, ClaimStage, TransferKey,
};
use crate::domain::object_store::{Claim, ClaimState, Resource};
use uuid::Uuid;

pub(super) struct HeldClaim {
    pub(super) claim: Claim,
    pub(super) token: String,
    last_write: Duration,
}

pub(super) enum Acquired {
    Held(HeldClaim),
    Complete(ObservedClaim),
    Waiting { retry_after: Option<Duration> },
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum GuardState {
    #[default]
    Active,
    Lost,
    SpaceChanged,
    RootChanged,
    Maintenance,
}

#[derive(Default)]
struct GuardFlags {
    state: GuardState,
}

struct CompletedClaim {
    claim: Claim,
    token: String,
}

impl UploadClaims<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_shared(
        &self,
        state: &mut TransferState,
        key: TransferKey,
        attempt_id: Uuid,
        snapshot: &Snapshot,
        resource: &Resource,
        trusted: &mut dyn FnMut(&Resource) -> bool,
        transfer: &mut dyn OriginalTransfer,
    ) -> Result<ClaimOutcome, ClaimError> {
        match self.acquire(state, key, attempt_id, resource)? {
            Acquired::Waiting { retry_after } => Ok(ClaimOutcome::Waiting { retry_after }),
            Acquired::Complete(observed) => {
                let current = self.recheck_root(snapshot, resource)?;
                self.run_complete(
                    state, key, attempt_id, &current, resource, &observed, trusted, transfer,
                )
            }
            Acquired::Held(mut held) => {
                let current = match self.recheck_root(snapshot, resource) {
                    Ok(snapshot) => snapshot,
                    Err(
                        error @ (ClaimError::SpaceChanged
                        | ClaimError::Maintenance
                        | ClaimError::RootChanged),
                    ) => {
                        let _ = self.abandon_held(&mut held);
                        return Err(error);
                    }
                    Err(error) => return Err(error),
                };
                if trusted(resource) {
                    let _ = self.abandon_held(&mut held);
                    return Ok(ClaimOutcome::Reused {
                        token: None,
                        source: ReuseSource::TrustedIndex,
                    });
                }
                self.transfer_held(state, key, &current, resource, held, transfer)
            }
        }
    }

    fn recheck_root(
        &self,
        observed: &Snapshot,
        resource: &Resource,
    ) -> Result<Snapshot, ClaimError> {
        match self.version.head(Some(&observed.token))? {
            None => Ok(observed.clone()),
            Some(snapshot) => {
                if snapshot.head.library_id != self.library_id {
                    return Err(ClaimError::RootChanged);
                }
                match crate::domain::object_store::claims::claim_stage(&snapshot.head) {
                    ClaimStage::Shared => {
                        if snapshot.head.resource_space_id == resource.resource_space_id {
                            Ok(snapshot)
                        } else {
                            Err(ClaimError::SpaceChanged)
                        }
                    }
                    ClaimStage::Maintenance => Err(ClaimError::Maintenance),
                    ClaimStage::ExclusiveInitial => Err(ClaimError::RootChanged),
                }
            }
        }
    }

    fn acquire(
        &self,
        state: &mut TransferState,
        key: TransferKey,
        attempt_id: Uuid,
        resource: &Resource,
    ) -> Result<Acquired, ClaimError> {
        let now = self.clock.now_monotonic();
        let observed = self
            .claims
            .read_claim(resource.resource_space_id, resource.digest)?;
        match observed {
            Some(observed) => {
                self.dispatch_observed(state, key, attempt_id, resource, observed, now)
            }
            None => self.create_new(state, key, attempt_id, resource, now),
        }
    }

    fn dispatch_observed(
        &self,
        state: &mut TransferState,
        key: TransferKey,
        attempt_id: Uuid,
        resource: &Resource,
        observed: ObservedClaim,
        now: Duration,
    ) -> Result<Acquired, ClaimError> {
        if !observed.claim.matches_resource(self.library_id, resource) {
            return Err(ClaimError::InvalidClaim);
        }
        let state_copy = &observed.claim.state;
        match state_copy {
            ClaimState::Complete { .. } => Ok(Acquired::Complete(observed)),
            ClaimState::Abandoned {} => {
                let next = successor_attempt(
                    &observed.claim,
                    self.writer_id,
                    attempt_id,
                    self.policy.ttl_seconds,
                )?;
                self.conditional_start(state, key, resource, &observed, next, now)
            }
            ClaimState::Held { ttl_seconds } => {
                let ttl = *ttl_seconds;
                if observed.claim.owned_by(self.writer_id, attempt_id) {
                    Ok(Acquired::Held(HeldClaim {
                        claim: observed.claim,
                        token: observed.token,
                        last_write: now,
                    }))
                } else {
                    self.observe_or_take_over(state, key, attempt_id, resource, &observed, ttl, now)
                }
            }
        }
    }

    fn create_new(
        &self,
        state: &mut TransferState,
        key: TransferKey,
        attempt_id: Uuid,
        resource: &Resource,
        now: Duration,
    ) -> Result<Acquired, ClaimError> {
        let claim = new_claim(
            self.library_id,
            resource.resource_space_id,
            resource.digest,
            resource.byte_len,
            self.writer_id,
            attempt_id,
            self.policy.ttl_seconds,
        )?;
        match self
            .claims
            .create_claim(resource.resource_space_id, resource.digest, &claim)
        {
            Ok(token) => Ok(Acquired::Held(HeldClaim {
                claim,
                token,
                last_write: now,
            })),
            Err(StoreError::Changed) => {
                let observed = self
                    .claims
                    .read_claim(resource.resource_space_id, resource.digest)?
                    .ok_or(ClaimError::Unconfirmed)?;
                let observed_now = self.clock.now_monotonic();
                self.dispatch_observed(state, key, attempt_id, resource, observed, observed_now)
            }
            Err(StoreError::Unknown) => self.confirm_created(resource, attempt_id, now),
            Err(error) => Err(error.into()),
        }
    }

    fn confirm_created(
        &self,
        resource: &Resource,
        attempt_id: Uuid,
        now: Duration,
    ) -> Result<Acquired, ClaimError> {
        match self
            .claims
            .read_claim(resource.resource_space_id, resource.digest)?
        {
            Some(observed)
                if observed.claim.matches_resource(self.library_id, resource)
                    && observed.claim.owned_by(self.writer_id, attempt_id)
                    && matches!(observed.claim.state, ClaimState::Held { .. }) =>
            {
                Ok(Acquired::Held(HeldClaim {
                    claim: observed.claim,
                    token: observed.token,
                    last_write: now,
                }))
            }
            _ => Err(ClaimError::Unconfirmed),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn observe_or_take_over(
        &self,
        state: &mut TransferState,
        key: TransferKey,
        attempt_id: Uuid,
        resource: &Resource,
        observed: &ObservedClaim,
        ttl_seconds: u32,
        now: Duration,
    ) -> Result<Acquired, ClaimError> {
        let unchanged = state.observe(key, &observed.token, observed.claim.attempt_id, now);
        if !takeover_ready(ttl_seconds, unchanged, self.policy.takeover_margin) {
            let remaining = takeover_remaining(ttl_seconds, unchanged, self.policy.takeover_margin);
            return Ok(Acquired::Waiting {
                retry_after: Some(remaining),
            });
        }
        let next = successor_attempt(
            &observed.claim,
            self.writer_id,
            attempt_id,
            self.policy.ttl_seconds,
        )?;
        self.conditional_start(state, key, resource, observed, next, now)
    }

    fn conditional_start(
        &self,
        state: &mut TransferState,
        key: TransferKey,
        resource: &Resource,
        observed: &ObservedClaim,
        next: Claim,
        now: Duration,
    ) -> Result<Acquired, ClaimError> {
        match self.claims.replace_claim(
            resource.resource_space_id,
            resource.digest,
            &observed.token,
            &next,
        ) {
            Ok(token) => {
                state.reset_observation(key);
                Ok(Acquired::Held(HeldClaim {
                    claim: next,
                    token,
                    last_write: now,
                }))
            }
            Err(StoreError::Changed) => {
                state.reset_observation(key);
                Ok(Acquired::Waiting {
                    retry_after: Some(self.policy.wait_backoff),
                })
            }
            Err(StoreError::Unknown) => {
                let observed_now = self.clock.now_monotonic();
                match self
                    .claims
                    .read_claim(resource.resource_space_id, resource.digest)?
                {
                    Some(observed)
                        if observed.claim == next
                            && observed.claim.matches_resource(self.library_id, resource) =>
                    {
                        state.reset_observation(key);
                        Ok(Acquired::Held(HeldClaim {
                            claim: observed.claim,
                            token: observed.token,
                            last_write: observed_now,
                        }))
                    }
                    Some(observed)
                        if observed.claim.matches_resource(self.library_id, resource)
                            && !observed.claim.owned_by(self.writer_id, next.attempt_id) =>
                    {
                        state.reset_observation(key);
                        Ok(Acquired::Waiting {
                            retry_after: Some(self.policy.wait_backoff),
                        })
                    }
                    _ => Err(ClaimError::Unconfirmed),
                }
            }
            Err(error) => Err(error.into()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_complete(
        &self,
        state: &mut TransferState,
        key: TransferKey,
        attempt_id: Uuid,
        snapshot: &Snapshot,
        resource: &Resource,
        observed: &ObservedClaim,
        trusted: &mut dyn FnMut(&Resource) -> bool,
        transfer: &mut dyn OriginalTransfer,
    ) -> Result<ClaimOutcome, ClaimError> {
        if trusted(resource) {
            return Ok(ClaimOutcome::Reused {
                token: None,
                source: ReuseSource::TrustedIndex,
            });
        }
        let Some(expected_etag) = observed.claim.completion_etag() else {
            return Err(ClaimError::InvalidClaim);
        };
        if let Some(metadata) = self.claims.head_original(resource)? {
            if metadata.byte_len == resource.byte_len && metadata.token == expected_etag {
                return Ok(ClaimOutcome::Reused {
                    token: Some(expected_etag.to_owned()),
                    source: ReuseSource::CompletionRecord,
                });
            }
        }
        // Completion evidence is absent or mismatched: verify the actual
        // object before deciding to upload, replacing only this observed record.
        let next = successor_attempt(
            &observed.claim,
            self.writer_id,
            attempt_id,
            self.policy.ttl_seconds,
        )?;
        let now = self.clock.now_monotonic();
        match self.conditional_start(state, key, resource, observed, next, now)? {
            Acquired::Held(held) => {
                self.transfer_held(state, key, snapshot, resource, held, transfer)
            }
            Acquired::Waiting { retry_after } => Ok(ClaimOutcome::Waiting { retry_after }),
            Acquired::Complete(_) => Err(ClaimError::InvalidClaim),
        }
    }

    fn transfer_held(
        &self,
        state: &mut TransferState,
        key: TransferKey,
        snapshot: &Snapshot,
        resource: &Resource,
        mut held: HeldClaim,
        transfer: &mut dyn OriginalTransfer,
    ) -> Result<ClaimOutcome, ClaimError> {
        let mut flags = GuardFlags::default();
        let result = {
            let mut guard = HeldGuard {
                claims: self.claims,
                version: self.version,
                clock: self.clock,
                policy: self.policy,
                library_id: self.library_id,
                held: &mut held,
                root_token: snapshot.token.clone(),
                resource_space: resource.resource_space_id,
                flags: &mut flags,
            };
            transfer.transfer(resource, &mut guard)
        };
        if matches!(
            flags.state,
            GuardState::SpaceChanged | GuardState::Maintenance | GuardState::RootChanged
        ) {
            let _ = self.abandon_held(&mut held);
        }
        match flags.state {
            GuardState::Active => {}
            GuardState::Lost => {
                state.reset_observation(key);
                return Err(ClaimError::Lost);
            }
            GuardState::SpaceChanged => {
                state.reset_observation(key);
                return Err(ClaimError::SpaceChanged);
            }
            GuardState::Maintenance => {
                state.reset_observation(key);
                return Err(ClaimError::Maintenance);
            }
            GuardState::RootChanged => {
                state.reset_observation(key);
                return Err(ClaimError::RootChanged);
            }
        }
        match result {
            Ok(UploadedOriginal::Indexed) => {
                let _ = self.abandon_held(&mut held);
                state.reset_observation(key);
                Ok(ClaimOutcome::Reused {
                    token: None,
                    source: ReuseSource::TrustedIndex,
                })
            }
            Ok(UploadedOriginal::Verified { token }) => {
                let completed = self.complete_held(&mut held, &token)?;
                state.reset_observation(key);
                Ok(ClaimOutcome::Uploaded {
                    token,
                    completion: completed.claim,
                    claim_token: completed.token,
                })
            }
            Err(StoreError::Cancelled) => {
                let _ = self.abandon_held(&mut held);
                state.reset_observation(key);
                Err(ClaimError::Store(StoreError::Cancelled))
            }
            Err(StoreError::Changed) => {
                let _ = self.abandon_held(&mut held);
                state.reset_observation(key);
                Err(ClaimError::Store(StoreError::Changed))
            }
            Err(error) => Err(ClaimError::Store(error)),
        }
    }

    fn complete_held(
        &self,
        held: &mut HeldClaim,
        etag: &str,
    ) -> Result<CompletedClaim, ClaimError> {
        let next = complete_claim(&held.claim, etag.to_owned())?;
        let space = held.claim.resource_space_id;
        let digest = held.claim.digest;
        match self.claims.replace_claim(space, digest, &held.token, &next) {
            Ok(token) => {
                held.claim = next;
                held.token.clone_from(&token);
                Ok(CompletedClaim {
                    claim: held.claim.clone(),
                    token,
                })
            }
            Err(StoreError::Changed) => Err(ClaimError::Lost),
            Err(StoreError::Unknown) => match self.claims.read_claim(space, digest)? {
                Some(observed) if observed.claim == next => {
                    held.claim.clone_from(&observed.claim);
                    held.token.clone_from(&observed.token);
                    Ok(CompletedClaim {
                        claim: observed.claim,
                        token: observed.token,
                    })
                }
                Some(observed)
                    if !observed
                        .claim
                        .owned_by(self.writer_id, held.claim.attempt_id) =>
                {
                    Err(ClaimError::Lost)
                }
                _ => Err(ClaimError::Unconfirmed),
            },
            Err(error) => Err(error.into()),
        }
    }

    fn abandon_held(&self, held: &mut HeldClaim) -> Result<(), ClaimError> {
        if !matches!(held.claim.state, ClaimState::Held { .. }) {
            return Ok(());
        }
        let next = abandon_claim(&held.claim)?;
        let space = held.claim.resource_space_id;
        let digest = held.claim.digest;
        match self.claims.replace_claim(space, digest, &held.token, &next) {
            Ok(token) => {
                held.claim = next;
                held.token = token;
                Ok(())
            }
            Err(StoreError::Changed) => Err(ClaimError::Lost),
            Err(StoreError::Unknown) => match self.claims.read_claim(space, digest)? {
                Some(observed) if observed.claim == next => {
                    held.claim = observed.claim;
                    held.token = observed.token;
                    Ok(())
                }
                Some(observed)
                    if !observed
                        .claim
                        .owned_by(self.writer_id, held.claim.attempt_id) =>
                {
                    Err(ClaimError::Lost)
                }
                _ => Err(ClaimError::Unconfirmed),
            },
            Err(error) => Err(error.into()),
        }
    }
}

struct HeldGuard<'a> {
    claims: &'a dyn ClaimStore,
    version: &'a dyn VersionStore,
    clock: &'a dyn Clock,
    policy: super::ClaimPolicy,
    library_id: Uuid,
    held: &'a mut HeldClaim,
    root_token: String,
    resource_space: Uuid,
    flags: &'a mut GuardFlags,
}

impl HeldGuard<'_> {
    const fn inactive(&self) -> bool {
        !matches!(self.flags.state, GuardState::Active)
    }

    fn check_root(&mut self) -> StoreResult<()> {
        if self.inactive() {
            return Err(StoreError::Changed);
        }
        match self.version.head(Some(&self.root_token))? {
            None => Ok(()),
            Some(snapshot) => {
                if snapshot.head.library_id != self.library_id {
                    self.flags.state = GuardState::RootChanged;
                    return Err(StoreError::Changed);
                }
                match crate::domain::object_store::claims::claim_stage(&snapshot.head) {
                    ClaimStage::Shared
                        if snapshot.head.resource_space_id == self.resource_space =>
                    {
                        self.root_token = snapshot.token;
                        Ok(())
                    }
                    ClaimStage::Shared => {
                        self.flags.state = GuardState::SpaceChanged;
                        Err(StoreError::Changed)
                    }
                    ClaimStage::Maintenance => {
                        self.flags.state = GuardState::Maintenance;
                        Err(StoreError::Changed)
                    }
                    ClaimStage::ExclusiveInitial => {
                        self.flags.state = GuardState::RootChanged;
                        Err(StoreError::Changed)
                    }
                }
            }
        }
    }

    fn renew(&mut self) -> StoreResult<()> {
        let next =
            renew_claim(&self.held.claim, self.policy.ttl_seconds).map_err(StoreError::from)?;
        let space = self.held.claim.resource_space_id;
        let digest = self.held.claim.digest;
        let now = self.clock.now_monotonic();
        match self
            .claims
            .replace_claim(space, digest, &self.held.token, &next)
        {
            Ok(token) => {
                self.held.claim = next;
                self.held.token = token;
                self.held.last_write = now;
                Ok(())
            }
            Err(StoreError::Changed) => {
                self.flags.state = GuardState::Lost;
                Err(StoreError::Changed)
            }
            Err(StoreError::Unknown) => match self.claims.read_claim(space, digest)? {
                Some(observed) if observed.claim == next => {
                    self.held.claim = observed.claim;
                    self.held.token = observed.token;
                    self.held.last_write = now;
                    Ok(())
                }
                Some(_) => {
                    self.flags.state = GuardState::Lost;
                    Err(StoreError::Changed)
                }
                None => Err(StoreError::Unknown),
            },
            Err(error) => Err(error),
        }
    }

    fn verify_owned(&mut self) -> StoreResult<()> {
        let now = self.clock.now_monotonic();
        if renew_ready(
            now.saturating_sub(self.held.last_write),
            self.policy.renew_interval,
        ) {
            return self.renew();
        }
        match self
            .claims
            .read_claim(self.held.claim.resource_space_id, self.held.claim.digest)?
        {
            Some(observed)
                if observed.token == self.held.token
                    && observed
                        .claim
                        .owned_by(self.held.claim.writer_id, self.held.claim.attempt_id)
                    && matches!(observed.claim.state, ClaimState::Held { .. }) =>
            {
                Ok(())
            }
            Some(_) | None => {
                self.flags.state = GuardState::Lost;
                Err(StoreError::Changed)
            }
        }
    }
}

impl ClaimGuard for HeldGuard<'_> {
    fn check(&mut self) -> StoreResult<()> {
        if self.inactive() {
            return Err(StoreError::Changed);
        }
        let now = self.clock.now_monotonic();
        if renew_ready(
            now.saturating_sub(self.held.last_write),
            self.policy.renew_interval,
        ) {
            self.check_root()?;
            self.renew()?;
        }
        Ok(())
    }

    fn before_write(&mut self) -> StoreResult<()> {
        if self.inactive() {
            return Err(StoreError::Changed);
        }
        self.check_root()?;
        self.verify_owned()
    }

    fn before_complete(&mut self) -> StoreResult<()> {
        self.before_write()
    }

    fn trusted_resource(&self) -> Option<&Resource> {
        None
    }
}
