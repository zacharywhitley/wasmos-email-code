# Integrating wasm-cm into wasmos

**Status:** Design proposal. Revision 2 (2026-07-23). No code changes yet.

## Framing

The core insight — from a design conversation on 2026-07-23 — is that
wasmos:runtime should **separate the Core Wasm interface from the
Component Model interface**, then let `component-model` be satisfied
by *either*:

- **Native passthrough** — the underlying engine has built-in CM
  support (wasmtime).
- **Portable wasm-cm** — wasm-cm's runtime-guest loaded above the
  engine's `core` interface. Works with any core-Wasm engine.

Once this split lands, integrating wasm-cm into wasmos is not a
special case per JS/Rust deployment — it's the *default* way any
engine that lacks native CM gets Component Model support.

## Current shape (what's here today)

`wasmos:runtime@0.1.0` has one `interface control` (in
`wit/deps/wasmos-runtime/control.wit`) that mixes runtime + component
concerns:

```wit
interface control {
    resource runtime { constructor(limits); }
    resource component {  // ← CM only
        from-bytes: static func(runtime: borrow<runtime>, bytes: list<u8>) -> result<component, error>;
    }
    resource instance {   // ← CM only
        from-component: static func(...) -> result<instance, error>;
        invoke: func(export-name: string, args: list<value>) -> result<list<value>, error>;
    }
}
```

There's no `resource module` or `resource core-instance` — the
portable frontend goes straight to components. Adapters that don't
natively support CM (WAMR, Endive, plain V8) have no path other than
to fake CM entirely.

`info.wit` already documents `"component-model"` as an OPTIONAL
feature name via `supports(feature)`, so the design intent to make CM
optional is there — the interface doesn't yet reflect it.

## Proposed shape: split `control` into `core` + `component-model`

`wasmos:runtime@0.2.0` (breaking bump; pre-1.0 permits it):

```wit
package wasmos:runtime@0.2.0;

interface types { ... }   // unchanged

interface info {
    // "core" is ALWAYS supported.
    // "component-model" is queried; may be missing.
    supports: func(feature: string) -> bool;
    get-info: func() -> runtime-info;
}

interface core {
    use types.{value, capability, resource-limits, error};

    resource runtime {
        constructor(limits: resource-limits);
    }

    resource module {
        from-bytes: static func(runtime: borrow<runtime>, bytes: list<u8>) -> result<module, error>;
        exports: func() -> list<tuple<string, external-type>>;
    }

    resource core-instance {
        from-module: static func(
            runtime: borrow<runtime>,
            module: borrow<module>,
            imports: list<core-import>,
        ) -> result<core-instance, error>;

        invoke: func(export-name: string, args: list<core-value>) -> result<list<core-value>, error>;
    }
}

interface component-model {
    use types.{value, capability, error};
    use core.{runtime};   // component-model uses core's runtime

    resource component {
        from-bytes: static func(runtime: borrow<runtime>, bytes: list<u8>) -> result<component, error>;
        export-names: func() -> list<string>;
    }

    resource instance {
        from-component: static func(
            runtime: borrow<runtime>,
            component: borrow<component>,
            caps: list<capability>,
        ) -> result<instance, error>;

        invoke: func(export-name: string, args: list<value>) -> result<list<value>, error>;
    }
}

interface run {
    // fire-and-forget REQUIRES component-model
    use types.{value, capability, error};
    exec: func(component-bytes: list<u8>, caps: list<capability>) -> result<value, error>;
}
```

## The adapter matrix

Two independent choices per backend: how you provide `core`, and how
you provide `component-model` (if at all).

| Adapter | `core` via | `component-model` via |
|---|---|---|
| `adapter-wasmtime` | wasmtime core-wasm | **wasmtime native CM** (passthrough) |
| `adapter-wasmtime-portable` | wasmtime core-wasm | wasm-cm runtime-guest (validation of portable path) |
| `adapter-wamr` | WAMR | wasm-cm runtime-guest |
| `adapter-endive` | Endive JVM core-Wasm | wasm-cm runtime-guest |
| `adapter-js` (or `wasmjs`) | V8 / workerd | wasm-cm runtime-guest via wasmcm-host-shim |
| minimal engine | ANY core-Wasm engine | NOT SUPPORTED (adapter omits `component-model`) |

**The killer property:** any engine that provides `core` gets
`component-model` for free — just load and run wasm-cm's runtime-guest
above it. Native-CM is a per-adapter optimization, not the primary
path.

## Why this beats the previous plan (Option B, revision 1)

Rev 1 said "wasmjs IS the wasmos:runtime for JS; delete adapter-js."
That was JS-specific. The problem: it doesn't generalize. WAMR and
Endive have the same "no native CM" problem; a JS-only answer doesn't
serve them.

Rev 2 recognizes that "no native CM" is a general property of
engines. The portable wasm-cm path is the general answer. JS is one
instance; WAMR and Endive are two more; adding new engines going
forward gets `component-model` support with zero incremental adapter
work.

## Sequenced execution plan

### Phase 0 — this design doc

Landed. Not code.

### Phase 1 — WIT refactor (wasmos)

Split `wit/deps/wasmos-runtime/control.wit` into:
- `core.wit` — `resource runtime`, `resource module`, `resource core-instance`.
- `component-model.wit` — `resource component`, `resource instance`.
- `control.wit` — reduced to a compatibility shim that re-exports both;
  eventually removed at @0.3.0.

Bump package to `wasmos:runtime@0.2.0`. Document the split in the
package's README and in `docs/wasm-cm-integration.md`.

Acceptance: `wit-parser` accepts the new package; existing
`use control.{...}` consumers get a deprecation notice.

### Phase 2 — adapter-wasmtime updates

Adapter-wasmtime today (via the top-level `host:wasmtime` interface)
already speaks CM natively. Update it to:
- Implement `core` (compile module + instantiate + invoke).
- Implement `component-model` via wasmtime's native CM path (passthrough).
- Advertise `supports("core") -> true`, `supports("component-model") -> true`.

This proves the two-interface separation works on a native-CM backend.

Acceptance: existing wasmos smoke tests pass on adapter-wasmtime;
new tests hit both `core` and `component-model` paths independently.

### Phase 3 — new `adapter-wasm-cm`

New crate: `crates/adapter-wasm-cm/`. Implements
`component-model` by:
1. Embedding `wasmcm-runtime-guest.wasm` (via `include_bytes!`).
2. Compiling and instantiating the runtime-guest via
   the `core` interface.
3. Exposing wasmos:runtime's `component-model` operations by driving
   the runtime-guest's `wasmcm_parse_v2`/`instantiate_v2`/
   `call_export_v2` C ABI.

Adapter is `core`-agnostic — it works with ANY backend that provides
`core`. First integration target: adapter-wamr.

Acceptance: adapter-wamr + adapter-wasm-cm composed together give
component-model support to WAMR-hosted deployments end-to-end.

### Phase 4 — retarget `adapter-js` (or replace with wasmjs)

`adapter-js` currently implements the pre-split `wasmos:runtime/control`
on top of `host:js`. Two options:

**Option A — Rewrite adapter-js.**
It becomes a thin implementation of `core` on top of V8's
`WebAssembly.*` API + a thin implementation of `component-model` using
adapter-wasm-cm's approach. All in Rust, compiled to wasm.

**Option B — Wasmjs IS the JS adapter.**
`adapter-js` is deleted. wasmjs (JavaScript, not wasm) implements
`core` (via V8 directly) and imports adapter-wasm-cm's approach in JS
by hosting the runtime-guest via wasmcm-host-shim. wasmjs is the JS-
side wasmos:runtime.

Pick during Phase 4 kickoff. Option A preserves the "adapter is wasm"
symmetry; Option B keeps the JS glue thinner.

Acceptance: JS deployments load a component through the new pipeline;
wasmos-host-js is no longer a mandatory dep.

### Phase 5 — wasmbrowsers / wasmworkers dual-path

Add wasmjs as an alternative loader alongside the existing
wasmos-host-js path. Playwright and workerd tests grow a matrix
column for the new path. Both loaders coexist; users pick per project.

Acceptance: both loaders pass their existing test suites; new-path
tests pass on chromium/firefox/webkit/workerd.

### Phase 6 — deprecate wasmos-host-js

Only when all in-tree consumers have migrated and a deprecation
window has elapsed.

## Risks

- **WIT compatibility break.** The `control` → `core` +
  `component-model` split is a breaking change. Mitigation: pre-1.0
  package; keep `control` as a compat shim in `0.2.x` and remove at
  `0.3.0`.
- **adapter-wasm-cm needs `core` fully implemented under it.** For
  first integration on WAMR: crates/host-wamr's current shape needs
  to grow enough to expose `core` completely. Depending on WAMR
  bindings maturity, this may block Phase 3.
- **Two component-model implementations per backend that has both.**
  adapter-wasmtime and adapter-wasm-cm both provide `component-model`
  on wasmtime; users pick per deployment. Concern: fragmentation.
  Mitigation: adapter-wasmtime's native path is the default;
  adapter-wasmtime-portable exists only for CM-implementation
  validation.
- **runtime-guest is 1.1MB.** Every adapter using it pays that. For
  most deployments this is fine, but wasmworkers is bundle-size-
  sensitive (3MB compressed cap). Mitigation: dead-code-eliminate
  runtime-guest per-deployment; document the size budget.
- **wasmjs is MVP quality.** End-to-end invoke with real args + return
  values isn't proven for a non-trivial component. Mitigation: Phase 4
  gates on parity with wasmos smoke fixtures.

## What this doc explicitly does NOT do

- Move any code.
- Rewrite `wasmos:runtime` today — Phase 1 does that once signed off.
- Prescribe how `core` and `component-model` compose in Rust adapter
  code (that's Phase 2's design).
- Speak to WASI (separate design surface — see wasi-p2-rs).
- Commit to Option A or B for adapter-js (Phase 4 decides).

## Signal to start execution

All of:
- Signoff on the split (`core` + `component-model` as separate
  interfaces).
- Signoff on the adapter matrix.
- Willingness to accept a breaking WIT bump to
  `wasmos:runtime@0.2.0`.
