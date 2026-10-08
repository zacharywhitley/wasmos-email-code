//! Component Semantic IR (CSIR).
//!
//! Phase 1 scope: typed IDs, generic arena, Component-Model type arena,
//! interfaces, worlds, components, instances, ports, connections, origin
//! provenance, a verifier, and a deterministic textual printer.
//!
//! Phase 2 (CEIR, lowering, emission) and later (composition, passes,
//! WasmOS annotations) live in sibling crates created in later campaigns.
//!
//! Public surface is deliberately narrow: a `Program` holds every arena,
//! a `verify` entry point checks structural integrity, and a `Printer`
//! renders a `Program` to deterministic text.

pub mod arena;
pub mod component;
pub mod connection;
pub mod features;
pub mod fingerprint;
pub mod gc;
pub mod ids;
pub mod instance;
pub mod interface;
pub mod metadata;
pub mod print;
pub mod program;
pub mod types;
pub mod verify;
pub mod world;

pub use arena::{Arena, ArenaId};
pub use component::{
    CanonicalOptions, Component, ComponentImplementation, Direction, EntityType, Port,
    StringEncoding,
};
pub use connection::{Compatibility, Connection, Endpoint};
pub use features::TargetFeatures;
pub use fingerprint::{fingerprint, Fingerprint};
pub use gc::{gc, plan_reachable, GcError, GcPlan, GcRemap};
pub use ids::{
    BinaryComponentId, ComponentId, ConnectionId, FuncId, InstanceId, InterfaceId, PackageId,
    PortId, ResourceId, SourceId, TypeId, WorldId,
};
pub use instance::{Binding, Instance};
pub use interface::{Function, Interface, Param, Resource, ResultValue};
pub use metadata::{Origin, Source, Span};
pub use print::{to_json, PrintOptions, Printer};
pub use program::{BinaryComponent, Program};
pub use types::{PrimitiveType, Type};
pub use verify::{verify, VerifyError};
pub use world::{World, WorldItem};
