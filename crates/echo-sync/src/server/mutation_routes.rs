//! Host mutation submission: validation, arbitration input, confirmation.

#[allow(clippy::wildcard_imports)]
use super::*;

use axum::extract::{FromRequest, Request};
use echo_core::application::ports::BatchConfirmationEntry;
use echo_core::application::sync::{ConfirmHostMutation, ConfirmHostMutationBatch};
use echo_core::domain::sync::MutationCandidate;
use echo_core::error::Error;

use crate::protocol::{validate_mutation, MutationAck, MAX_MUTATION_BATCH};

pub(super) async fn submit_mutation(
    State(state): State<HostApiState>,
    headers: HeaderMap,
    Json(mutation): Json<MutationDto>,
) -> Response<Body> {
    let Some(authenticated_device) = state.authenticated_device(&headers) else {
        return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    if !peer_is_currently_authorized(&state, authenticated_device).await {
        return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if !allow_request(&state, authenticated_device) {
        return api_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    }
    match confirm_one(&state, authenticated_device, mutation).await {
        Ok(ack) => match public_ack(ack) {
            Ok(ack) => {
                authorized_response(&state, authenticated_device, Json(ack).into_response()).await
            }
            Err(_) => api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "invalid_confirmation_outcome",
            ),
        },
        Err((status, code)) => api_error(status, code),
    }
}

pub(super) async fn submit_mutation_batch(
    State(state): State<HostApiState>,
    request: Request,
) -> Response<Body> {
    let Some(device) = state.authenticated_device(request.headers()) else {
        return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    if !peer_is_currently_authorized(&state, device).await {
        return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if !allow_mutation_batch_request(&state, device) {
        return api_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    }
    let mutations = match Json::<Vec<MutationDto>>::from_request(request, &state).await {
        Ok(Json(mutations)) => mutations,
        Err(rejection) => return rejection.into_response(),
    };
    if !(1..=MAX_MUTATION_BATCH).contains(&mutations.len()) {
        return api_error(StatusCode::BAD_REQUEST, "invalid_mutation_batch_size");
    }
    // A body upload can outlast the original authorization check.
    if !peer_is_currently_authorized(&state, device).await {
        return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if let Some(batch) = state.batch_ledger.as_ref() {
        let entries = mutations
            .iter()
            .map(|mutation| {
                validate_envelope(&state, device, mutation)?;
                into_entry(&state, mutation.clone())
            })
            .collect::<Result<Vec<_>, _>>();
        let entries = match entries {
            Ok(entries) => entries,
            Err((status, code)) => return api_error(status, code),
        };
        if let Err((status, code)) = verify_batch_resources(&state, device, &mutations).await {
            return api_error(status, code);
        }
        let batch = Arc::clone(batch);
        let binding = state.binding;
        let checkpoint = Arc::clone(&state.checkpoint);
        match tokio::task::spawn_blocking(move || {
            let Some(staged) = batch.stage_fresh_peer_batch(binding, &entries)? else {
                return Ok(None);
            };
            ConfirmHostMutationBatch::new(batch.as_ref(), checkpoint.as_ref())
                .publish_staged(&staged)?;
            let acks: Vec<_> = staged
                .into_iter()
                .map(|confirmation| MutationAck { confirmation })
                .collect();
            Ok::<_, echo_core::error::Error>(Some(acks))
        })
        .await
        {
            Ok(Ok(Some(acks))) => {
                // Only after the publication transaction committed: an early
                // broadcast would wake a hold onto the previous page.
                state.notify_change();
                let Ok(acks) = acks
                    .into_iter()
                    .map(public_ack)
                    .collect::<Result<Vec<_>, _>>()
                else {
                    return api_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "invalid_confirmation_outcome",
                    );
                };
                return authorized_response(&state, device, Json(acks).into_response()).await;
            }
            Ok(Ok(None)) => {} // An existing receipt or pending checkpoint needs individual replay.
            Ok(Err(_)) => return api_error(StatusCode::CONFLICT, "mutation_rejected"),
            Err(_) => return api_error(StatusCode::SERVICE_UNAVAILABLE, "host_unavailable"),
        }
    }
    let mut acks = Vec::with_capacity(mutations.len());
    for mutation in mutations {
        let ack = match confirm_one(&state, device, mutation).await {
            Ok(ack) => ack,
            Err((status, code)) => return api_error(status, code),
        };
        // This also authorizes the next confirmation. A revoked device
        // receives no receipts and cannot advance the rest of the batch.
        if !peer_is_currently_authorized(&state, device).await {
            return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
        }
        let Ok(ack) = public_ack(ack) else {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "invalid_confirmation_outcome",
            );
        };
        let rejected = ack.confirmation.checkpoint.is_none();
        acks.push(ack);
        if rejected {
            break;
        }
    }
    Json(acks).into_response()
}

/// Remove batch recovery metadata at the wire boundary while retaining every
/// confirmation outcome used by the replica to accept, reject, or re-anchor.
fn public_ack(mut ack: MutationAck) -> Result<MutationAck, Error> {
    let mut outcome: serde_json::Value = serde_json::from_str(&ack.confirmation.outcome_json)
        .map_err(|error| Error::conflict(format!("invalid confirmation outcome: {error}")))?;
    let fields = outcome
        .as_object_mut()
        .ok_or_else(|| Error::conflict("confirmation outcome must be an object"))?;
    if fields.remove("batch_operation").is_some() {
        ack.confirmation.outcome_json =
            serde_json::to_string(&outcome).map_err(|error| Error::conflict(error.to_string()))?;
    }
    Ok(ack)
}

/// Verify every resource a batch declares, once, before it is staged.
///
/// Doing this up front is what lets a batch that carries media references run
/// as one transaction instead of degrading to one transaction per mutation.
async fn verify_batch_resources(
    state: &HostApiState,
    device: DeviceId,
    mutations: &[MutationDto],
) -> Result<(), (StatusCode, &'static str)> {
    let references: Vec<_> = mutations
        .iter()
        .flat_map(|mutation| mutation.resource_refs.iter().cloned())
        .collect();
    if references.is_empty() {
        return Ok(());
    }
    let resources = state.resources.as_ref().map(Arc::clone).ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        "resource_storage_unavailable",
    ))?;
    let binding = state.binding;
    match tokio::task::spawn_blocking(move || {
        references
            .iter()
            .try_for_each(|reference| resources.verify_complete(binding, reference))
    })
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(_)) => return Err((StatusCode::CONFLICT, "resource_not_complete")),
        Err(_) => {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "resource_storage_unavailable",
            ))
        }
    }
    // Revocation or stop may happen while a large file is being verified.
    if !peer_is_currently_authorized(state, device).await {
        return Err((StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    Ok(())
}

async fn confirm_one(
    state: &HostApiState,
    authenticated_device: DeviceId,
    mutation: MutationDto,
) -> Result<MutationAck, (StatusCode, &'static str)> {
    validate_envelope(state, authenticated_device, &mutation)?;
    if !mutation.resource_refs.is_empty() {
        let resources = state.resources.as_ref().map(Arc::clone).ok_or((
            StatusCode::SERVICE_UNAVAILABLE,
            "resource_storage_unavailable",
        ))?;
        let binding = state.binding;
        let references = mutation.resource_refs.clone();
        match tokio::task::spawn_blocking(move || {
            references
                .iter()
                .try_for_each(|reference| resources.verify_complete(binding, reference))
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return Err((StatusCode::CONFLICT, "resource_not_complete")),
            Err(_) => {
                return Err((
                    StatusCode::SERVICE_UNAVAILABLE,
                    "resource_storage_unavailable",
                ))
            }
        }
        // Revocation or stop may happen while a large file is being verified.
        if !peer_is_currently_authorized(state, authenticated_device).await {
            return Err((StatusCode::UNAUTHORIZED, "unauthorized"));
        }
    }
    let entry = into_entry(state, mutation)?;
    let ledger = Arc::clone(&state.ledger);
    let checkpoint = Arc::clone(&state.checkpoint);
    let binding = state.binding;
    match tokio::task::spawn_blocking(move || {
        ConfirmHostMutation::new(ledger.as_ref(), checkpoint.as_ref()).execute_at(
            binding,
            &entry.candidate,
            entry.changed_at_ms,
        )
    })
    .await
    {
        Ok(Ok(confirmation)) => {
            // After the confirmation committed; a rejection publishes nothing.
            if confirmation.checkpoint.is_some() {
                state.notify_change();
            }
            Ok(MutationAck { confirmation })
        }
        Ok(Err(_)) => Err((StatusCode::CONFLICT, "mutation_rejected")),
        Err(_) => Err((StatusCode::SERVICE_UNAVAILABLE, "host_unavailable")),
    }
}

fn validate_envelope(
    state: &HostApiState,
    authenticated_device: DeviceId,
    mutation: &MutationDto,
) -> Result<(), (StatusCode, &'static str)> {
    if authenticated_device != mutation.origin_device_id {
        return Err((StatusCode::FORBIDDEN, "origin_device_mismatch"));
    }
    if mutation.binding != state.binding {
        return Err((StatusCode::CONFLICT, "library_binding_mismatch"));
    }
    if validate_mutation(mutation).is_err() {
        return Err((StatusCode::BAD_REQUEST, "invalid_mutation"));
    }
    Ok(())
}

fn into_entry(
    state: &HostApiState,
    mutation: MutationDto,
) -> Result<BatchConfirmationEntry, (StatusCode, &'static str)> {
    let Ok(resource_refs) = mutation
        .resource_refs
        .iter()
        .map(crate::protocol::ResourceRefDto::to_manifest)
        .collect::<Result<Vec<_>, _>>()
    else {
        return Err((StatusCode::BAD_REQUEST, "invalid_resource_reference"));
    };
    let candidate = MutationCandidate {
        resource_refs,
        mutation_id: mutation.mutation_id,
        origin_device_id: mutation.origin_device_id,
        origin_seq: mutation.origin_seq,
        previous_mutation_id: mutation.previous_mutation_id,
        object: mutation.object,
        base_object_version: mutation.base_object_version,
        payload: mutation.payload,
    };
    Ok(BatchConfirmationEntry {
        candidate,
        changed_at_ms: state.arbitrated_changed_at_ms(mutation.changed_at_ms),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use echo_core::domain::sync::MutationId;

    fn ack(outcome_json: &str) -> MutationAck {
        MutationAck {
            confirmation: echo_core::application::ports::StagedConfirmation {
                mutation_id: MutationId::new(),
                outcome_json: outcome_json.to_owned(),
                checkpoint: None,
            },
        }
    }

    #[test]
    fn public_ack_removes_only_batch_recovery_metadata() {
        let result = public_ack(ack(
            r#"{"accepted":false,"reason":"WrongObject","batch_operation":"private-id","origin_seq":9}"#,
        ))
        .unwrap();
        let outcome: serde_json::Value =
            serde_json::from_str(&result.confirmation.outcome_json).unwrap();
        assert_eq!(outcome["accepted"], false);
        assert_eq!(outcome["reason"], "WrongObject");
        assert_eq!(outcome["origin_seq"], 9);
        assert!(outcome.get("batch_operation").is_none());
    }

    #[test]
    fn public_ack_rejects_malformed_outcomes() {
        assert!(public_ack(ack("not json")).is_err());
        assert!(public_ack(ack("[]")).is_err());
    }

    #[test]
    fn public_ack_preserves_outcome_bytes_without_private_metadata() {
        let original = r#"{ "accepted": true, "reason": null }"#;
        let result = public_ack(ack(original)).unwrap();
        assert_eq!(result.confirmation.outcome_json, original);
    }
}
