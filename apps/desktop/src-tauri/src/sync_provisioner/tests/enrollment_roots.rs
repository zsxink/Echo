//! Enrollment root preparation preserves existing user content.

use super::*;

#[test]
fn selected_empty_library_scaffold_is_enrollable_but_user_content_is_not() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("library");
    std::fs::create_dir(&root).unwrap();
    prepared_empty_library(&root);
    std::fs::create_dir(root.join("media")).unwrap();
    assert!(is_empty_enrollment_root(&root));

    std::fs::write(root.join("media/track.flac"), b"audio").unwrap();
    assert!(!is_empty_enrollment_root(&root));
}

#[test]
fn enrollment_scaffold_rejects_unrelated_files_and_forged_staging_markers() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("library");
    std::fs::create_dir(&root).unwrap();
    prepared_empty_library(&root);
    assert!(is_empty_enrollment_root(&root));

    std::fs::write(root.join("notes.txt"), b"keep me").unwrap();
    assert!(!is_empty_enrollment_root(&root));
    std::fs::remove_file(root.join("notes.txt")).unwrap();
    std::fs::write(
        root.join("echo/tmp").join(EMPTY_LIBRARY_STAGING_MARKER),
        b"not Echo's marker",
    )
    .unwrap();
    assert!(!is_empty_enrollment_root(&root));
}

#[test]
fn first_pairing_prepares_only_an_empty_selected_directory_for_enrollment() {
    let directory = tempfile::tempdir().unwrap();
    let empty = directory.path().join("empty-library");
    std::fs::create_dir(&empty).unwrap();
    let root = derive_root_id(&empty.canonicalize().unwrap());
    prepare_empty_enrollment_root(&empty, root).unwrap();
    assert!(is_empty_enrollment_root(&empty));
    let manifest: echo_core::domain::library::LibraryManifest =
        serde_json::from_slice(&std::fs::read(empty.join("echo/manifest.json")).unwrap()).unwrap();
    assert!(manifest.is_compatible());
    let marker =
        std::fs::read_to_string(empty.join("echo/tmp").join(EMPTY_LIBRARY_STAGING_MARKER)).unwrap();
    assert_eq!(StagingMarker::parse(&marker).unwrap().root, root);

    let occupied = directory.path().join("occupied-library");
    std::fs::create_dir(&occupied).unwrap();
    std::fs::write(occupied.join("keep.txt"), b"user data").unwrap();
    assert_eq!(
        prepare_empty_enrollment_root(&occupied, LibraryRootId::new()),
        Err(SyncRuntimeError::LibraryUnavailable)
    );
    assert_eq!(
        std::fs::read(occupied.join("keep.txt")).unwrap(),
        b"user data"
    );
    assert!(!occupied.join("echo").exists());
}

#[test]
fn enrollment_initializes_a_valid_manifest_without_replacing_existing_content() {
    let directory = tempfile::tempdir().unwrap();
    let root_path = directory.path().join("library");
    std::fs::create_dir_all(root_path.join("media")).unwrap();
    let media = root_path.join("media/keep.flac");
    std::fs::write(&media, b"existing audio").unwrap();
    let root = derive_root_id(&root_path.canonicalize().unwrap());
    prepare_enrollment_root(&root_path, root).unwrap();
    let path = root_path.join("echo/manifest.json");
    let original = std::fs::read(&path).unwrap();
    let manifest: echo_core::domain::library::LibraryManifest =
        serde_json::from_slice(&original).unwrap();
    assert!(manifest.is_compatible());
    prepare_enrollment_root(&root_path, root).unwrap();
    assert_eq!(std::fs::read(path).unwrap(), original);
    assert_eq!(std::fs::read(media).unwrap(), b"existing audio");
}
