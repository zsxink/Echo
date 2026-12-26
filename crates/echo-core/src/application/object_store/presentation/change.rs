//! Classify an observed external change of an audio file without inferring
//! which shared song changed.
use crate::application::object_store::{Catalog, ObjectKey};
use crate::domain::object_store::identity::Audio;
use crate::domain::object_store::{Digest, Record, ResourceKind};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Outcome of comparing observed local audio bytes with the shared declaration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExternalAudioChange {
    /// The observed bytes still match the declaration.
    Unchanged { audio: Audio },
    /// Exactly one shared song owns the declared original. Its identity is
    /// retained and the changed content is re-verified as a new digest.
    SingleOwner {
        owner: Uuid,
        declared: Audio,
        observed: Audio,
    },
    /// Ownership is ambiguous (several shared songs, or no live owner). Keep
    /// the actual bytes and the original declaration; report a conflict and do
    /// not infer that any or all songs changed.
    Ambiguous {
        owners: Vec<Uuid>,
        declared: Audio,
        observed: Audio,
    },
}

impl ExternalAudioChange {
    /// Whether the caller must surface a conflict instead of applying a change.
    #[must_use]
    pub const fn requires_conflict(&self) -> bool {
        matches!(self, Self::Ambiguous { .. })
    }

    /// The live shared song owners of the declared digest.
    #[must_use]
    pub fn owners(&self) -> &[Uuid] {
        match self {
            Self::Unchanged { .. } => &[],
            Self::SingleOwner { owner, .. } => std::slice::from_ref(owner),
            Self::Ambiguous { owners, .. } => owners,
        }
    }
}

/// Every live shared song that owns `digest`, sorted by UUID.
#[must_use]
pub fn audio_owners(catalog: &Catalog, digest: Digest) -> Vec<Uuid> {
    let mut owners = BTreeSet::new();
    if let Some(Record::Resource { resource }) = catalog.get(ObjectKey::resource(digest)) {
        if resource.kind == ResourceKind::Audio {
            owners.extend(resource.songs.iter().copied());
        }
    }
    for record in catalog.records() {
        if let Record::Song { song_id, audio, .. } = record {
            if *audio == digest {
                owners.insert(*song_id);
            }
        }
    }
    owners.into_iter().collect()
}

/// Build the observed audio identity from actual file bytes.
#[must_use]
pub fn observed_audio(bytes: &[u8]) -> Audio {
    Audio {
        digest: Digest::of(bytes),
        byte_len: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
    }
}

/// Compare observed bytes against the shared declaration. A changed digest
/// with exactly one owner keeps that identity for re-verification; a changed
/// digest with zero or multiple owners preserves the bytes and declaration as
/// an ambiguous conflict.
#[must_use]
pub fn classify_external_audio_change(
    catalog: &Catalog,
    declared: Audio,
    observed: Audio,
) -> ExternalAudioChange {
    if declared == observed {
        return ExternalAudioChange::Unchanged { audio: declared };
    }
    let owners = audio_owners(catalog, declared.digest);
    if owners.len() == 1 && declared.digest != observed.digest && observed.byte_len > 0 {
        ExternalAudioChange::SingleOwner {
            owner: owners[0],
            declared,
            observed,
        }
    } else {
        ExternalAudioChange::Ambiguous {
            owners,
            declared,
            observed,
        }
    }
}
