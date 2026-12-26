//! An uncertain success must remain visible under the original token.
#[path = "support/object_store.rs"]
mod memory;
use echo_core::application::ports::object_store::{Condition, StoreError, VersionStore};
use echo_core::domain::object_store::Head;
use uuid::Uuid;

#[test]
fn stale_writer_cannot_replace_a_lost_response() {
    let store = memory::MemoryStore::default();
    let head = Head::initial(Uuid::new_v4(), Uuid::new_v4());
    let token = store.publish(Condition::Create, &head).unwrap();
    assert!(store.head(Some(&token)).unwrap().is_none());
    store.0.lock().unwrap().lose_response = true;
    let winner = head.next().unwrap();
    assert_eq!(
        store.publish(Condition::Match(&token), &winner),
        Err(StoreError::Unknown)
    );
    assert_eq!(
        store.publish(Condition::Match(&token), &head.next().unwrap()),
        Err(StoreError::Changed)
    );
    assert_eq!(store.head(None).unwrap().unwrap().head, winner);
}
