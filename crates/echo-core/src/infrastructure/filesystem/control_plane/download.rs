//! Private download staging. Only implementations with a native exclusive
//! rename can publish. Unsupported platforms must never emulate it with a
//! check followed by a replacing rename.
use super::RootControlPlane;
use crate::application::ports::object_store::download::{
    DownloadFiles, DownloadIntent, DownloadSlot,
};
use crate::{error::Error, LibraryRootId};
use uuid::Uuid;

#[cfg(any(
    windows,
    target_vendor = "apple",
    target_os = "linux",
    target_os = "android"
))]
mod native;

#[cfg(any(
    windows,
    target_vendor = "apple",
    target_os = "linux",
    target_os = "android"
))]
impl DownloadFiles for RootControlPlane {
    fn stage(&self, intent: &DownloadIntent) -> Result<Box<dyn DownloadSlot>, Error> {
        let path = crate::RelativeMediaPath::new(&intent.destination.relative_path)?;
        if !(path.normalized().starts_with("media/")
            || path.normalized() == format!("echo/assets/{}", intent.destination.content_hash))
        {
            return Err(Error::conflict("unmanaged download destination"));
        }
        self.registry.resolve_relative(intent.root, &path)?;
        crate::infrastructure::filesystem::StagingManager::new(self.registry.clone())
            .ensure_dir(intent.root)?;
        native::stage(&self.registry, intent).map_err(native::local)
    }

    fn complete(
        &self,
        root: LibraryRootId,
        operation: Uuid,
        batch_digest: &str,
    ) -> Result<(), Error> {
        native::complete(&self.registry, root, operation, batch_digest).map_err(native::local)
    }
}

#[cfg(not(any(
    windows,
    target_vendor = "apple",
    target_os = "linux",
    target_os = "android"
)))]
impl DownloadFiles for RootControlPlane {
    fn stage(&self, _: &DownloadIntent) -> Result<Box<dyn DownloadSlot>, Error> {
        Err(Error::unavailable(
            "object-store download",
            "exclusive rename unsupported",
        ))
    }

    fn complete(&self, _: LibraryRootId, _: Uuid, _: &str) -> Result<(), Error> {
        Ok(())
    }
}
