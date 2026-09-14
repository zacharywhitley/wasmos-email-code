//! Resource identity types.
//!
//! Resource types in the Component Model are *generative*: two textually
//! identical `(resource (rep i32))` declarations are distinct types.
//! WasmCM assigns identity at decode time via [`ResourceId`], which
//! carries the enclosing component's scope so a shared `Arc<Component>`
//! that appears in two composition sites still has stable, comparable
//! resource identities.
//!
//! Runtime freshening (per-instantiation resource identity for exported
//! `∃`-bound resources) is a *runtime* concern layered on top of this;
//! the IR only records the definition-time identity.

/// A generative resource identity minted at decode time.
///
/// `component_scope` is a fresh integer allocated per parsed
/// [`crate::Component`]. `slot` is the ordinal of this resource
/// definition within that component's type space. The pair is unique
/// across every `Component` decoded in the same process (assuming the
/// caller monotonically allocates `component_scope` values — see
/// [`ScopeAllocator`]).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ResourceId {
    /// Identifier of the component scope this resource was declared in.
    pub component_scope: u32,
    /// Ordinal slot inside that scope.
    pub slot: u32,
}

impl ResourceId {
    /// Construct a `ResourceId` from its components.
    #[must_use]
    pub const fn new(component_scope: u32, slot: u32) -> Self {
        Self {
            component_scope,
            slot,
        }
    }
}

/// Monotonic allocator for component scope ids.
///
/// The parser holds one of these per decode session and hands the
/// resulting scope id into the root [`crate::Component`] plus every
/// nested `Arc<Component>` it produces. Cross-composition equality of
/// resource identities is well-defined as long as the same allocator
/// backed every decode that fed into the composition.
#[derive(Debug, Default)]
pub struct ScopeAllocator {
    next: u32,
}

impl ScopeAllocator {
    /// Create an allocator whose next mint will be `0`.
    #[must_use]
    pub const fn new() -> Self {
        Self { next: 0 }
    }

    /// Mint a fresh scope id.
    ///
    /// # Panics
    /// If more than [`u32::MAX`] scopes have been minted. In practice
    /// this cannot happen — a `u32` of `Component` bodies would exhaust
    /// address space long before this counter wraps.
    pub fn mint(&mut self) -> u32 {
        let id = self.next;
        self.next = self
            .next
            .checked_add(1)
            .expect("ScopeAllocator exhausted the u32 space");
        id
    }
}
