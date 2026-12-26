//! Deterministic batch plan: merge same-digest references and order by full
//! digest so each device holds at most one claim at a time.
use std::collections::BTreeMap;

use super::ClaimError;
use crate::domain::object_store::claims::TransferKey;
use crate::domain::object_store::{Digest, Record, Resource};
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransferTask {
    pub key: TransferKey,
    /// Representative record used to transfer the bytes once.
    pub resource: Resource,
    /// Every local reference that shares this digest's result.
    pub references: Vec<Resource>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransferPlan {
    pub library_id: Uuid,
    pub resource_space_id: Uuid,
    pub tasks: Vec<TransferTask>,
}

impl TransferPlan {
    /// Group resources by complete digest and sort by digest bytes.
    ///
    /// # Errors
    /// Rejects invalid resources, another resource space or inconsistent
    /// metadata for the same digest.
    pub fn new(
        library_id: Uuid,
        resource_space_id: Uuid,
        resources: impl IntoIterator<Item = Resource>,
    ) -> Result<Self, ClaimError> {
        let mut grouped: BTreeMap<Digest, TransferTask> = BTreeMap::new();
        for resource in resources {
            Record::Resource {
                resource: resource.clone(),
            }
            .validate()
            .map_err(ClaimError::Protocol)?;
            if resource.resource_space_id != resource_space_id {
                return Err(ClaimError::Invalid(
                    "resource space does not match the transfer plan",
                ));
            }
            if let Some(task) = grouped.get_mut(&resource.digest) {
                if task.resource.byte_len != resource.byte_len
                    || task.resource.kind != resource.kind
                    || task.resource.mime != resource.mime
                {
                    return Err(ClaimError::Invalid(
                        "same digest has inconsistent resource metadata",
                    ));
                }
                task.references.push(resource);
            } else {
                let key = TransferKey::new(library_id, resource_space_id, resource.digest);
                grouped.insert(
                    resource.digest,
                    TransferTask {
                        key,
                        resource: resource.clone(),
                        references: vec![resource],
                    },
                );
            }
        }
        Ok(Self {
            library_id,
            resource_space_id,
            tasks: grouped.into_values().collect(),
        })
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.tasks.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &TransferTask> {
        self.tasks.iter()
    }
}
