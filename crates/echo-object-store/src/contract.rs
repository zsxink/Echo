//! Explicit compatibility test. Never schedule this while a library is idle.
use crate::{bounded, etag, S3Client};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_core::domain::object_store::{
    claim_key, Claim, ClaimState, Digest, Document, MAX_CLAIM_BYTES,
};
use reqwest::{Method, StatusCode};
use uuid::Uuid;

#[derive(Debug, Eq, PartialEq)]
pub struct TransferCapabilities {
    /// An endpoint supporting conditional deletion does not imply that a
    /// writer can remove its own completed claim.
    pub writer_may_delete_claims: bool,
}

const PAYLOAD: &[u8] = b"echo transfer contract";
const STALE: &str = "\"00000000000000000000000000000000\"";

impl S3Client {
    /// Probe conditional transfer and cleanup semantics using fresh names.
    /// The ordinary writer and the separate maintenance client must point
    /// at the exact same target. No existing catalog or media is touched.
    ///
    /// # Errors
    /// Rejects missing permissions, broken conditions, unexpected responses,
    /// or a failed cleanup. Only a denied ordinary claim deletion is optional.
    pub fn verify_transfer_contract(
        &mut self,
        maintenance: &Self,
    ) -> StoreResult<TransferCapabilities> {
        let result = self.run_contract(maintenance);
        self.verified = result.is_ok();
        self.multipart_verified = result.is_ok();
        result
    }

    /// Check conditional completion using only the ordinary writer credential.
    /// Run after verifying ordinary conditions. Keep any residual for maintenance.
    ///
    /// # Errors
    /// Fails closed on denied, ambiguous or unsafe multipart operations.
    pub fn verify_multipart_conditions(&mut self) -> StoreResult<crate::Probe> {
        self.require_verified()?;
        self.multipart_verified = false;
        let key = format!("probe/{}/multipart", Uuid::new_v4());
        self.probe_multipart(&key)?;
        self.multipart_verified = true;
        Ok(crate::Probe {
            residual: Some(key),
        })
    }

    fn run_contract(&mut self, maintenance: &Self) -> StoreResult<TransferCapabilities> {
        if self.endpoint != maintenance.endpoint
            || !maintenance.credentials.permits_cleanup()
            || self.credentials.permits_cleanup()
        {
            return Err(StoreError::Denied);
        }
        let conditions = self.verify_conditions()?;
        if let Some(key) = conditions.residual {
            maintenance.remove_probe(&key)?;
        }
        let space = Uuid::new_v4();
        let key = format!("probe/{space}/multipart");
        let claim = claim_key(space, Digest::of(PAYLOAD));
        let result = self
            .probe_multipart(&key)
            .and_then(|()| self.probe_claim(&claim, space, maintenance));
        let cleanup = maintenance.remove_probe(&key);
        let claim_cleanup = maintenance.remove_probe(&claim);
        let capabilities = result?;
        cleanup?;
        claim_cleanup?;
        Ok(capabilities)
    }

    fn remove_probe(&self, key: &str) -> StoreResult<()> {
        match self.request(Method::HEAD, key, &[], &[], vec![]) {
            Ok(res) => self.delete_matching(key, &etag(&res)?),
            Err(StoreError::Missing) => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn probe_multipart(&self, key: &str) -> StoreResult<()> {
        let winner = self.probe_attempt(key, PAYLOAD)?;
        require_changed(&self.probe_attempt(key, b"must not replace"))?;
        let total = PAYLOAD.len() as u64;
        let suffix = self.range(key, &winner, 5, total)?;
        if bounded(suffix, PAYLOAD.len())? != PAYLOAD[5..] {
            return Err(StoreError::Incompatible);
        }
        require_changed(&self.range(key, STALE, 5, total))
    }

    fn probe_attempt(&self, key: &str, body: &[u8]) -> StoreResult<String> {
        let id = self.begin_upload(key)?;
        let result = self
            .put_part(key, &id, 1, body.to_vec())
            .and_then(|tag| self.complete_upload(key, &id, &[tag]));
        if result.is_err() {
            self.abort_upload(key, &id)?;
        }
        result
    }

    fn probe_claim(
        &self,
        key: &str,
        space: Uuid,
        maintenance: &Self,
    ) -> StoreResult<TransferCapabilities> {
        let a = Claim {
            format_version: 1,
            library_id: Uuid::new_v4(),
            resource_space_id: space,
            digest: Digest::of(PAYLOAD),
            byte_len: PAYLOAD.len() as u64,
            writer_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            sequence: 1,
            state: ClaimState::Held { ttl_seconds: 60 },
        };
        let b = Claim {
            writer_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            ..a.clone()
        };
        let create = |claim: &Claim| -> StoreResult<String> {
            etag(&self.request(
                Method::PUT,
                key,
                &[],
                &[("if-none-match", "*")],
                claim.encode()?,
            )?)
        };
        let (first, second) = std::thread::scope(|scope| {
            let request = scope.spawn(|| create(&a));
            let other = create(&b);
            Ok::<_, StoreError>((request.join().map_err(|_| StoreError::Unavailable)?, other))
        })?;
        let (mut owner, old_tag) = match (first, second) {
            (Ok(token), Err(StoreError::Changed)) => (a, token),
            (Err(StoreError::Changed), Ok(token)) => (b, token),
            _ => return Err(StoreError::Incompatible),
        };
        self.check_claim(key, &owner, &old_tag)?;
        owner.sequence += 1;
        owner.state = ClaimState::Abandoned {};
        let token = etag(&self.request(
            Method::PUT,
            key,
            &[],
            &[("if-match", &old_tag)],
            owner.encode()?,
        )?)?;
        require_changed(&self.request(
            Method::PUT,
            key,
            &[],
            &[("if-match", &old_tag)],
            owner.encode()?,
        ))?;
        require_changed(&maintenance.delete_matching(key, &old_tag))?;
        self.check_claim(key, &owner, &token)?;
        let deletion = self.send(Method::DELETE, key, &[], &[("if-match", &token)], vec![])?;
        let writer_may_delete_claims = match deletion.status() {
            StatusCode::NO_CONTENT => true,
            StatusCode::FORBIDDEN => {
                // A forbidden delete must not turn into a retry loop. The
                // maintenance credential can remove only this observed version.
                self.check_claim(key, &owner, &token)?;
                maintenance.delete_matching(key, &token)?;
                false
            }
            _ => return Err(StoreError::Incompatible),
        };
        if !matches!(
            self.request(Method::HEAD, key, &[], &[], vec![]),
            Err(StoreError::Missing)
        ) {
            return Err(StoreError::Incompatible);
        }
        Ok(TransferCapabilities {
            writer_may_delete_claims,
        })
    }

    fn check_claim(&self, key: &str, expected: &Claim, token: &str) -> StoreResult<()> {
        let response = self.request(Method::GET, key, &[], &[], vec![])?;
        if etag(&response)? != token
            || Claim::decode(&bounded(response, MAX_CLAIM_BYTES)?)? != *expected
        {
            return Err(StoreError::Incompatible);
        }
        Ok(())
    }
}

const fn require_changed<T>(result: &StoreResult<T>) -> StoreResult<()> {
    match result {
        Err(StoreError::Changed) => Ok(()),
        Err(e) => Err(*e),
        Ok(_) => Err(StoreError::Incompatible),
    }
}
