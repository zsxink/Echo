//! Test support module: store double, fixture and read-side assertions.
#![allow(dead_code)]

#[path = "support/assertions.rs"]
mod assertions;
#[path = "support/build.rs"]
mod build;
#[path = "support/fixture.rs"]
mod fixture;
#[path = "support/store.rs"]
mod store;

pub use fixture::*;
#[allow(unused_imports)]
pub use store::RuntimeStore;
