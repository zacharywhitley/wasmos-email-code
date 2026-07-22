//! Small utilities shared across the parser modules.
//!
//! Currently:
//! * [`u32_index`] — convert a `usize` ordinal (index-space slot,
//!   producer-vector length, etc.) to `u32`, returning a
//!   [`ParseError`] instead of silently clamping to `u32::MAX` when
//!   the input truly exceeds the CM u32 index-space bound
//!   (finding #4).
//! * [`internal_error`] — build a [`ParseError`] for invariant
//!   violations the parser detects (mismatched `End` events,
//!   unbalanced state machines, etc. — finding #11).

use alloc::string::String;

use wasmcm_loc::Location;

use crate::{ParseError, ParseErrorKind};

/// Convert a `usize` ordinal to `u32`, or return a [`ParseError`] if it
/// overflows the CM index-space bound.
///
/// Every component-model index is a `u32` on the wire; a producer
/// vector whose length no longer fits in `u32` cannot be addressed by
/// any subsequent index-space entry, so silently clamping to
/// `u32::MAX` would plant a bogus [`wasmcm_ir::instances::Origin`]
/// that either panics or aliases at resolution time (finding #4).
///
/// `kind` names what was being counted (e.g. `"imports"`,
/// `"canon entries"`) — surfaced in the error message so a user can
/// see which index space overflowed.
pub(crate) fn u32_index(
    n: usize,
    kind: &'static str,
    loc: &Location,
) -> Result<u32, ParseError> {
    u32::try_from(n).map_err(|_| ParseError {
        kind: ParseErrorKind::Other({
            let mut s = String::from(kind);
            s.push_str(": index space would exceed u32::MAX");
            s
        }),
        loc: loc.clone(),
    })
}

/// Build a [`ParseError`] for an internal invariant violation.
///
/// Used by the top-level driver when the wasmparser event stream
/// yields a state transition we do not know how to handle
/// (e.g. an `End` without a corresponding open component / section
/// on our stacks — finding #11). Prior to this the parser used
/// `Vec::pop().unwrap()` which would silently corrupt state; now the
/// mismatch surfaces as a categorised error.
pub(crate) fn internal_error(what: &str, loc: &Location) -> ParseError {
    let mut msg = String::from("parser internal invariant violated: ");
    msg.push_str(what);
    ParseError {
        kind: ParseErrorKind::Other(msg),
        loc: loc.clone(),
    }
}

/// A captured `component:start` payload.
///
/// Finding #8: the wire's `ComponentStartSection` used to be
/// downgraded to a `Feature::Values` mark and its
/// [`wasmparser::ComponentStartFunction`] payload dropped. The IR does
/// not (yet) carry a first-class carrier for start functions
/// (`wasmcm_ir::Component` is off-limits from this crate), so instead
/// we decode the payload into this crate-local struct and return it as
/// part of the top-level parse result — see [`crate::ParseArtifacts`].
///
/// TODO: promote to a first-class `wasmcm_ir::Component::start`
/// field once the IR-shape review approves adding it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeferredStart {
    /// Component-level function index the `start` invokes.
    pub func_index: u32,
    /// Value indices passed as arguments.
    pub arguments: alloc::boxed::Box<[u32]>,
    /// Number of expected results.
    pub results: u32,
}
