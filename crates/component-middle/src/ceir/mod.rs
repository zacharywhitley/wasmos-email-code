//! CEIR data model: Op, OpKind, OpArena, CanonicalOptionBundle, Block.
//!
//! A CEIR program is a list of `Block`s, one per CSIR component (nested
//! components get their own block). Each block holds a deterministic
//! sequence of `OpId`s referring into a per-block `OpArena`.
//!
//! Insertion order is the determinism anchor. The arena never reorders;
//! the backend walks the block in insertion order to emit wasm bytes.

use component_ir::{
    arena::ArenaId, BinaryComponentId, ComponentId, FuncId, InstanceId, PortId, ResourceId,
    StringEncoding, TypeId,
};

macro_rules! define_ceir_id {
    ($name:ident, $kind:literal) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(u32);

        impl $name {
            pub const KIND: &'static str = $kind;

            pub fn as_u32(self) -> u32 {
                self.0
            }
        }

        impl ArenaId for $name {
            fn from_index(index: u32) -> Self {
                Self(index)
            }
            fn index(self) -> u32 {
                self.0
            }
            fn kind() -> &'static str {
                $kind
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}#{}", $kind, self.0)
            }
        }
    };
}

define_ceir_id!(OpId, "op");
define_ceir_id!(BlockId, "block");

/// Canonical-ABI configuration attached to an op. Mirrors CSIR
/// [`component_ir::CanonicalOptions`] verbatim — the lowering preserves
/// everything the front-end captured, no interpretation yet.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CanonicalOptionBundle {
    pub string_encoding: StringEncoding,
    pub memory_core_index: Option<u32>,
    pub realloc_core_index: Option<u32>,
    pub post_return_core_index: Option<u32>,
    pub callback_core_index: Option<u32>,
    pub is_async: bool,
    pub gc: bool,
    pub core_type_index: Option<u32>,
}

/// `canon lift <core-func> <options> : <wit-signature>` — raises a
/// core-wasm function to a component-level function at an export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiftOp {
    pub csir_func: FuncId,
    pub component: ComponentId,
    pub export_name: Option<String>,
    pub options: CanonicalOptionBundle,
}

/// `canon lower <component-func> <options> : <core-signature>` — lowers
/// a component-level function to a core-wasm function at an import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LowerOp {
    pub csir_func: FuncId,
    pub component: ComponentId,
    pub import_port: Option<PortId>,
    pub options: CanonicalOptionBundle,
}

/// `canon resource.new/drop/rep <resource>` and the async drop variants
/// introduced in WASI 0.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceOpKind {
    New,
    Drop,
    Rep,
    DropAsync,
}

impl ResourceOpKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ResourceOpKind::New => "new",
            ResourceOpKind::Drop => "drop",
            ResourceOpKind::Rep => "rep",
            ResourceOpKind::DropAsync => "drop-async",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceOp {
    pub kind: ResourceOpKind,
    pub resource: ResourceId,
}

/// The component start section: `start <func> (value <t>)* -> (value <t>)*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartOp {
    pub func: FuncId,
    pub argument_count: u32,
    pub result_count: u32,
}

/// Instance materialization: `instantiate <component> with (args...)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstantiateOp {
    pub instance: InstanceId,
    pub component: ComponentId,
}

/// Future/stream intrinsics introduced in WASI 0.3. Phase 2.1 captures
/// the shape; execution semantics are opaque to CEIR, lowered through by
/// the backend verbatim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsyncIntrinsic {
    FutureNew(TypeId),
    FutureRead,
    FutureWrite,
    StreamNew(TypeId),
    StreamRead,
    StreamWrite,
    TaskReturn,
    TaskBackpressure,
    TaskYield,
}

/// Nested-binary passthrough. The backend will emit this component's
/// bytes verbatim from the owning `BinaryComponent` entry — no
/// re-encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NestedBinaryOp {
    pub child: ComponentId,
    pub binary: BinaryComponentId,
}

/// Everything a CEIR op can be. Each variant stays small — complex
/// payloads live in their own structs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpKind {
    Lift(LiftOp),
    Lower(LowerOp),
    Resource(ResourceOp),
    Start(StartOp),
    Instantiate(InstantiateOp),
    Async(AsyncIntrinsic),
    NestedBinary(NestedBinaryOp),
}

impl OpKind {
    pub fn tag(&self) -> &'static str {
        match self {
            OpKind::Lift(_) => "lift",
            OpKind::Lower(_) => "lower",
            OpKind::Resource(_) => "resource",
            OpKind::Start(_) => "start",
            OpKind::Instantiate(_) => "instantiate",
            OpKind::Async(_) => "async",
            OpKind::NestedBinary(_) => "nested-binary",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Op {
    pub id: OpId,
    pub kind: OpKind,
}

/// A `Block` corresponds to a single CSIR component — its ops execute
/// (conceptually) in order to realize that component. Nested components
/// get their own block, referenced from the parent block via a
/// `NestedBinary` op.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub id: BlockId,
    pub component: ComponentId,
    pub ops: Vec<OpId>,
}

/// Per-block op arena. Op IDs are block-local; cross-block references
/// go through CSIR IDs (`ComponentId`, `FuncId`, …) which are
/// program-global.
#[derive(Debug, Clone, Default)]
pub struct OpArena {
    ops: Vec<Op>,
}

impl OpArena {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn alloc(&mut self, kind: OpKind) -> OpId {
        let index = self.ops.len();
        assert!(
            index <= u32::MAX as usize,
            "op arena overflowed u32"
        );
        let id = OpId::from_index(index as u32);
        self.ops.push(Op { id, kind });
        id
    }

    pub fn get(&self, id: OpId) -> Option<&Op> {
        self.ops.get(id.index() as usize)
    }

    pub fn len(&self) -> usize {
        self.ops.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Op> {
        self.ops.iter()
    }
}

/// A full CEIR program: one `Block` per CSIR component, plus a shared
/// `OpArena` (ops are addressed by block + op-id). The root block
/// corresponds to the root CSIR component.
#[derive(Debug, Clone, Default)]
pub struct CeirProgram {
    pub blocks: Vec<Block>,
    pub arena: OpArena,
    pub root: Option<BlockId>,
}

impl CeirProgram {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn new_block(&mut self, component: ComponentId) -> BlockId {
        let id = BlockId::from_index(self.blocks.len() as u32);
        self.blocks.push(Block {
            id,
            component,
            ops: Vec::new(),
        });
        id
    }

    pub fn push_op(&mut self, block: BlockId, kind: OpKind) -> OpId {
        let op_id = self.arena.alloc(kind);
        let block_mut = &mut self.blocks[block.index() as usize];
        block_mut.ops.push(op_id);
        op_id
    }

    pub fn block(&self, id: BlockId) -> &Block {
        &self.blocks[id.index() as usize]
    }

    pub fn set_root(&mut self, id: BlockId) {
        self.root = Some(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use component_ir::arena::ArenaId;

    fn fake_component(index: u32) -> ComponentId {
        <ComponentId as ArenaId>::from_index(index)
    }

    fn fake_func(index: u32) -> FuncId {
        <FuncId as ArenaId>::from_index(index)
    }

    #[test]
    fn arena_assigns_sequential_ids() {
        let mut arena = OpArena::new();
        let a = arena.alloc(OpKind::Start(StartOp {
            func: fake_func(0),
            argument_count: 0,
            result_count: 0,
        }));
        let b = arena.alloc(OpKind::Start(StartOp {
            func: fake_func(1),
            argument_count: 0,
            result_count: 0,
        }));
        assert_eq!(a.as_u32(), 0);
        assert_eq!(b.as_u32(), 1);
        assert_eq!(arena.len(), 2);
    }

    #[test]
    fn blocks_preserve_insertion_order() {
        let mut prog = CeirProgram::new();
        let b0 = prog.new_block(fake_component(0));
        let b1 = prog.new_block(fake_component(1));
        prog.push_op(
            b0,
            OpKind::Start(StartOp {
                func: fake_func(0),
                argument_count: 0,
                result_count: 0,
            }),
        );
        prog.push_op(
            b0,
            OpKind::Start(StartOp {
                func: fake_func(1),
                argument_count: 0,
                result_count: 0,
            }),
        );
        prog.push_op(
            b1,
            OpKind::Start(StartOp {
                func: fake_func(2),
                argument_count: 0,
                result_count: 0,
            }),
        );
        let got: Vec<u32> = prog
            .block(b0)
            .ops
            .iter()
            .map(|op| op.as_u32())
            .collect();
        assert_eq!(got, vec![0, 1]);
        let got_b1: Vec<u32> = prog
            .block(b1)
            .ops
            .iter()
            .map(|op| op.as_u32())
            .collect();
        assert_eq!(got_b1, vec![2]);
    }

    #[test]
    fn op_kind_tags_are_stable() {
        let lift = OpKind::Lift(LiftOp {
            csir_func: fake_func(0),
            component: fake_component(0),
            export_name: None,
            options: CanonicalOptionBundle::default(),
        });
        assert_eq!(lift.tag(), "lift");
        let lower = OpKind::Lower(LowerOp {
            csir_func: fake_func(0),
            component: fake_component(0),
            import_port: None,
            options: CanonicalOptionBundle::default(),
        });
        assert_eq!(lower.tag(), "lower");
        let resource = OpKind::Resource(ResourceOp {
            kind: ResourceOpKind::New,
            resource: <ResourceId as ArenaId>::from_index(0),
        });
        assert_eq!(resource.tag(), "resource");
    }

    #[test]
    fn canonical_option_bundle_defaults_to_utf8() {
        let b = CanonicalOptionBundle::default();
        assert_eq!(b.string_encoding, StringEncoding::Utf8);
        assert!(!b.is_async);
        assert!(!b.gc);
        assert!(b.memory_core_index.is_none());
    }
}
