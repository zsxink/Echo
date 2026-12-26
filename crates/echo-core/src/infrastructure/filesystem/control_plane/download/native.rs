//! One same-volume slot per operation. Persist the original inode before the
//! first request, then publish only that inode. The last checkpoint precedes
//! the rename, so either name is recoverable without guessing ownership.
#[cfg(unix)]
#[path = "native/unix.rs"]
mod handles;
#[cfg(windows)]
#[path = "native/windows.rs"]
mod handles;
mod media;

use super::{DownloadIntent, DownloadSlot, Error, LibraryRootId, Uuid};
use crate::application::ports::object_store::download::Prefix;
use crate::application::read_accounting::ReadStage;
use crate::infrastructure::filesystem::RootRegistry;
use crate::RelativeMediaPath;
use handles::{
    changed, create, directory, identity, lock, regular, remove_dir, remove_file, root, stamp, Dir,
};

use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, ErrorKind, Read, Result, Seek, Write};

const DATA: &str = "download.part";
const RECEIPT: &str = "download.json";
const TEMP: &str = "download.json.tmp";
const VERSION: u32 = 1;
const LIMIT: u64 = 1024 * 1024;
#[derive(Clone, Copy)]
enum Access {
    Read,
    Update,
    New,
}

fn parent(root: &Dir, path: &str, make: bool) -> Result<(Dir, String)> {
    let safe = RelativeMediaPath::new(path).map_err(|_| invalid())?;
    if safe.normalized() != path || path.contains(':') || path.chars().any(char::is_control) {
        return Err(invalid());
    }
    #[cfg(windows)]
    if path
        .split('/')
        .any(|part| crate::domain::text::safe_component(part) != part)
    {
        return Err(invalid());
    }
    let mut parts = path.split('/');
    let name = parts.next_back().ok_or_else(invalid)?;
    #[cfg(unix)]
    let mut at = root.try_clone()?;
    #[cfg(windows)]
    let mut at = root.clone();
    for part in parts {
        at = match directory(&at, part) {
            Err(e) if make && e.kind() == ErrorKind::NotFound => {
                create(&at, part)?;
                directory(&at, part)?
            }
            other => other?,
        };
    }
    Ok((at, name.to_owned()))
}
fn existing(parent: &Dir, name: &str, flags: Access) -> Result<Option<File>> {
    match regular(parent, name, flags) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        other => other.map(Some),
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidData,
        "download ownership or content changed",
    )
}
pub(super) fn local(source: io::Error) -> Error {
    Error::io("object-store download", source, "echo/tmp")
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Stamp {
    id: (u64, u64),
    len: u64,
    modified: (i64, i64),
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Original {
    file: Stamp,
    changed: (i64, i64),
}

fn previous(base: &Dir, intent: &DownloadIntent, verify: bool) -> Result<Option<Original>> {
    let Some((path, hash)) = &intent.previous else {
        return Ok(None);
    };
    let (dir, name) = parent(base, path, false)?;
    let mut file = regular(&dir, &name, Access::Read)?;
    let before = stamp(&file)?;
    let changed = changed(&file)?;
    if verify || cfg!(windows) {
        let mut hasher = blake3::Hasher::new();
        io::copy(&mut file, &mut hasher)?;
        if hasher.finalize().to_hex().as_str() != hash || stamp(&file)? != before {
            return Err(invalid());
        }
    }
    Ok(Some(Original {
        file: before,
        changed,
    }))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    format_version: u32,
    intent: DownloadIntent,
    root: (u64, u64),
    target_dir: (u64, u64),
    previous: Option<Original>,
    part: Stamp,
    token: String,
    digest: String,
}
impl Evidence {
    fn ready(&self) -> bool {
        self.part.len == self.intent.destination.byte_length
            && self.digest == self.intent.destination.content_hash
    }

    fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() as u64 > LIMIT {
            return Err(invalid());
        }
        let (checksum, body): (String, Self) =
            serde_json::from_slice(bytes).map_err(|_| invalid())?;
        if body.format_version != VERSION
            || checksum != body.checksum()?
            || body.part.len > body.intent.destination.byte_length
            || (body.part.len == body.intent.destination.byte_length && !body.ready())
            || body.token.len() > 4096
        {
            return Err(invalid());
        }
        Ok(body)
    }

    fn read(dir: &Dir) -> Result<Self> {
        let mut bytes = Vec::new();
        regular(dir, RECEIPT, Access::Read)?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
        Self::parse(&bytes)
    }

    fn read_or_damaged(dir: &Dir) -> Result<Option<Self>> {
        let file = match regular(dir, RECEIPT, Access::Read) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        Ok(Self::parse(&bytes).ok())
    }

    fn checksum(&self) -> Result<String> {
        let bytes = serde_json::to_vec(self).map_err(|_| invalid())?;
        Ok(blake3::hash(&bytes).to_hex().to_string())
    }

    fn save(&self, dir: &Dir) -> Result<()> {
        let bytes = serde_json::to_vec(&(self.checksum()?, self)).map_err(|_| invalid())?;
        if bytes.len() as u64 > LIMIT {
            return Err(invalid());
        }
        clear_temp(dir)?;
        let mut file = regular(dir, TEMP, Access::New)?;
        let written = file.write_all(&bytes).and_then(|()| file.sync_all());
        drop(file);
        let result = written.and_then(|()| handles::replace(dir, TEMP, RECEIPT));
        if let Err(error) = result {
            let _ = remove_file(dir, TEMP);
            return Err(error);
        }
        dir.sync_all()
    }
}

fn clear_temp(dir: &Dir) -> Result<()> {
    match regular(dir, TEMP, Access::Read) {
        Ok(file) => {
            drop(file);
            remove_file(dir, TEMP)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn reset_damaged(dir: &Dir) -> Result<()> {
    let mut present = Vec::new();
    for name in [DATA, RECEIPT, TEMP] {
        match regular(dir, name, Access::Read) {
            Ok(file) => {
                drop(file);
                present.push(name);
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    for name in present {
        remove_file(dir, name)?;
    }
    Ok(())
}

struct Slot {
    registry: RootRegistry,
    _guard: File,
    dir: Dir,
    data: File,
    evidence: Evidence,
    renamed: bool,
}

fn locate(base: &Dir, operation: Uuid, id: LibraryRootId) -> Result<(Dir, String)> {
    use crate::infrastructure::filesystem::staging::{StagingMarker, MARKER_FILE_NAME};
    let (tmp, op) = parent(base, &format!("echo/tmp/{operation}"), false)?;
    let mut marker = String::new();
    regular(&tmp, MARKER_FILE_NAME, Access::Read)?
        .take(1024)
        .read_to_string(&mut marker)?;
    if StagingMarker::parse(&marker) != Some(StagingMarker::new(id)) {
        return Err(invalid());
    }
    Ok((tmp, op))
}

pub(super) fn stage(
    registry: &RootRegistry,
    intent: &DownloadIntent,
) -> Result<Box<dyn DownloadSlot>> {
    let base = root(registry, intent.root)?;
    let (target, name) = parent(&base, &intent.destination.relative_path, true)?;
    let (tmp, op) = locate(&base, intent.operation, intent.root)?;
    let new = create(&tmp, &op)?;
    let dir = directory(&tmp, &op)?;
    let guard = lock(&dir)?;
    let target_id = identity(&target)?;
    if target_id.0 != identity(&dir)?.0 {
        return Err(invalid());
    }
    let mut space_changed = false;
    let (data, evidence, renamed) = if new {
        let (data, evidence) = match initialize(&base, &dir, &target, &name, intent) {
            Ok(pair) => pair,
            Err(error) => {
                // Only an empty, newly created directory can be removed.
                // Never unlink an occupant which raced the exclusive create.
                drop(guard);
                drop(dir);
                let _ = remove_dir(&tmp, &op);
                return Err(error);
            }
        };
        (data, evidence, false)
    } else {
        match Evidence::read_or_damaged(&dir)? {
            None => {
                reset_damaged(&dir)?;
                if existing(&target, &name, Access::Read)?.is_some() {
                    return Err(invalid());
                }
                let (data, evidence) = initialize(&base, &dir, &target, &name, intent)?;
                (data, evidence, false)
            }
            Some(mut evidence) => {
                // A repair can rotate the physical key without changing the digest
                // or business operation. A partial prefix cannot cross that boundary.
                space_changed = evidence.intent.resource_space != intent.resource_space;
                evidence.intent.resource_space = intent.resource_space;
                if evidence.intent != *intent
                    || evidence.root != identity(&base)?
                    || evidence.target_dir != target_id
                    || previous(&base, intent, false)? != evidence.previous
                {
                    return Err(invalid());
                }
                if let Some(file) = existing(&dir, DATA, Access::Update)? {
                    if stamp(&file)?.id != evidence.part.id {
                        return Err(invalid());
                    }
                    (file, evidence, false)
                } else if let Some(file) = existing(&target, &name, Access::Read)? {
                    if !evidence.ready() || stamp(&file)? != evidence.part {
                        return Err(invalid());
                    }
                    (file, evidence, true)
                } else {
                    reset_damaged(&dir)?;
                    space_changed = false;
                    let (data, evidence) = initialize(&base, &dir, &target, &name, intent)?;
                    (data, evidence, false)
                }
            }
        }
    };
    let mut slot = Slot {
        registry: registry.clone(),
        _guard: guard,
        dir,
        data,
        evidence,
        renamed,
    };
    if space_changed {
        if slot.evidence.ready() {
            slot.evidence.token.clear();
            slot.evidence.save(&slot.dir)?;
        } else {
            slot.reset()?;
        }
    }
    Ok(Box::new(slot))
}

fn initialize(
    base: &Dir,
    dir: &Dir,
    target: &Dir,
    name: &str,
    intent: &DownloadIntent,
) -> Result<(File, Evidence)> {
    if existing(target, name, Access::Read)?.is_some() {
        return Err(invalid());
    }
    let old = previous(base, intent, true)?;
    let data = regular(dir, DATA, Access::New)?;
    data.sync_all()?;
    let evidence = Evidence {
        format_version: VERSION,
        intent: intent.clone(),
        root: identity(base)?,
        target_dir: identity(target)?,
        previous: old,
        part: stamp(&data)?,
        token: String::new(),
        digest: blake3::hash(&[]).to_hex().to_string(),
    };
    evidence.save(dir)?;
    Ok((data, evidence))
}

impl Slot {
    fn restore(&mut self) -> Result<Option<Prefix>> {
        if self.evidence.ready() {
            if stamp(&self.data)? != self.evidence.part {
                return Err(invalid());
            }
            return Ok(None);
        }
        let mut hasher = blake3::Hasher::new();
        let offset = self.evidence.part.len;
        self.data.rewind()?;
        let read = io::copy(&mut (&mut self.data).take(offset), &mut hasher)?;
        self.registry
            .accounting()
            .add(ReadStage::RecoveryReread, read);
        if read != offset || hasher.finalize().to_hex().as_str() != self.evidence.digest {
            self.reset()?;
            hasher.reset();
        } else {
            // Discard only the uncommitted tail left after a failed write.
            if self.data.metadata()?.len() != offset {
                self.data.set_len(offset)?;
            }
        }
        Ok(Some(Prefix {
            offset: self.evidence.part.len,
            token: self.evidence.token.clone(),
            hasher,
        }))
    }

    fn reset(&mut self) -> Result<()> {
        if self.renamed || stamp(&self.data)?.id != self.evidence.part.id {
            return Err(invalid());
        }
        self.data.set_len(0)?;
        self.data.rewind()?;
        self.persist(&Prefix {
            offset: 0,
            token: String::new(),
            hasher: blake3::Hasher::new(),
        })
    }

    fn persist(&mut self, prefix: &Prefix) -> Result<()> {
        self.data.sync_all()?;
        let part = stamp(&self.data)?;
        if part.id != self.evidence.part.id || part.len != prefix.offset {
            return Err(invalid());
        }
        self.evidence.part = part;
        self.evidence.digest = prefix.hasher.finalize().to_hex().to_string();
        self.evidence.token.clone_from(&prefix.token);
        if self.evidence.ready() {
            media::validate(&self.data, &self.evidence.intent.mime)?;
        }
        self.evidence.save(&self.dir)
    }

    fn checked_target(&self) -> Result<(Dir, String)> {
        let intent = &self.evidence.intent;
        let base = root(&self.registry, intent.root)?;
        let (tmp, op) = locate(&base, intent.operation, intent.root)?;
        let (target, name) = parent(&base, &intent.destination.relative_path, false)?;
        if !self.evidence.ready()
            || identity(&base)? != self.evidence.root
            || identity(&directory(&tmp, &op)?)? != identity(&self.dir)?
            || identity(&target)? != self.evidence.target_dir
            || previous(&base, intent, false)? != self.evidence.previous
            || stamp(&self.data)? != self.evidence.part
            || Evidence::read(&self.dir)?.checksum()? != self.evidence.checksum()?
        {
            return Err(invalid());
        }
        Ok((target, name))
    }

    fn publish(&mut self) -> Result<()> {
        let (target, name) = self.checked_target()?;
        if !self.renamed {
            if stamp(&regular(&self.dir, DATA, Access::Read)?)? != self.evidence.part {
                return Err(invalid());
            }
            handles::publish(&self.dir, DATA, &target, &name)?;
            self.renamed = true;
        }
        target.sync_all()?;
        self.dir.sync_all()
    }

    fn verify(&self) -> Result<()> {
        let (target, name) = self.checked_target()?;
        if !self.renamed || stamp(&regular(&target, &name, Access::Read)?)? != self.evidence.part {
            return Err(invalid());
        }
        Ok(())
    }
}

impl Write for Slot {
    fn write(&mut self, buf: &[u8]) -> Result<usize> {
        let written = self.data.write(buf)?;
        self.registry
            .accounting()
            .add(ReadStage::TransferValidation, written as u64);
        Ok(written)
    }
    fn flush(&mut self) -> Result<()> {
        self.data.flush()
    }
}
impl DownloadSlot for Slot {
    fn restore(&mut self) -> std::result::Result<Option<Prefix>, Error> {
        self.restore().map_err(local)
    }
    fn restart(&mut self) -> std::result::Result<(), Error> {
        self.reset().map_err(local)
    }
    fn persist(&mut self, prefix: &Prefix) -> std::result::Result<(), Error> {
        self.persist(prefix).map_err(local)
    }
    fn publish(&mut self) -> std::result::Result<(), Error> {
        self.publish().map_err(local)
    }
    fn verify(&self) -> std::result::Result<(), Error> {
        self.verify().map_err(local)
    }
}

pub(super) fn complete(
    registry: &RootRegistry,
    id: LibraryRootId,
    operation: Uuid,
    digest: &str,
) -> Result<()> {
    let base = root(registry, id)?;
    let (tmp, op) = match locate(&base, operation, id) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    let dir = match directory(&tmp, &op) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    let guard = lock(&dir)?;
    // After unlink but before rmdir a crash can leave an empty directory.
    // No receipt means no deletion authority, even for an empty-looking slot.
    if existing(&dir, RECEIPT, Access::Read)?.is_none() {
        return Ok(());
    }
    let saved = Evidence::read(&dir)?;
    if saved.intent.operation != operation
        || saved.intent.root != id
        || saved.intent.batch_digest != digest
        || saved.root != identity(&base)?
        || !saved.ready()
    {
        return Err(invalid());
    }
    clear_temp(&dir)?;
    remove_file(&dir, RECEIPT)?;
    drop(guard);
    drop(dir);
    remove_dir(&tmp, &op)?;
    tmp.sync_all()
}
