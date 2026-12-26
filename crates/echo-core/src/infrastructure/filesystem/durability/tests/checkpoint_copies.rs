//! The published coverage image is validated where it lies.
use super::*;
use crate::domain::library::durability::validation_counter;

#[test]
fn a_published_image_is_validated_without_building_an_intermediate_batch() {
    let (_dir, registry, root, library, plane) = fixture();
    let change = batch(library, uuid::Uuid::new_v4(), "validated");
    commit(&registry, root, &change).unwrap();
    checkpoint::compact(
        &registry,
        &plane.validation_cache,
        root,
        &chain(&registry, root).unwrap(),
        &mut |_, _| Ok(()),
    )
    .unwrap();

    let before = validation_counter::validated_batches();
    let image = checkpoint::load(&registry, &plane.validation_cache, root)
        .unwrap()
        .expect("the published anchor");
    assert_eq!(
        image.records.len(),
        1,
        "the published image holds the library"
    );
    assert_eq!(
        validation_counter::validated_batches(),
        before,
        "the published image must be validated in place instead of through a copy of the library"
    );
}
