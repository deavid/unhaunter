use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::evidence::Evidence;
use crate::ghost::GhostType;

/// Sent by a client to toggle evidence in the shared journal.
///
/// The server validates this, updates `GhostGuess`, and the change propagates
/// to all clients via replication.
///
/// When both `discard` and `mark_as_found` are `true`, the request is treated
/// as an **idempotent force-discard** (inserts into `evidences_missing` and
/// removes from `evidences_found` without XOR-toggling back off on repeats).
#[derive(Debug, Clone, Serialize, Deserialize, Message)]
pub struct RequestJournalEvidenceToggle {
    pub evidence: Evidence,
    pub discard: bool,
    pub mark_as_found: bool,
}

impl RequestJournalEvidenceToggle {
    /// Constructs an idempotent force-discard request that never XOR-toggles off.
    pub fn force_discard(evidence: Evidence) -> Self {
        Self {
            evidence,
            discard: true,
            mark_as_found: true,
        }
    }
}

/// Sent by a client to update the ghost-type guess in the shared journal.
///
/// `ghost_type = None` means "clear the current guess".
#[derive(Debug, Clone, Serialize, Deserialize, Message)]
pub struct RequestJournalGhostToggle {
    pub discard: bool,
    pub ghost_type: Option<GhostType>,
}
