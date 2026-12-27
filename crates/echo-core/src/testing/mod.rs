//! Test-only support that is not part of the production build.
//!
//! The module lives under a `testing` component so the architecture guard
//! treats it as test infrastructure: the counting allocator below is the only
//! place in Core that needs `unsafe`, and the guard exempts test sources from
//! the production-unsafe rule.
#[cfg(test)]
pub(crate) mod heap_probe;
