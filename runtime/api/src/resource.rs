//! Opaque resource handles for the wasmos runtime API.
//!
//! ## Two flavours
//!
//! - [`Resource<T>`] — typed, ADR §8 opaque. Corresponds to
//!   `wasmtime::component::Resource<T>`. The shape for typed
//!   host-owned buffers, per-capability pending queues, and
//!   any resource where the guest-side type is statically known.
//! - [`ResourceAny`] — untyped. Corresponds to
//!   `wasmtime::component::ResourceAny`. The shape for cross-
//!   boundary connection handles where the underlying type is
//!   only known at the language boundary.
//!
//! Both are opaque above the adapter — the raw `wasmtime` types stay
//! internal. Consumers pass handles around; adapters
//! project into/out of their runtime-native representation.
//!
//! ## Table
//!
//! [`ResourceTable`] is a self-contained pure-Rust in-memory table
//! that hands out typed [`Resource<T>`] handles. Consumers own an
//! instance and store it wherever their state lives (typically on a
//! `consumer_state` struct threaded through
//! [`crate::HostCallContext`]). The shape mirrors wasmtime's
//! `wasmtime::component::ResourceTable` API one-for-one, which is
//! the wasm-level shape (WIT resource semantics), not a
//! wasmtime-specific artifact.
//!
//! **Phase 1b landing (2026-09-17).** Real `push` / `get` / `get_mut`
//! / `delete` API validated by the ducklink-family workload
//! (driver_exec's `push(DriverConnection)`, icd-9/icd-10's
//! `push(GuestConnHandle)`, ducklink-host's per-appender /
//! per-stream / per-prepared tracking). The trait is intentionally
//! not object-safe (generic methods) — consumers hold this concrete
//! type, not `Box<dyn ResourceTable>`.

use std::any::Any;
use std::collections::HashMap;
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
/// is only known at the language boundary (e.g. cross-boundary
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

/// Errors from [`ResourceTable`] operations. Every arm names a
/// consumer-fixable state; no arm is "runtime-internal" (those
/// would be a bug and surface as a panic, not an `Err`).
#[derive(Debug, PartialEq, Eq)]
pub enum ResourceError {
    /// The handle was never registered, was already deleted, or
    /// refers to an entry the table doesn't hold.
    NotPresent,
    /// The registered entry exists but its concrete type doesn't
    /// match the caller's `Resource<T>` marker. Downcast failed.
    TypeMismatch,
    /// [`ResourceTable::delete`] was called with a borrowed
    /// (non-owned) handle. The table only tracks ownership at the
    /// per-handle granularity today; a borrowed handle names an
    /// entry the caller doesn't own, so it can't hand back the
    /// underlying `T`.
    NotOwned,
    /// [`ResourceTable::push`] tried to allocate a new handle but
    /// the monotonic counter is exhausted (2^32 pushes in one
    /// table's lifetime). Not reachable in practice.
    Exhausted,
}

impl std::fmt::Display for ResourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ResourceError::NotPresent => write!(f, "resource handle not present in table"),
            ResourceError::TypeMismatch => {
                write!(f, "resource type mismatch: downcast to caller's T failed")
            }
            ResourceError::NotOwned => write!(
                f,
                "resource handle is borrowed (not owned); cannot delete-and-return"
            ),
            ResourceError::Exhausted => write!(f, "resource table handle-space exhausted (2^32)"),
        }
    }
}

impl std::error::Error for ResourceError {}

/// In-memory resource table backing [`Resource<T>`] handles.
///
/// Consumers own an instance and store it on whatever state they
/// thread through [`crate::HostCallContext`]. Every host-import
/// handler that mints or accesses a `Resource<T>` reaches into
/// the same table via `ctx.consumer_state::<MyState>().table`.
///
/// The shape mirrors wasmtime's `wasmtime::component::ResourceTable`
/// method-for-method — that IS the wasm-level shape, not a
/// wasmtime-specific artifact. Adapters that need to interop with
/// wasmtime's canonical ABI (guest-boundary resource lifting /
/// lowering) still use their own storage; this table is for the
/// consumer-owned tracking layer.
///
/// **Semantics**
///
/// - `push(t)` mints a fresh owned [`Resource<T>`], stores `t`
///   under an internal handle id (monotonic `u32` counter, never
///   re-used within a table's lifetime).
/// - `get(&r)` returns `&T` for a handle the table still holds.
///   Fails with [`ResourceError::NotPresent`] on unknown handles,
///   [`ResourceError::TypeMismatch`] if `T` doesn't match what was
///   pushed.
/// - `get_mut(&r)` — same, `&mut T`.
/// - `delete(r)` — the caller passes an OWNED handle; the entry is
///   removed from the table and the underlying `T` is returned.
///   Fails with [`ResourceError::NotOwned`] on a borrowed handle.
///
/// **Not object-safe** — the generic methods can't dispatch through
/// `dyn`. Consumers hold `ResourceTable` as a concrete field, not
/// `Box<dyn ResourceTable>`. That's deliberate: WIT resource
/// semantics require compile-time type parameters at every push /
/// get / delete site.
///
/// **Send-only** — a `Resource<T>` is `Send` iff `T: Send`; the
/// table itself is `Send`. Not `Sync` (no interior mutability
/// today; every method takes `&mut self` or `&self` with unique
/// access).
pub struct ResourceTable {
    entries: HashMap<u32, Box<dyn Any + Send>>,
    next: u32,
}

impl ResourceTable {
    /// Construct an empty table. Handles start at 1; 0 is reserved
    /// as a sentinel for "unset" callers use to distinguish an
    /// uninitialized field from a real handle.
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
            next: 1,
        }
    }

    /// Mint a fresh owned [`Resource<T>`] for `entry`. The
    /// underlying `T` is stored in the table until a subsequent
    /// [`Self::delete`] removes it.
    pub fn push<T: Send + 'static>(&mut self, entry: T) -> Result<Resource<T>, ResourceError> {
        let handle = self.next;
        self.next = self.next.checked_add(1).ok_or(ResourceError::Exhausted)?;
        self.entries.insert(handle, Box::new(entry));
        Ok(Resource::from_raw(handle, /* owned */ true))
    }

    /// Look up a handle's payload without removing it. Fails with
    /// [`ResourceError::NotPresent`] on unknown handles or
    /// [`ResourceError::TypeMismatch`] if the marker `T` doesn't
    /// match what was pushed.
    pub fn get<T: 'static>(&self, resource: &Resource<T>) -> Result<&T, ResourceError> {
        let entry = self
            .entries
            .get(&resource.handle())
            .ok_or(ResourceError::NotPresent)?;
        entry.downcast_ref::<T>().ok_or(ResourceError::TypeMismatch)
    }

    /// Look up a handle's payload for mutation. Same errors as
    /// [`Self::get`].
    pub fn get_mut<T: 'static>(
        &mut self,
        resource: &Resource<T>,
    ) -> Result<&mut T, ResourceError> {
        let entry = self
            .entries
            .get_mut(&resource.handle())
            .ok_or(ResourceError::NotPresent)?;
        entry.downcast_mut::<T>().ok_or(ResourceError::TypeMismatch)
    }

    /// Remove an owned handle from the table and return the
    /// underlying `T`. Fails with [`ResourceError::NotOwned`] on a
    /// borrowed handle, [`ResourceError::NotPresent`] on unknown
    /// handles, [`ResourceError::TypeMismatch`] on type-mismatch.
    pub fn delete<T: 'static>(&mut self, resource: Resource<T>) -> Result<T, ResourceError> {
        if !resource.is_owned() {
            return Err(ResourceError::NotOwned);
        }
        let boxed = self
            .entries
            .remove(&resource.handle())
            .ok_or(ResourceError::NotPresent)?;
        boxed
            .downcast::<T>()
            .map(|b| *b)
            .map_err(|_| ResourceError::TypeMismatch)
    }

    /// Number of registered entries. Diagnostic; not on the hot path.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when no entries are registered.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Default for ResourceTable {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ResourceTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResourceTable")
            .field("len", &self.entries.len())
            .field("next", &self.next)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct Foo(u32);

    #[derive(Debug, PartialEq)]
    struct Bar(&'static str);

    #[test]
    fn new_table_is_empty_and_starts_at_one() {
        let t = ResourceTable::new();
        assert!(t.is_empty());
        assert_eq!(t.len(), 0);
        assert_eq!(t.next, 1);
    }

    #[test]
    fn push_returns_owned_handles_with_monotonic_ids() {
        let mut t = ResourceTable::new();
        let a = t.push(Foo(1)).unwrap();
        let b = t.push(Foo(2)).unwrap();
        assert!(a.is_owned());
        assert!(b.is_owned());
        assert_eq!(a.handle(), 1);
        assert_eq!(b.handle(), 2);
        assert_eq!(t.len(), 2);
    }

    #[test]
    fn get_and_get_mut_round_trip() {
        let mut t = ResourceTable::new();
        let h = t.push(Foo(42)).unwrap();
        assert_eq!(t.get(&h).unwrap(), &Foo(42));
        t.get_mut(&h).unwrap().0 = 43;
        assert_eq!(t.get(&h).unwrap(), &Foo(43));
    }

    #[test]
    fn delete_removes_and_returns_the_entry() {
        let mut t = ResourceTable::new();
        let h = t.push(Foo(7)).unwrap();
        assert_eq!(t.len(), 1);
        let got = t.delete(h).unwrap();
        assert_eq!(got, Foo(7));
        assert!(t.is_empty());
        // Second delete on the same handle fails NotPresent.
        assert_eq!(t.delete(h).unwrap_err(), ResourceError::NotPresent);
    }

    #[test]
    fn get_on_unknown_handle_returns_not_present() {
        let t = ResourceTable::new();
        let ghost: Resource<Foo> = Resource::from_raw(999, true);
        assert_eq!(t.get(&ghost).unwrap_err(), ResourceError::NotPresent);
    }

    #[test]
    fn get_with_wrong_type_returns_type_mismatch() {
        let mut t = ResourceTable::new();
        let a = t.push(Foo(1)).unwrap();
        // Reinterpret the handle as a different marker; downcast fails.
        let miscast: Resource<Bar> = Resource::from_raw(a.handle(), true);
        assert_eq!(t.get(&miscast).unwrap_err(), ResourceError::TypeMismatch);
    }

    #[test]
    fn delete_with_borrowed_handle_returns_not_owned() {
        let mut t = ResourceTable::new();
        let a = t.push(Foo(1)).unwrap();
        let borrowed: Resource<Foo> = Resource::from_raw(a.handle(), /* owned */ false);
        assert_eq!(t.delete(borrowed).unwrap_err(), ResourceError::NotOwned);
        // Original owned handle still valid.
        assert!(t.get(&a).is_ok());
    }

    #[test]
    fn heterogeneous_entries_stay_type_isolated() {
        let mut t = ResourceTable::new();
        let f = t.push(Foo(1)).unwrap();
        let b = t.push(Bar("hi")).unwrap();
        assert_eq!(t.get(&f).unwrap(), &Foo(1));
        assert_eq!(t.get(&b).unwrap(), &Bar("hi"));
        // Deleting one leaves the other alone.
        t.delete(f).unwrap();
        assert_eq!(t.get(&b).unwrap(), &Bar("hi"));
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn handles_are_not_reused_after_delete() {
        let mut t = ResourceTable::new();
        let a = t.push(Foo(1)).unwrap();
        t.delete(a).unwrap();
        let c = t.push(Foo(2)).unwrap();
        // Handle 2, not 1 — the counter is monotonic.
        assert_eq!(c.handle(), 2);
    }

    #[test]
    fn resource_error_arms_display_readably() {
        assert!(!ResourceError::NotPresent.to_string().is_empty());
        assert!(!ResourceError::TypeMismatch.to_string().is_empty());
        assert!(!ResourceError::NotOwned.to_string().is_empty());
        assert!(!ResourceError::Exhausted.to_string().is_empty());
    }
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
