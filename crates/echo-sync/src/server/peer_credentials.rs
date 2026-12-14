//! In-memory bearer verification and authorization generation capture.

use std::sync::{atomic::Ordering, Arc, Mutex};

use axum::http::HeaderMap;
use echo_core::application::ports::HostPeerAuthorizationPort;
use echo_core::domain::sync::DeviceId;

use crate::pairing::{PairingError, PairingGrantDto, PairingPort, PendingPairingRequest};

use super::{pairing_provisioning_failure, HostApiState};

pub(super) type PeerCredentialHashes = Arc<Mutex<Vec<ActiveCredential>>>;

#[derive(Clone)]
pub(super) struct ActiveCredential {
    pub device: DeviceId,
    pub token_hash: [u8; 32],
    pub generation: Option<[u8; 16]>,
}

pub(super) fn authenticate<'a>(
    headers: &HeaderMap,
    peers: &'a [ActiveCredential],
) -> Option<&'a ActiveCredential> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|header| header.to_str().ok())?;
    let provided = value.strip_prefix("Bearer ")?;
    let digest = blake3::hash(provided.as_bytes());
    peers
        .iter()
        .find(|credential| constant_time_eq(digest.as_bytes(), &credential.token_hash))
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    for index in 0..left.len().max(right.len()) {
        difference |= usize::from(
            left.get(index).copied().unwrap_or(0) ^ right.get(index).copied().unwrap_or(0),
        );
    }
    difference == 0
}

impl HostApiState {
    pub(super) fn activate_pairing_credential(
        &self,
        request: &PendingPairingRequest,
        grant: &PairingGrantDto,
        port: &dyn PairingPort,
        authorization: &dyn HostPeerAuthorizationPort,
    ) -> Result<(), PairingError> {
        if !self.active.load(Ordering::Acquire) {
            return Err(PairingError::Unavailable);
        }
        if grant.binding != self.binding {
            return Err(PairingError::InvalidRequest);
        }
        if !authorization
            .peer_is_authorized(self.binding, grant.device_id)
            .map_err(|_| pairing_provisioning_failure("authorization_activation_lookup"))?
        {
            return Err(pairing_provisioning_failure(
                "authorization_activation_rejected",
            ));
        }
        let hash = *blake3::hash(grant.bearer_token.as_bytes()).as_bytes();
        let generation = if self.applied_checkpoints.is_some() {
            Some(port.approved_authorization_generation(request)?)
        } else {
            None
        };
        let mut credentials = self
            .peer_credentials
            .lock()
            .map_err(|_| PairingError::Unavailable)?;
        if let Some(active) = credentials
            .iter()
            .find(|credential| credential.device == grant.device_id)
        {
            if active.token_hash == hash && active.generation == generation {
                // Retried pairing reuses the same durable grant and is
                // idempotent for the live authentication set.
                return Ok(());
            }
            return Err(pairing_provisioning_failure("duplicate_active_credential"));
        }
        if credentials
            .iter()
            .any(|credential| credential.token_hash == hash)
        {
            return Err(pairing_provisioning_failure("duplicate_active_credential"));
        }
        if credentials.len() >= 32 {
            return Err(PairingError::Capacity);
        }
        credentials.push(ActiveCredential {
            device: grant.device_id,
            token_hash: hash,
            generation,
        });
        drop(credentials);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_comparison_rejects_prefix_length_and_content_mismatches() {
        let token = b"0123456789abcdef0123456789abcdef";
        let device = DeviceId::new();
        let peers = [ActiveCredential {
            device,
            token_hash: *blake3::hash(token).as_bytes(),
            generation: None,
        }];
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            "Bearer 0123456789abcdef0123456789abcdef".parse().unwrap(),
        );
        assert_eq!(
            authenticate(&headers, &peers).map(|credential| credential.device),
            Some(device)
        );
        headers.insert(
            "authorization",
            "Bearer 0123456789abcdef0123456789abcdeg".parse().unwrap(),
        );
        assert!(authenticate(&headers, &peers).is_none());
        headers.insert(
            "authorization",
            "Basic 0123456789abcdef0123456789abcdef".parse().unwrap(),
        );
        assert!(authenticate(&headers, &peers).is_none());
    }
}
