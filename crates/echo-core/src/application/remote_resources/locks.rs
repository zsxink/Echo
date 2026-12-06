//! Cross-instance serialization for each root's object publication transitions.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak};

use crate::domain::ids::LibraryRootId;
use crate::domain::sync::ObjectKey;
use crate::error::Error;

type PublicationLocks = HashMap<(LibraryRootId, ObjectKey), Weak<Mutex<()>>>;

static LOCKS: LazyLock<Mutex<PublicationLocks>> = LazyLock::new(Mutex::default);

pub(super) fn for_object(root: LibraryRootId, object: ObjectKey) -> Result<Arc<Mutex<()>>, Error> {
    let mut locks = LOCKS
        .lock()
        .map_err(|_| Error::invariant("resource publication lock table poisoned"))?;
    // Keep waiting callers' locks alive while reclaiming inactive object keys.
    // The table guard never covers I/O or waits for an object lock.
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(&(root, object)).and_then(Weak::upgrade) {
        return Ok(lock);
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert((root, object), Arc::downgrade(&lock));
    drop(locks);
    Ok(lock)
}

pub(super) fn acquire(lock: &Arc<Mutex<()>>) -> Result<MutexGuard<'_, ()>, Error> {
    lock.lock()
        .map_err(|_| Error::invariant("resource publication lock poisoned"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ids::SongId;

    #[test]
    fn inactive_object_entries_are_reclaimed_without_retaining_the_lock() {
        let root = LibraryRootId::new();
        let object = ObjectKey::Song(SongId::new());
        let lock = for_object(root, object).unwrap();
        let same = for_object(root, object).unwrap();
        assert!(Arc::ptr_eq(&lock, &same));
        let weak = Arc::downgrade(&lock);
        drop(lock);
        assert!(
            weak.upgrade().is_some(),
            "waiting callers retain the shared lock"
        );
        drop(same);
        assert!(
            weak.upgrade().is_none(),
            "the table owns only weak references"
        );
        let _other = for_object(root, ObjectKey::Song(SongId::new())).unwrap();
        assert!(!LOCKS.lock().unwrap().contains_key(&(root, object)));
    }
}
