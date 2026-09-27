//! Resource-table host API of [`RuntimeInstance`] — drop / borrow /
//! transfer / rep-lookup.
//!
//! Mechanically split out of `runtime_instance/mod.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! No logic changes from the pre-split shape.
//!
//! Owns the host-driven counterparts to the canon `resource.*` arms
//! (drop, begin/end borrow, cross-instance own transfer, rep
//! lookup). Every entry point resolves the caller's local `TypeIdx`
//! through this instance's own resource-id map before touching the
//! shared registry — that Session-14 invariant is preserved
//! unchanged by the split.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use wasmcm_canonical::ResourceHandle;
use wasmcm_host_api::{HostEngine, Value};
use wasmcm_ir::TypeIdx;
use wasmcm_resources::ResourceError;

use crate::RuntimeError;

use super::RuntimeInstance;

impl RuntimeInstance {
    /// Drop an owning handle in the resource table backing the
    /// resource identified by `type_idx`, returning the rep value the
    /// handle had at drop time.
    ///
    /// SPEC NOTE: `CanonicalABI.md` §canon `resource.drop` — this is
    /// the host-driven form. A future round wires the guest-side
    /// counterpart (guest imports `canon resource.drop` as a core
    /// func); the observable resource-table behaviour is identical.
    ///
    /// # Semantics (M6 cross-component extension)
    ///
    /// 1. Ownership check: the handle's `owning_instance` must equal
    ///    `self.owner`. A drop routed at a different instance from
    ///    the one that minted the handle surfaces as
    ///    [`ResourceError::WrongOwner`] BEFORE any dtor fires.
    /// 2. Borrow-scope check: if the entry's `num_lends` is still
    ///    positive the drop is rejected with
    ///    [`ResourceError::OutstandingBorrows`]; the dtor does NOT
    ///    fire — reclaiming a borrowed resource would violate the
    ///    borrow scope.
    /// 3. Dtor invocation: if the resource type declares a
    ///    `(dtor F)`, `F` is invoked as a core call with the entry's
    ///    rep BEFORE the slot is reclaimed. This matches
    ///    `CanonicalABI.md` §canon `resource.drop` — the guest gets
    ///    a chance to release backing state while the rep is still
    ///    live in the table's bookkeeping. If the dtor itself traps,
    ///    the slot is NOT reclaimed and the failure surfaces to the
    ///    caller — a rerun of `drop_resource` can retry once the
    ///    trap condition is resolved.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnknownResourceType`] on a bad typeidx,
    /// [`RuntimeError::Resource`] wrapping the concrete
    /// [`ResourceError`] arm for stale / forged / wrong-owner /
    /// borrow-locked handles, [`RuntimeError::Engine`] if the
    /// dtor call itself fails.
    pub fn drop_resource(
        &mut self,
        engine: &mut impl HostEngine,
        type_idx: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        // Ownership + liveness + borrow-scope gate first so a
        // wrong-owner, stale, or borrow-locked access never reaches
        // the dtor path — the dtor's side-effects must not fire on
        // a rejected drop.
        let caller = self.owner;
        // Session-14: resolve TypeIdx via THIS instance's own map
        // before touching the shared registry.
        let id = self.resources.resource_id(type_idx)?;
        let (rep, dtor) = {
            let mut reg = self.resources.registry.lock();
            let table = reg
                .tables
                .get_mut(&id)
                .ok_or(RuntimeError::UnknownResourceId { id })?;
            let entry_owner = table.owning_instance_of(handle)?;
            if entry_owner != caller {
                let (slot, _) = wasmcm_resources::unpack_handle(handle);
                return Err(RuntimeError::Resource(ResourceError::WrongOwner {
                    slot,
                    minter: entry_owner.as_u32(),
                    caller: caller.as_u32(),
                }));
            }
            let entry = table.entry_mut(handle)?;
            if entry.num_lends > 0 {
                let (slot, _) = wasmcm_resources::unpack_handle(handle);
                return Err(RuntimeError::Resource(ResourceError::OutstandingBorrows {
                    slot,
                    lends: entry.num_lends,
                }));
            }
            let rep = entry.rep_value;
            let dtor = self.resource_dtors.get(&id).copied();
            (rep, dtor)
        };
        if let Some(dtor_handle) = dtor {
            // Dtor takes the rep as a single i32 arg per the CM spec
            // (`resourcetype = valtype core:funcidx?` — the funcidx
            // must have signature `[rep] -> []` at validate time).
            // Fire the dtor with the shared-registry lock RELEASED so
            // a dtor body that itself invokes a resource-canon
            // trampoline (which locks the same registry) doesn't
            // deadlock.
            #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
            let arg = Value::I32((rep as u32) as i32);
            let _ = engine.call(dtor_handle, &[arg])?;
        }
        let out = {
            let mut reg = self.resources.registry.lock();
            reg.drop_own(id, handle)?
        };
        // nm3 (F2 landing): mirror the trampoline's observer fire on
        // the host-driven drop path so a caller that drives drops via
        // this API (rather than via a guest-issued `canon
        // resource.drop`) still gets the drop notification. Kept
        // symmetric with `synthesize_resource_drop_trampoline`'s fire
        // block — same two-phase lock discipline, same fire-and-
        // forget semantics.
        let observer = self
            .resources
            .imported_drop_observers
            .try_lock()
            .and_then(|map| map.get(&id).cloned());
        if let Some(cb) = observer {
            cb(handle);
        }
        Ok(out)
    }

    /// M6 cross-component: begin a borrow lease on a handle this
    /// instance owns. Bumps the entry's `num_lends` counter and
    /// returns the rep the receiving instance would see across the
    /// wire.
    ///
    /// SPEC NOTE: `CanonicalABI.md` §canon `resource.rep` /
    /// §Handle Tables — a `borrow<T>` handed to another instance
    /// keeps the owner's table entry pinned until the lease ends.
    /// `RuntimeInstance::drop_resource` refuses to reclaim while a
    /// lease is outstanding.
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnknownResourceType`] on a bad typeidx,
    /// [`RuntimeError::Resource`] wrapping [`ResourceError::WrongOwner`]
    /// if this instance is not the one that minted `handle`, or
    /// [`ResourceError::StaleHandle`] on a stale generation.
    pub fn begin_borrow(
        &mut self,
        type_idx: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        // Session-14: resolve via THIS instance's own map.
        let id = self.resources.resource_id(type_idx)?;
        let mut reg = self.resources.registry.lock();
        reg.begin_borrow(id, handle)
    }

    /// M6 cross-component: release a borrow lease taken out via
    /// [`Self::begin_borrow`]. Decrements `num_lends`; if the
    /// counter is already zero the call is rejected with
    /// [`ResourceError::BorrowUnderflow`].
    ///
    /// # Errors
    ///
    /// [`RuntimeError::UnknownResourceType`] on a bad typeidx,
    /// [`RuntimeError::Resource`] on stale / forged / underflowed
    /// leases.
    pub fn end_borrow(
        &mut self,
        type_idx: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<(), RuntimeError> {
        // Session-14: resolve via THIS instance's own map.
        let id = self.resources.resource_id(type_idx)?;
        let mut reg = self.resources.registry.lock();
        reg.end_borrow(id, handle)
    }

    /// M6 cross-component: transfer an `own<T>` handle from this
    /// instance to `other`.
    ///
    /// Semantically models what happens on the wire when instance A
    /// canon-lowers an `own<T>` into a call on instance B: A's
    /// handle is consumed, B mints a fresh handle from the same
    /// underlying rep, and any subsequent access to A's handle
    /// fails with [`ResourceError::StaleHandle`]. B's fresh handle
    /// carries B's [`crate::InstanceOwner`], so a drop on A after
    /// transfer surfaces as [`ResourceError::WrongOwner`] (in fact
    /// the generation-bump on A's slot means it fails with
    /// [`ResourceError::StaleHandle`] first — the handle no longer
    /// resolves).
    ///
    /// The receiving instance MUST have a table for the same
    /// [`wasmcm_ir::ResourceId`]. In the M6 cross-instance slice this
    /// invariant holds when the two instances share a resource
    /// type via component-level imports/exports; the runtime
    /// enforces it by looking up the resource identity on the
    /// target and returning [`RuntimeError::UnknownResourceType`]
    /// on mismatch.
    ///
    /// # Errors
    ///
    /// - [`RuntimeError::UnknownResourceType`] if either side does
    ///   not know about the resource identity.
    /// - [`RuntimeError::Resource`] wrapping
    ///   [`ResourceError::WrongOwner`] if `handle` was not minted
    ///   by `self`, or [`ResourceError::OutstandingBorrows`] if
    ///   the handle still has live borrows (transferring while
    ///   borrowed would strand the borrows).
    pub fn transfer_own_to(
        &mut self,
        other: &mut RuntimeInstance,
        type_idx: TypeIdx,
        other_type_idx: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<ResourceHandle, RuntimeError> {
        // Consume the source handle via the ownership-checked drop.
        // This also refuses on outstanding borrows — a transferred
        // handle cannot leave live borrows behind on the sender.
        //
        // Session-14: resolve both TypeIdxes via each instance's own
        // map. The identity check below still compares
        // `src_id == dst_id`, which is exactly the invariant that
        // both instances (regardless of composition) name the same
        // underlying resource type.
        let src_id = self.resources.resource_id(type_idx)?;
        let rep = {
            let mut src_reg = self.resources.registry.lock();
            src_reg.drop_own(src_id, handle)?
        };
        // Cross-instance identity check must run against the
        // destination's registry to catch the case where `other`
        // knows the same `TypeIdx` under a different `ResourceId`
        // (or does not know it at all).
        let dst_id = other.resources.resource_id(other_type_idx)?;
        let dst_handle = {
            let mut dst_reg = other.resources.registry.lock();
            if src_id != dst_id {
                return Err(RuntimeError::UnknownResourceType {
                    type_idx: other_type_idx,
                });
            }
            // Mint a fresh handle in the destination table. The new
            // handle carries `other`'s owner (per
            // `ResourceTable::new_own`) so a subsequent drop by
            // `self` would fail WrongOwner even if the caller kept
            // a reference-typed copy.
            dst_reg.new_own(dst_id, rep)?
        };
        Ok(dst_handle)
    }

    /// Look up the rep value the handle currently maps to in the
    /// resource table backing `type_idx`. Exposed so tests can check
    /// the runtime's view without going through a canon lift.
    ///
    /// # Errors
    ///
    /// Same shape as [`Self::drop_resource`]; stale / forged handles
    /// return [`RuntimeError::Resource`].
    pub fn resource_rep(
        &self,
        type_idx: TypeIdx,
        handle: ResourceHandle,
    ) -> Result<u64, RuntimeError> {
        // Session-14: resolve via THIS instance's own map.
        let id = self.resources.resource_id(type_idx)?;
        let reg = self.resources.registry.lock();
        reg.rep(id, handle)
    }

    /// Roadmap-post-second-adapter §A1b resource-plumbing arc Slice
    /// 1a (2026-09-26) — hand back an Arc-clone-friendly
    /// [`crate::HostResourceMinter`] onto this instance's resource
    /// state, so an out-of-crate host-callback context (wamr-cm's
    /// `WamrCmHostCallCtx`, primarily) can mint and query resource
    /// handles from a dispatch closure that has no reach back into
    /// this `&mut self`.
    ///
    /// Cheap: two `Arc::clone`s over the shared registry + this
    /// instance's `TypeIdx` → `ResourceId` map.
    ///
    /// Callers hold the returned minter for the lifetime of the
    /// dispatch closure that captured it. When THIS `RuntimeInstance`
    /// drops, the shared registry's Arc refcount holds it alive
    /// until every outstanding minter clone also drops — a benign
    /// leak (an entry-less registry) rather than a use-after-free.
    ///
    /// # See also
    ///
    /// [`crate::HostResourceMinter`] for the type-level docs +
    /// method surface.
    #[must_use]
    pub fn host_resource_minter(&self) -> crate::HostResourceMinter {
        self.resources.to_minter()
    }

    /// Roadmap-post-second-adapter §A1b resource-plumbing arc Slice
    /// 1c (2026-09-26) — resolve `(interface_name, resource_name)`
    /// to the component-level [`TypeIdx`] the runtime's resource
    /// tables key on.
    ///
    /// Walks this instance's `component.imports` for the interface
    /// whose extern name matches `interface_name`, then scans
    /// `component.types_by_idx` for an entry that resolves to
    /// [`crate::resource_slot::ResourceSlot::Imported`] with a
    /// matching `(source_import, source_name)` — that entry's
    /// ordinal is the answer.
    ///
    /// Returns `None` when:
    /// - no import has the given name;
    /// - the import isn't an [`wasmcm_ir::ExternType::Instance`]
    ///   whose instance-type body exports a resource with the
    ///   given name;
    /// - or when the interface's resource is a `Defined` (in-
    ///   component) resource rather than an imported one — this
    ///   resolver targets the classic host-imported-resource shape
    ///   (WASI stdio / io / filesystem).
    ///
    /// # Usage
    ///
    /// Consumers pair this with [`crate::HostResourceMinter`] to
    /// service `HostCallCtxImpl::new_host_resource(interface,
    /// resource_name, rep)` end-to-end:
    ///
    /// ```ignore
    /// let type_idx = instance
    ///     .resolve_imported_resource_type_idx("wasi:io/streams@0.2.6", "output-stream")
    ///     .ok_or_else(|| /* CapabilityUnavailable */)?;
    /// let handle = minter.new_own(type_idx, rep as u64)?;
    /// ```
    #[must_use]
    pub fn resolve_imported_resource_type_idx(
        &self,
        interface_name: &str,
        resource_name: &str,
    ) -> Option<TypeIdx> {
        use crate::resource_slot::{resolve_resource_slot, ResourceSlot};
        let target_import_idx = self
            .component
            .imports
            .iter()
            .position(|imp| imp.name.name.as_ref() == interface_name)?;
        #[allow(clippy::cast_possible_truncation)]
        let target_import_idx = target_import_idx as u32;
        for i in 0..self.component.types_by_idx.len() {
            #[allow(clippy::cast_possible_truncation)]
            let ty_idx = TypeIdx(i as u32);
            let Some(ResourceSlot::Imported {
                source_import,
                source_name,
            }) = resolve_resource_slot(&self.component, ty_idx)
            else {
                continue;
            };
            if source_import != target_import_idx {
                continue;
            }
            let Some(name_str) = self.component.strings.get(source_name) else {
                continue;
            };
            if name_str == resource_name {
                return Some(ty_idx);
            }
        }
        None
    }

    /// Roadmap-post-second-adapter §A1b resource-plumbing arc Slice
    /// 1c — enumerate every imported resource this component names
    /// as `(interface_name, resource_name, TypeIdx)` triples.
    ///
    /// Consumers use this at instantiate-time to pre-build a
    /// `BTreeMap<(String, String), TypeIdx>` so a
    /// `HostCallCtxImpl::new_host_resource(interface, resource_name,
    /// rep)` call can look up the TypeIdx in O(log n) without
    /// re-walking `types_by_idx` per invocation. wamr-cm's dispatch
    /// closure captures the pre-built map + a
    /// [`crate::HostResourceMinter`] clone and uses both to service
    /// the trait method.
    ///
    /// Only [`crate::resource_slot::ResourceSlot::Imported`] entries
    /// are returned — the `Defined` case (component-declared
    /// resources) isn't relevant to the host-imported-resource
    /// shape this resolver targets. Multiple `types_by_idx` entries
    /// that alias the same host resource yield distinct triples
    /// with the same `(interface_name, resource_name)` pair; the
    /// caller's BTreeMap will collapse them because
    /// `resolve_imported_resource_type_idx` returns the FIRST match
    /// in wire order and both aliases resolve to the same underlying
    /// [`crate::resource_slot::ResourceSlot::Imported`] key.
    #[must_use]
    pub fn imported_resource_types(
        &self,
    ) -> Vec<(String, String, TypeIdx)> {
        use crate::resource_slot::{resolve_resource_slot, ResourceSlot};
        let mut out: Vec<(String, String, TypeIdx)> = Vec::new();
        let mut seen: alloc::collections::BTreeSet<(u32, u32)> =
            alloc::collections::BTreeSet::new();
        for i in 0..self.component.types_by_idx.len() {
            #[allow(clippy::cast_possible_truncation)]
            let ty_idx = TypeIdx(i as u32);
            let Some(ResourceSlot::Imported {
                source_import,
                source_name,
            }) = resolve_resource_slot(&self.component, ty_idx)
            else {
                continue;
            };
            // Dedupe by (source_import, source_name.0) — multiple
            // aliases to the same host resource collapse to one row.
            if !seen.insert((source_import, source_name.0)) {
                continue;
            }
            let Some(imp) = self.component.imports.get(source_import as usize) else {
                continue;
            };
            let Some(name_str) = self.component.strings.get(source_name) else {
                continue;
            };
            out.push((
                imp.name.name.to_string(),
                name_str.to_string(),
                ty_idx,
            ));
        }
        out
    }
}
