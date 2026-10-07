//! Legality API (zero-copy §28).

use component_ir::{ConnectionId, Program};

use crate::zc::transport::AccessMode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Forwardability {
    Yes,
    No(ForwardBlocker),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForwardBlocker {
    AccessMismatch,
    LifetimeAtRisk,
    EncodingMismatch,
    CapabilityBoundary,
    Alignment,
    Bounds,
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Borrowability {
    Yes,
    No(ForwardBlocker),
}

/// Phase 12 placeholder: forwarding is legal if the required access
/// mode is `Read` or `Consume`. True analysis plugs ownership + escape
/// results from Phase 13 here.
pub fn can_forward(
    _program: &Program,
    _conn: ConnectionId,
    access: AccessMode,
) -> Forwardability {
    match access {
        AccessMode::Read | AccessMode::Consume => Forwardability::Yes,
        AccessMode::Write | AccessMode::ReadWrite => {
            Forwardability::No(ForwardBlocker::AccessMismatch)
        }
        AccessMode::Retain => Forwardability::No(ForwardBlocker::LifetimeAtRisk),
        AccessMode::Unknown => Forwardability::No(ForwardBlocker::Unknown("access unknown".into())),
    }
}
