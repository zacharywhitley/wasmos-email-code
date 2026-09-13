# ADR-0031 — Security Review Checklist

**Companion to**: `ADR-0031-linker-host-callback.md`
**Status**: For reviewer use
**Scope**: The `unsafe` code + aliasing tradeoffs the ADR-0031 prototype
introduces to wasmOS. Not the ADR's high-level design decision itself.

## What to review

Three code locations. Everything else in the prototype is safe Rust.

### 1. `src/callback_dispatch_tls.rs` — scoped-TLS module

~300 LOC. Mirrors the audited pattern in
`wasmtime/src/runtime/component/concurrent/tls.rs` (BSD-3 wasmtime crate).

Structural invariants (verified in module tests + safety commentary):

- `set(&mut Store<HostState>, || f())` borrows the store into a
  stack-allocated `SetStorage` for the duration of `f`. `f` cannot
  hold a `&mut Store` alongside; must go through `get`/`try_get`.
- `try_get(|access| ...)` reborrows the store for the closure's
  scope only; a `Taken` state prevents recursive `get`s from
  aliasing the same `&mut`.
- `RawInstallGuard` from `install_raw` restores the previous TLS
  entry on drop, including panic paths (RAII).

Adopted verbatim from wasmtime's tls.rs where applicable; the diff
against upstream is:
- Store type: `Store<HostState>` (concrete) vs `dyn VMStore` (dynamic)
- TLS backend: standard `thread_local!` vs raw C-ABI helper functions
- Constructor split: `set()` is the safe scoped API; `install_raw()`
  is a new `unsafe fn` companion for the wasmos embedder case

**Reviewer question**: is the scoped-TLS pattern acceptable *at all*
in wasmos, given wasmtime's own precedent?

### 2. `unsafe fn install_raw` (in the TLS module)

Raw pointer install without holding a Rust borrow. Returns an RAII
guard that clears the TLS entry on drop. Called from
`invoke_with_scope` — see location 3 below.

Safety commentary states:
- The pointer will be `&mut`-borrowed by wasmtime concurrently with
  any `get()` reborrow → **UB under strict Rust aliasing rules.**
- Precedent: wasmtime's internal `component::concurrent::tls` does
  the same shape for its own async futures.
- Callers must guarantee (1) pointer valid for guard lifetime,
  (2) no active `&mut` at `get` reborrow sites, (3) guard dropped
  before wasmtime future completes.

**Reviewer question**: is a wasmos-external clone of wasmtime's
internal pattern acceptable, or does this need to go through an
upstream request to make wasmtime's tls module `pub`?

### 3. `unsafe { install_raw(...) }` call site in `host_invocation.rs::invoke_with_scope`

Concrete safety argument for this call site:

- `invoke_with_scope` holds `&mut Store<HostState>` for the entire
  function scope. The RAII guard binds the TLS entry BEFORE
  `body(store)` consumes the borrow into the future, and drops on
  scope exit regardless of outcome (Ok/Err/panic via
  `AssertUnwindSafe`).
- Between guard install and guard drop, the store is held by
  wasmtime inside the future — the guard's pointer is aliasing
  wasmtime's borrow throughout.
- Every `try_get` reborrow happens from inside a linker-callback
  closure fired during wasmtime's guest execution. At the moment
  of reborrow: wasmtime holds `&mut Store` above on the callstack
  but is *inside a host-call transition* that has not yet returned
  to wasm — wasmtime's own reentrancy invariant is at rest.
- ADR-0031's two-component model ensures the callback recipient is
  a distinct component Instance from the registrar; wasmtime's
  per-Instance reentrance check permits the recipient's export
  invocation from the reborrow.

**Reviewer question**: is the "concurrent aliasing but the other
borrower is momentarily idle" argument sound? Under strict Stacked
Borrows / Tree Borrows it is not; under wasmtime's operational
semantics it is.

### 4. `dispatch_to_recipient_async` — raw pointer across await

Held for the duration of `Func::call_async(&mut *outer_store, ...).await`.
Wasmtime's own async machinery (`component::concurrent::tls`) may
reach the store internally during poll cycles.

**Reviewer question**: does the raw pointer conflict with wasmtime's
own internal store threading? Empirically: the end-to-end test
succeeds (or fails only at reentrancy, an unrelated per-Instance
check).

### 5. `SendPtr` wrapper on `wt_results` slice

`func_new_async` requires the returned future be Send. Raw pointers
to `[wasmtime::Val]` aren't Send by default. The wrapper is
encoded as `(usize, usize)` (pointer address + length) — inherently
Send — and reconstructed inside the async block.

**Reviewer question**: is encoding a pointer as `usize` to cross the
Send boundary acceptable? Standard practice in async Rust for
FFI-shaped pointers, but the usual caveats apply.

## Threat model

The primitive doesn't change the wasmos capability model. See ADR-0031
§Security analysis. Reviewer should verify:

- No code path lets a component reach memory or capabilities it
  didn't already have.
- Guest wasm cannot observe the raw pointer or affect its lifetime.
- The RAII guard's drop cannot be skipped (Rust drop guarantee holds
  through panic; guard is on the stack).

## What the reviewer's decision determines

- **Accept unsafe as landed**: prototype proceeds through review; the
  same shape ships in the 0.11 release.
- **Reject unsafe pattern**: back out `install_raw`; go back to
  §Invocation slice recon and pick path (b) (full async yield
  architecture) or path (c) (recipient collapses to wasm-func in
  nested store — loses `host:wasmtime` access).
- **Accept but require wasmtime-upstream request**: file an issue
  against wasmtime to `pub` the `component::concurrent::tls` module,
  and land wasmos's version as a temporary bridge to be retired
  once upstream lands.

## Empirical status at review time

- All 5 `callback_dispatch_tls` unit tests pass
- `e2e_adr_0031_prototype` test compiles + runs — chain reaches
  wasmtime's per-Instance reentrancy check (expected boundary given
  the wac-composed fixture)
- `e2e_adr_0031_separate_instances` test (WIP as of this checklist)
  demonstrates the success path with registrar + recipient as
  distinct Instances

## Files to inspect

- `src/callback_dispatch_tls.rs` (module)
- `src/host_invocation.rs::invoke_with_scope` (unsafe call site)
- `src/host_wasmtime_component.rs::dispatch_to_recipient_async` (raw
  pointer across await)
- `src/host_wasmtime_component.rs::define_func_with_callback` closure
  (SendPtr wrapper on wt_results)

## Contact

Prototype landed 2026-09-12. See ADR-0031 for author + design context.
