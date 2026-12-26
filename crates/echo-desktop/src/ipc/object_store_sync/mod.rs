//! Typed object-store library sync command/event DTOs.
//!
//! Every credential, signed URL and absolute library path stays native. The
//! request type is deliberately not `Serialize`/`Debug`, so a command payload
//! can never be echoed back through a status, event or error envelope.
//!
//! DTOs are grouped by command domain; the public module path re-exports every
//! type plus the deterministic TypeScript contract.

mod deletion;
mod identity;
mod initial;
mod inventory;
mod playlist;
mod preview;
mod prior;
mod repair;
mod requests;
mod status;
mod typescript;

pub use deletion::*;
pub use identity::*;
pub use initial::*;
pub use inventory::*;
pub use playlist::*;
pub use preview::*;
pub use prior::*;
pub use repair::*;
pub use requests::*;
pub use status::*;
pub use typescript::typescript;
