//! The platform supplies an installation secret kept outside the library and
//! its SQL projection. Only the binding-specific verifier travels with a copy.
use super::{Digest, Head, ProtocolError, Result, WriterState};
use crate::{domain::library::LibraryId, LibraryRootId};
use uuid::Uuid;

/// A platform binding. Intentionally neither serializable nor printable.
/// The installation UUID must be randomly generated and retained by the host.
#[derive(Clone, Copy)]
pub struct Installation {
    root: LibraryRootId,
    local: LibraryId,
    secret: Uuid,
}

impl Installation {
    /// # Errors
    /// Requires the externally retained v4 installation identity, never a
    /// device ID from the projection or a writer ID taken from the directory.
    pub const fn load(root: LibraryRootId, local: LibraryId, secret: Uuid) -> Result<Self> {
        if secret.get_version_num() != 4 || root.as_uuid().is_nil() || local.as_uuid().is_nil() {
            return Err(ProtocolError::Identity);
        }
        Ok(Self {
            root,
            local,
            secret,
        })
    }

    pub(crate) fn matches(self, root: LibraryRootId, local: LibraryId) -> bool {
        self.root == root && self.local == local
    }

    pub(super) fn verifier(self, writer: Uuid, library: Uuid, generation: u64) -> Digest {
        let mut bytes = b"echo.installation.v1".to_vec();
        for id in [
            self.secret,
            self.root.as_uuid(),
            self.local.as_uuid(),
            writer,
            library,
        ] {
            bytes.extend_from_slice(id.as_bytes());
        }
        bytes.extend_from_slice(&generation.to_be_bytes());
        Digest::of(&bytes)
    }

    pub(crate) fn owns(self, state: &WriterState) -> bool {
        state.verifier == Some(self.verifier(state.writer_id, state.library_id, state.generation))
    }

    /// # Errors
    /// A writer already present at the destination must be recovered instead.
    pub fn start(self, writer: Uuid, head: &Head) -> Result<WriterState> {
        WriterState::new(self, writer, head)
    }
}
