//! Opaque resource handles for the wasmos runtime API.
//!
//! ## Two flavours
//!
//! - [`Resource<T>`] — typed, ADR §8 opaque. Corresponds to
//!   `wasmtime::component::Resource<T>` for wasmos, wasm-cm, girder,
//!   tvm-wasm, datalink, and ducklink's typed pending-capability
//!   buffers.
//! - [`ResourceAny`] — untyped. Corresponds to
//!   `wasmtime::component::ResourceAny` — used by ducklink for the
//!   cross-boundary connection-handle path (`Resource<..>` where the
//!   type is only known at the language boundary).
//!
//! Both are opaque above the adapter — the raw `wasmtime` types stay
//! internal. Consumers pass handles around; adapters
//! project into/out of their runtime-native representation.
//!
//! ## Table
//!
//! [`ResourceTable`] is the ADR §8 opaque wrapper around
//! `wasmtime::component::ResourceTable`. Adapters own the storage;
//! consumers get a table handle through [`crate::ExecutionContext`]
//! and use the [`ResourceTable`] surface to push/pop typed entries.
//!
//! TODO(phase-1b, workload=ducklink): the ducklink
//! `HostLockHandle` + `ExtensionServices` path is the most demanding
//! resource consumer in the inventory (~140 sites, ~26 per-capability
//! pending buffers). Validate the `ResourceTable` surface against
//! that path — expect at least `push`, `get_mut`, `delete`, and a
//! borrow-vs-own distinction to be needed.

use std::marker::PhantomData;

/// A typed resource handle. Opaque — consumers cannot inspect the
/// raw representation (which is a `wasmtime::component::Resource<T>`
/// under the LTS wasmtime adapter, but that type never leaves the
/// adapter).
///
/// `T` is a phantom marker for the guest-side resource type; adapters
/// map to the runtime-native handle behind the opaque surface.
#[derive(Debug)]
pub struct Resource<T> {
    /// Adapter-opaque handle. `u32` matches the wire-level shape
    /// used by wasmtime's `Resource<T>::rep()`; adapters may
    /// interpret differently.
    handle: u32,
    /// Whether this handle owns the resource (vs borrows). The
    /// distinction matters for drop semantics; adapters implement.
    owned: bool,
    _phantom: PhantomData<fn() -> T>,
}

impl<T> Resource<T> {
    /// **Adapter-facing.** Construct from a runtime-native handle.
    /// Consumers get instances from runtime methods, never from this
    /// constructor directly.
    pub fn from_raw(handle: u32, owned: bool) -> Self {
        Self {
            handle,
            owned,
            _phantom: PhantomData,
        }
    }

    /// The opaque handle value. Adapter-facing — consumers should
    /// treat as opaque.
    pub fn handle(&self) -> u32 {
        self.handle
    }

    /// Whether this is an owned handle (vs a borrow). Matters for
    /// drop dispatch.
    pub fn is_owned(&self) -> bool {
        self.owned
    }
}

// Manual `Clone` — deriving would require `T: Clone`, which we don't
// want (T is a phantom marker).
impl<T> Clone for Resource<T> {
    fn clone(&self) -> Self {
        Self {
            handle: self.handle,
            owned: self.owned,
            _phantom: PhantomData,
        }
    }
}

// Manual `Copy` for the same reason.
impl<T> Copy for Resource<T> {}

// Manual `PartialEq` — compares handle + owned. T is a phantom
// marker; type-mismatch is caught at compile time by the trait's
// Self parameter (a Resource<A> and a Resource<B> can't participate
// in the same PartialEq call).
impl<T> PartialEq for Resource<T> {
    fn eq(&self, other: &Self) -> bool {
        self.handle == other.handle && self.owned == other.owned
    }
}
impl<T> Eq for Resource<T> {}

/// Untyped resource handle. Corresponds to
/// `wasmtime::component::ResourceAny`. Used where the resource type
/// is only known at the language boundary (ducklink's cross-boundary
/// connection handles).
#[derive(Copy, Clone, Debug)]
pub struct ResourceAny {
    /// Adapter-opaque handle.
    handle: u32,
    /// Whether this is an owned handle.
    owned: bool,
}

impl ResourceAny {
    /// **Adapter-facing.** Construct from a runtime-native handle.
    pub fn from_raw(handle: u32, owned: bool) -> Self {
        Self { handle, owned }
    }
    /// The opaque handle value.
    pub fn handle(&self) -> u32 {
        self.handle
    }
    /// Whether this is an owned handle.
    pub fn is_owned(&self) -> bool {
        self.owned
    }
}

/// The resource table an instance's guest hands out
/// [`Resource<T>`] handles into.
///
/// **Skeleton only.** The methods a real adapter needs
/// (`push`/`get`/`get_mut`/`delete`/`push_child`) will land as
/// Phase 1b brings the ducklink workload through — that workload
/// exercises the deepest resource-table surface in the inventory.
///
/// TODO(phase-1b, workload=ducklink): expand this trait after
/// running `ducklink_runtime::extension::ExtensionStoreState` through
/// the abstraction. Do NOT expand speculatively.
pub trait ResourceTable: Send + 'static {
    /// Placeholder — real methods added at Phase 1b. Present now so
    /// the trait exists in the API surface and can be referenced from
    /// [`crate::ExecutionContext`].
    fn _phase_1a_placeholder(&self);
}

/// Associates a Rust marker type with its WIT interface + resource
/// name. Phase 6.7.e — the key mechanism that lets
/// [`crate::HostCallContext`]'s typed-resource helpers +
/// `#[host_iface]`'s `Resource<T>` classifier locate the right
/// `(interface, resource_name)` pair without asking the consumer
/// to spell it at every call site.
///
/// Derive via `#[derive(HostResourceType)]` from
/// `wasmos-runtime-api-macros` (re-exported at
/// `wasmos_runtime_api::HostResourceType` as an attribute macro):
///
/// ```rust,ignore
/// use wasmos_runtime_api::HostResourceType;
///
/// #[derive(HostResourceType)]
/// #[wit_resource(interface = "duckdb:extension/runtime",
///                name = "scalar-callback")]
/// pub struct ScalarCallback;
/// ```
///
/// The derive generates only the trait impl — the struct stays a
/// zero-sized marker. Consumers use `Resource<ScalarCallback>` as
/// a typed handle without ever constructing a `ScalarCallback`
/// value.
pub trait HostResourceType: 'static {
    /// The WIT interface this resource lives on (e.g.
    /// `"duckdb:extension/runtime"`). Passed to
    /// [`crate::HostCallContext::new_host_resource`] under the
    /// hood.
    const INTERFACE: &'static str;

    /// The WIT resource name inside its interface (e.g.
    /// `"scalar-callback"`). Passed to
    /// [`crate::HostCallContext::new_host_resource`] under the
    /// hood.
    const NAME: &'static str;
}
