//! Phase 1 of the WasmOS state continuity substrate.
//!
//! Semantic model only. This crate defines:
//!
//! * portable [`identity`] — a workload has an id and a generation that
//!   survive migration between execution substrates;
//! * portable [`state`] — logical, resource, effect, and capability state
//!   with no native handles anywhere;
//! * a versioned [`envelope`] with integrity, canonicalised for hashing;
//! * a runtime-agnostic [`lifecycle`] trait surface;
//! * [`audit`] events for every lifecycle transition.
//!
//! Deliberately out of scope for Phase 1: transport, resource-profile
//! implementations, engine adapters, source fencing across processes.
//! Those land in later phases without changing this crate's core types.
//!
//! Informed by WebAssembly/WASI proposal discussion #946 (State Continuity
//! Profiles) and the vISA reference implementation, but implemented from
//! first principles so a WasmOS-native implementation of the same observable
//! semantics is available as independent evidence when the proposal advances.

#![forbid(unsafe_code)]

pub mod audit;
pub mod envelope;
pub(crate) mod hex_bytes32;
pub mod identity;
pub mod lifecycle;
pub mod profile;
pub mod snapshotable;
pub mod state;

pub use audit::{ContinuityEvent, ReconciliationOutcome};
pub use envelope::{
    CompatibilityRequirement, ContinuityEnvelope, EnvelopeBody, EnvelopeError, Integrity,
    ProfileVersion, ENVELOPE_VERSION,
};
pub use identity::{ComponentDigest, ComponentIdentity, Generation, WorkloadId};
pub use lifecycle::{
    Freeze, FreezeContext, FreezeError, Restore, RestoreContext, RestoreError, SafePoint,
};
pub use profile::{ProfileError, ProfileRegistry, ResourceProfile, SharedProfile};
pub use snapshotable::{Snapshotable, WorkloadDecodeError};
pub use state::{
    CapabilityRequirement, Disposition, EffectState, EffectStatus, LogicalEncoding, LogicalState,
    ReplayPolicy, ResourceState,
};
