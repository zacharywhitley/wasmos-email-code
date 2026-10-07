//! Composition driver.
//!
//! Phase 3.2 scope: a `ComposeBuilder` that owns a `Program`, lets the
//! caller `add_component(bytes)` for each participating binary, declares
//! connections by producer/consumer `(component, port-name)` pairs, and
//! `finish()`es into a single composed program whose root is a synthetic
//! `Component` whose nested children are the participants and whose
//! connections tie them together.
//!
//! The builder uses the binary front-end to decode each input and
//! merges the resulting programs by re-allocating entity IDs. The
//! verifier (component-ir Phase 3.1 adds connection validation) is run
//! on the composed result before `finish()` returns.

pub mod builder;
pub mod providers;
pub mod wac;
pub mod wasmos_bridge;

pub use builder::{ComposeBuilder, ComposeError, ParticipantHandle};
pub use providers::{Provider, ProviderRegistry};
pub use wac::{parse_wac_lite, WacDirective, WacError, WacPlan};
pub use wasmos_bridge::{
    compose_via_wasmos_compose, InMemoryBlobs, WasmosBridgeError, COMPOSE_PATH_RULE,
};
