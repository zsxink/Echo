//! Real endpoint checks are never part of the offline workspace suite.
#[path = "support/rustfs.rs"]
mod rustfs;

#[test]
#[ignore = "requires explicit isolated RustFS test credentials"]
fn conditional_transfer_and_limited_claim_permissions() {
    let (mut writer, cleanup) = rustfs::clients();
    let capabilities = writer
        .verify_transfer_contract(&cleanup)
        .expect("isolated RustFS transfer contract");
    assert!(
        !capabilities.writer_may_delete_claims,
        "expected restricted writer to receive 403"
    );
}
