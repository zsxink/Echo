//! Shared trusted-evidence collection for a library root. Both the advanced
//! command backend and the event-driven round derive evidence through the same
//! path so previews and publication never disagree about verified audio.

use echo_core::application::object_store::evidence::EvidenceState as TrustedEvidenceState;
use echo_core::application::object_store::identity::Evidence;
use echo_core::application::object_store::join::{JoinError, LocalManifest};
use echo_core::application::read_accounting::ReadStage;
use echo_core::application::scan::ScanDeps;
use echo_core::domain::library::durability::LibraryReplay;
use echo_core::domain::object_store::evidence::FileEvidence;
use echo_core::domain::object_store::identity::Audio;
use echo_core::domain::object_store::Digest;
use echo_core::{LibraryRootId, RelativeMediaPath};

/// Collect verified and uncertain audio evidence for every local song. A
/// trusted file record is reused when it still matches the file stamp and
/// digest; otherwise the file is hashed once and recorded when unchanged.
///
/// # Errors
/// Reports an invalid replay or unreadable local manifest.
pub(super) fn collect(
    scan: &ScanDeps,
    root: LibraryRootId,
    replay: &LibraryReplay,
) -> Result<Evidence, JoinError> {
    let manifest = LocalManifest::read(replay, &Evidence::default())?;
    let version = scan
        .control
        .durability()
        .and_then(|durability| durability.persisted_head_sequence(root).ok().flatten())
        .unwrap_or(0);
    let trusted_store = scan.fs.trusted_files();
    let mut evidence = Evidence::default();
    for (&song_id, song) in &manifest.songs {
        let Ok(path) = RelativeMediaPath::new(song.record.media_path.as_str()) else {
            evidence.uncertain.insert(song_id);
            continue;
        };
        let Ok(stamp) = scan.fs.file_stamp(root, &path) else {
            continue;
        };
        if stamp.is_strong() {
            if let Some(trusted) = &trusted_store {
                if let TrustedEvidenceState::Trusted(record) =
                    trusted.check(root, &path, Some(&stamp))
                {
                    if record.digest() == song.digest && stamp.length() > 0 {
                        evidence.verified.insert(
                            song_id,
                            Audio {
                                digest: song.digest,
                                byte_len: stamp.length(),
                            },
                        );
                        continue;
                    }
                }
            }
        }
        if !stamp.is_strong() {
            evidence.uncertain.insert(song_id);
            continue;
        }
        let hashed = scan
            .hasher
            .hash_stage(root, &path, ReadStage::ScanHash)
            .ok()
            .and_then(|value| value.parse::<Digest>().ok());
        let after = scan.fs.file_stamp(root, &path).ok();
        let unchanged = after.is_some_and(|after| after.is_strong() && stamp.same_file(after));
        if unchanged && hashed == Some(song.digest) && stamp.length() > 0 {
            if let Some(trusted) = &trusted_store {
                trusted.record_if_missing(FileEvidence::new(
                    root,
                    scan.ids.new_operation_id(),
                    path,
                    version,
                    stamp,
                    song.digest,
                ));
            }
            evidence.verified.insert(
                song_id,
                Audio {
                    digest: song.digest,
                    byte_len: stamp.length(),
                },
            );
        } else {
            evidence.uncertain.insert(song_id);
        }
    }
    Ok(evidence)
}
