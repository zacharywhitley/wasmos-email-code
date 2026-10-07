//! The top-level [`Program`] — every arena the compiler owns.
//!
//! Design-doc §11 keeps every semantically-significant entity in a
//! typed arena. CSIR is a graph with named nodes, and this struct is
//! the graph's storage. Insertion order defines all deterministic
//! output.

use std::ops::Range;

use crate::arena::Arena;
use crate::component::Component;
use crate::connection::Connection;
use crate::ids::{
    BinaryComponentId, ComponentId, ConnectionId, FuncId, InstanceId, InterfaceId, PackageId,
    ResourceId, SourceId, TypeId, WorldId,
};
use crate::instance::Instance;
use crate::interface::{Function, Interface, Resource};
use crate::metadata::MetadataStore;
use crate::types::Type;
use crate::world::World;

#[derive(Debug, Clone)]
pub struct Package {
    pub name: String,
    pub origin_source: SourceId,
}

/// Raw bytes for a binary component (top-level or nested). The front-
/// end captures these so later phases can round-trip without re-reading
/// the source file.
#[derive(Debug, Clone)]
pub struct BinaryComponent {
    pub source: SourceId,
    pub bytes: Vec<u8>,
    pub range: Range<u64>,
    pub parent: Option<ComponentId>,
}

#[derive(Debug, Clone, Default)]
pub struct Program {
    pub types: Arena<TypeId, Type>,
    pub packages: Arena<PackageId, Package>,
    pub interfaces: Arena<InterfaceId, Interface>,
    pub worlds: Arena<WorldId, World>,
    pub components: Arena<ComponentId, Component>,
    pub instances: Arena<InstanceId, Instance>,
    pub functions: Arena<FuncId, Function>,
    pub resources: Arena<ResourceId, Resource>,
    pub connections: Arena<ConnectionId, Connection>,
    pub binaries: Arena<BinaryComponentId, BinaryComponent>,
    pub metadata: MetadataStore,
    root: Option<ComponentId>,
    /// True iff any pass has mutated this program after the initial
    /// front-end decode. The backend uses this flag to pick between
    /// byte-identical pass-through (fast path when nothing changed)
    /// and real `wasm-encoder`-driven emission. Every mutating pass
    /// is required to call [`Program::touch_root`] after a successful
    /// rewrite.
    edited: bool,
}

impl Program {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn root(&self) -> Option<ComponentId> {
        self.root
    }

    pub fn set_root(&mut self, id: ComponentId) {
        self.root = Some(id);
    }

    pub fn store_binary(&mut self, binary: BinaryComponent) -> BinaryComponentId {
        self.binaries.alloc(binary)
    }

    /// Mark the program as edited. Pass-through emission is disabled
    /// after this; the backend must re-encode via `wasm-encoder`.
    pub fn touch_root(&mut self) {
        self.edited = true;
    }

    /// `true` iff a mutating pass has called [`Self::touch_root`] on
    /// this program since the last decode.
    pub fn is_edited(&self) -> bool {
        self.edited
    }
}
