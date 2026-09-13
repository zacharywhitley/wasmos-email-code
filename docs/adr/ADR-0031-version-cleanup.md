# ADR-0031 — Version Cleanup Plan

**Companion to**: `ADR-0031-linker-host-callback.md` §Rollout
**Status**: Ready to execute (ADR-0031 accepted 2026-09-13)

## Current state

Prototype WIT lives at `wit/linker-callback.wit` +
`wit/callback-recipient.wit`, both packaged `host:wasmtime@0.10.0`.
The ADR-0031 §Rollout says the accepted form ships at
`host:wasmtime@0.11.0`, keeping 0.10 as the LTS stability channel.

Prototype landed at 0.10 for testing simplicity — the primitive
`use linker.{linker}` cross-references the existing 0.10.0 linker
resource. WIT tooling's semver-compat resolver only crosses PATCH
boundaries; different MINOR versions are separate packages
(runtime-info.wit precedent).

## What the merge cleanup does

### 1. Duplicate the 0.10 primitives into `wit-latest/`

`wit-latest/` currently holds a starter surface for 0.11 additions
(currently just runtime-info). To ship the ADR-0031 primitives at
0.11, we duplicate the relevant 0.10 interfaces (or their subsets)
into `wit-latest/` alongside the new interfaces:

- `wit-latest/linker.wit` — copy of the 0.10 linker resource
  interface, repackaged as `host:wasmtime@0.11.0`
- `wit-latest/store.wit` — same shape
- `wit-latest/types.wit` — same shape (for val-type, error)
- `wit-latest/linker-callback.wit` — NEW at 0.11, uses the 0.11
  linker
- `wit-latest/callback-recipient.wit` — NEW at 0.11

### 2. Update `wit-latest/world.wit`

Add `linker-callback` (and its transitive dependencies) to
`runtime-host-latest`. Add a companion
`runtime-host-latest-with-callbacks` world that also exports
`callback-recipient` per the ADR's `include ...; export
callback-recipient;` pattern.

### 3. Delete the 0.10 prototype primitives

`wit/linker-callback.wit` and `wit/callback-recipient.wit` are
removed once the 0.11 versions land. The 0.10 world's
`import linker-callback;` line goes away.

### 4. Update wasmos's bindgen! blocks

`src/lib.rs` currently has:

```rust
wasmtime::component::bindgen!({
    path: "wit",
    world: "runtime-host",
    ...
});
```

That's the 0.10 world. When ADR-0031 is at 0.11, the bindgen macro
that generates the `linker_callback::Host` trait needs to point at
the 0.11 world (which is in `wit-latest`). Either:

- (a) The existing runtime-host bindgen gains the 0.11 interfaces
  (via `path: ["wit", "wit-latest"]` or similar composite path).
- (b) A separate bindgen block against wit-latest generates the
  0.11 trait; the impl in `host_wasmtime_component.rs` implements
  both traits.

(b) is cleaner but doubles impl surface. (a) requires wit-parser
support for cross-directory package resolution.

### 5. Update the wasmtime v48 adapter

The v48 adapter (`runtime/wasmtime/v48/`) exposes host:wasmtime.
When 0.11 is the primary version:

- `add_all_to_linker` registers BOTH the 0.10 and 0.11 versions on
  a wasmtime `component::Linker`. Consumers targeting 0.10 link
  against the LTS registration; consumers targeting 0.11 link
  against the new one.
- Runtime dispatch uses the same underlying HostState.

The runtime-info precedent (see `wit-latest/runtime-info.wit`
header) documents this dual-registration pattern.

### 6. Fiji-side consumers

The fijivm registrar + recipient crates import `host:wasmtime@0.10.0`
in their WIT. On 0.11 adoption:

- `crates/fiji-jit-loader-host-registrar/wit/world.wit` — bump to
  `host:wasmtime@0.11.0` imports
- `crates/fiji-jit-loader-host-recipient/wit/world.wit` — same

The WIT deps directories on the fiji side (mirrors of wasmos's
wit tree) need to be regenerated from wasmos's `wit-latest/`.

### 7. Cross-adapter follow-ups

WAMR and V8/workerd adapters get their own version bumps per their
own ADR-0032 / ADR-0033 (stubs filed as follow-up). Fiji doesn't
target those adapters directly, so this is not blocking.

## Testing during cleanup

Both integration tests (`e2e_adr_0031_prototype` +
`e2e_adr_0031_separate_instances`) should be rerun after cleanup.
Regenerated fixtures required — the registrar + recipient .wasm
components need rebuild against 0.11 WIT.

Expected: same outcomes.

## Rollback

If cleanup surfaces problems the prototype didn't:

1. Revert the `wit/` deletion.
2. The 0.10 prototype primitives are back in place.
3. Fiji-side crates continue to work.
4. Restart cleanup after resolving.

The prototype at 0.10 is a valid interim state; the 0.11 move is
purely a versioning cleanup for the LTS story, not a functional
change.

## Estimate

- WIT restructure: 2-4 hours
- Bindgen adjustments: 2-4 hours (option a) or 4-6 hours (option b)
- Adapter wiring: 2-3 hours
- Fiji-side regen: 30 min
- Testing + fixup: 2-4 hours

Total: ~1 day of focused work post-review approval.
