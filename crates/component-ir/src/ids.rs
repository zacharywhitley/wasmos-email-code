//! Typed newtype IDs for every arena-backed CSIR entity.
//!
//! Design-doc §11 is explicit: IDs are never interchanged as naked
//! integers. There is no `From<u32>` for any ID — only the arena that
//! owns an entity hands out its ID. Index access via `program[id]`.
//!
//! Each ID carries a `const KIND: &'static str` for diagnostics.

use crate::arena::ArenaId;

macro_rules! define_id {
    ($name:ident, $kind:literal) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub(crate) u32);

        impl $name {
            pub const KIND: &'static str = $kind;

            /// Raw numeric value — for diagnostics and the deterministic
            /// textual printer only. Not for cross-arena indexing.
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

define_id!(TypeId, "type");
define_id!(PackageId, "package");
define_id!(InterfaceId, "interface");
define_id!(WorldId, "world");
define_id!(ComponentId, "component");
define_id!(InstanceId, "instance");
define_id!(FuncId, "func");
define_id!(ResourceId, "resource");
define_id!(ConnectionId, "connection");
define_id!(PortId, "port");
define_id!(BinaryComponentId, "binary-component");
define_id!(SourceId, "source");
