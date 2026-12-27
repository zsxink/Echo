//! Read-side assertions over the fixture's local directory and remote store.

use super::fixture::{RuntimeFixture, SONG, WRITER};
use echo_core::application::object_store::join::active_scope;
use echo_core::application::object_store::Catalog;
use echo_core::domain::object_store::{Kind, ObjectKey, Record};
use echo_core::LibraryRootId;

impl RuntimeFixture {
    pub fn latest_stats(&self) -> Option<u64> {
        let catalog = Catalog::load(self.store.as_ref()).ok()?;
        let record = catalog.get(ObjectKey::uuid(Kind::Statistics, SONG))?;
        let Record::Statistics { counters, .. } = record else {
            return None;
        };
        counters
            .iter()
            .find(|counter| counter.writer_id == WRITER)
            .map(|counter| counter.count)
    }

    pub fn stats_record_count(&self) -> usize {
        let Ok(catalog) = Catalog::load(self.store.as_ref()) else {
            return 0;
        };
        catalog
            .records()
            .filter(|record| matches!(record, Record::Statistics { .. }))
            .count()
    }

    pub fn object_store_facts(&self, root: LibraryRootId) -> Vec<String> {
        let replay = self
            .deps
            .control
            .durability()
            .unwrap()
            .replay_projection(
                root,
                echo_core::application::ports::ProjectionReplayMode::ReadOnly,
            )
            .unwrap();
        replay
            .states()
            .filter(|state| {
                state.kind == echo_core::domain::library::durability::StateKind::ObjectStore
            })
            .filter_map(|state| {
                state.payload.try_value().expect("payload")["body"]["fact"]
                    .as_str()
                    .map(str::to_owned)
            })
            .collect()
    }

    pub fn binding_active(&self, root: LibraryRootId) -> bool {
        let replay = self
            .deps
            .control
            .durability()
            .unwrap()
            .replay_projection(
                root,
                echo_core::application::ports::ProjectionReplayMode::ReadOnly,
            )
            .unwrap();
        active_scope(&replay).unwrap().is_some()
    }

    pub fn has_frozen_batch(&self, root: LibraryRootId) -> bool {
        let replay = self
            .deps
            .control
            .durability()
            .unwrap()
            .replay_projection(
                root,
                echo_core::application::ports::ProjectionReplayMode::ReadOnly,
            )
            .unwrap();
        let mut frozen = false;
        for state in replay.states() {
            if state.kind == echo_core::domain::library::durability::StateKind::ObjectStore
                && state.payload.try_value().expect("payload")["body"]["fact"] == "frozen"
            {
                frozen = !state.payload.try_value().expect("payload")["body"]["batch"].is_null();
            }
        }
        frozen
    }

    pub fn has_pending_fact(&self, root: LibraryRootId) -> bool {
        let replay = self
            .deps
            .control
            .durability()
            .unwrap()
            .replay_projection(
                root,
                echo_core::application::ports::ProjectionReplayMode::ReadOnly,
            )
            .unwrap();
        let found = replay.states().any(|state| {
            state.kind == echo_core::domain::library::durability::StateKind::ObjectStore
                && matches!(
                    state.payload.try_value().expect("payload")["body"]["fact"].as_str(),
                    Some("pending" | "candidate" | "frozen")
                )
        });
        found
    }

    pub fn library_head_sequence(&self, root: LibraryRootId) -> Option<u64> {
        self.deps
            .control
            .durability()
            .unwrap()
            .persisted_head_sequence(root)
            .unwrap()
    }
}
