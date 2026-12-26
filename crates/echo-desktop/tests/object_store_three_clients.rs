//! Explicit three-client object-store acceptance over an isolated `RustFS`
//! prefix (task 6.1).
//!
//! The only test in this target is `#[ignore]`d: an ordinary `cargo test`
//! compiles it but never touches the network. Run it explicitly with the
//! isolated environment loaded:
//!
//! ```sh
//! set -a; . "$HOME/.config/echo/rustfs-test.env"; set +a
//! cargo test -p echo-desktop --test object_store_three_clients -- --ignored --nocapture
//! ```
//!
//! All output is redacted: short UUID/digest prefixes and logical media paths
//! only, never endpoints, credentials, signed URLs or the credential file.

#![allow(dead_code)]

#[path = "object_store_three_clients/client.rs"]
mod client;
#[path = "object_store_three_clients/env.rs"]
mod env;
#[path = "object_store_three_clients/playback.rs"]
mod playback;
#[path = "object_store_three_clients/scenario/mod.rs"]
mod scenario;
#[path = "object_store_three_clients/summary.rs"]
mod summary;
#[path = "object_store_three_clients/switch.rs"]
mod switch;

#[test]
#[ignore = "explicit isolated RustFS acceptance; run with --ignored and ECHO_SYNC_* configured"]
fn three_clients_real_rustfs() {
    scenario::run();
}
