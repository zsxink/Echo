//! The single-flight gate for one root's cold replay build.
//!
//! A cold read rebuilds the whole-library replay. When several readers ask
//! for the same root at the same time, only the first one may build it: the
//! others wait for that build and reuse its published result instead of
//! building a second copy of the library.

use std::sync::{Arc, Condvar, Mutex};

/// The single-flight gate for one root's cold replay build.
///
/// The first cold reader builds the replay; the others wait for that result
/// and reuse it instead of building a second copy of the whole library.
#[derive(Debug, Default)]
pub(super) struct ReplayFlight {
    /// `true` while a build is in flight.
    building: Mutex<bool>,
    /// Signalled when the in-flight build finishes, successfully or not.
    finished: Condvar,
}

/// Releases the single-flight gate even when the build fails, so a follower
/// never waits for a builder that will never publish a result.
struct ReplayFlightGuard {
    flight: Arc<ReplayFlight>,
}

impl Drop for ReplayFlightGuard {
    fn drop(&mut self) {
        let mut building = self
            .flight
            .building
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *building = false;
        drop(building);
        self.flight.finished.notify_all();
    }
}

impl ReplayFlight {
    /// Run `build` unless another caller is already building.
    ///
    /// A follower waits for the builder and then reuses whatever the builder
    /// published. When the builder published nothing reusable (it failed, or
    /// it published something this caller cannot use), the follower builds the
    /// value itself rather than waiting for a builder that will never come
    /// back.
    ///
    /// The gate is released even when the build fails.
    pub(super) fn run<T, E>(
        self: &Arc<Self>,
        reuse: impl Fn() -> Result<Option<T>, E>,
        build: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let mut building = self
            .building
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *building {
            building = self
                .finished
                .wait(building)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(value) = reuse()? {
                return Ok(value);
            }
        }
        *building = true;
        drop(building);
        // The guard releases the gate even when the build fails, so a follower
        // never waits for a builder that will never publish a result.
        let _guard = ReplayFlightGuard {
            flight: Arc::clone(self),
        };
        build()
    }
}
