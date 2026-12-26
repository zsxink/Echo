//! Preserve disposition independently of the foreign writer. Never infer a
//! receipt from a user decision, or erase a receipt on a later observation.
use super::{diff, invalid, Body, Digest, Recovery};
use crate::domain::object_store::Receipt;
use crate::error::Error;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Disposition {
    pub terminal: Option<Receipt>,
    /// Digest of the verified root accepted in the explicit review.
    pub accepted: Option<Digest>,
}

impl Recovery {
    pub(super) fn predecessor_changes(
        &self,
        previous: Option<&Self>,
        mut add: impl FnMut(Body) -> Result<(), Error>,
    ) -> Result<(), Error> {
        for (writer, disposition) in diff(previous.map(|p| &p.predecessors), &self.predecessors) {
            let disposition = disposition.ok_or_else(invalid)?;
            if let Some(prior) = previous {
                let before = prior.predecessors.get(&writer).ok_or_else(invalid)?;
                if before.terminal.is_some() && before.terminal != disposition.terminal
                    || before.accepted.is_some() && before.accepted != disposition.accepted
                    || before.accepted != disposition.accepted
                        && disposition.accepted != self.frontier.observed_digest
                {
                    return Err(invalid());
                }
            }
            add(Body::Predecessor {
                writer,
                disposition,
            })?;
        }
        Ok(())
    }
}
