# M18.9 — Cognition regression parity: BLOCKED

**Status:** blocked — architectural mismatch, not a wasi version issue.

**Date:** 2026-08-09
**Binary tested:** `target/release/browser-webgpu-host` @ `f3d003c`
**Artifact tested:** `/Users/zacharywhitley/git/cognition/web/public/adopt/wasi-nn-smoke-hybrid.adopt.wasm`

## What was tried

Direct run per the M18.9 briefing:

```
target/release/browser-webgpu-host \
  /Users/zacharywhitley/git/cognition/web/public/adopt/wasi-nn-smoke-hybrid.adopt.wasm
```

Actual failure at instantiation:

```
browser-webgpu-host: instantiating wasi:cli/command component:
  component imports instance `wasip2:host/primitives@0.1.0`,
  but a matching implementation was not found in the linker:
  instance export `stream-stdin-read` has the wrong type:
  function implementation is missing
```

## Root cause — not the anticipated wasi-version mismatch

The M18.7 caveat anticipated a `wasi:cli/run@0.2.0` ↔ `@0.2.12` version
skew resolvable by a wasm-tools adapter transform. That guess was based
on the toolchain rustc 1.97.1 emits.

The actual composed artifact's world (from
`wasm-tools component wit wasi-nn-smoke-hybrid.adopt.wasm`) is:

```wit
world root {
  import wasi:cli/terminal-input@0.2.3;
  import wasi:cli/terminal-output@0.2.3;
  import wasi:cli/terminal-stdin@0.2.3;
  import wasi:cli/terminal-stdout@0.2.3;
  import wasi:cli/terminal-stderr@0.2.3;
  import browser:webgpu/types@0.8.0;
  import browser:webgpu/gpu@0.8.0;
  import wasip2:host/primitives@0.1.0;

  export tegmentum:wasi-nn-vits-smoke/tester;
}
```

Three architectural facts fall out:

1. **The artifact is not a `wasi:cli/command`.** It exports
   `tegmentum:wasi-nn-vits-smoke/tester.run(model-dir: string) ->
   result<smoke-result, string>` and has **no** `wasi:cli/run` export.
   `browser-webgpu-host` currently instantiates every component as
   `wasi:cli/command` via `wasmtime_wasi::p2::bindings::sync::Command`,
   which cannot bind this world.

2. **The composition uses `wasip2:host/primitives@0.1.0` — a wasm-cm
   custom shim, not standard WASI.** Cognition's compose recipe
   (`scripts/compose-wasi-nn-smoke.sh` step 2) `wac plug`s the smoke
   consumer with `wasi_stack.wasm`, a component that
   **exports** every standard `wasi:cli/*`, `wasi:io/*`,
   `wasi:filesystem/*`, `wasi:clocks/*`, `wasi:random/*` @0.2.3 and
   **imports** only `wasip2:host/primitives@0.1.0`. The net effect is
   that every OS-facing call in the smoke gets funneled through this
   19-method primitives interface (`stream-stdin-read`,
   `stream-stdout-write`, `fs-read`, `fs-write`, `fs-open`, `fs-close`,
   `fs-stat`, `fs-preopen-count`, `fs-preopen-name`, `args-count`,
   `args-get`, `env-count`, `env-get-at`, `proc-exit`,
   `clock-monotonic-now-ns`, `clock-wall-now-ns`,
   `clock-monotonic-resolution-ns`, `random-get-bytes`,
   `stream-stderr-write`). `wasmtime-wasi` does not know about
   `wasip2:host/primitives` — it satisfies the standard `wasi:*`
   surface directly.

3. **Cognition's JS harness drives this component via a
   wasmos-browser custom ABI, not the standard component-model
   interface.** Per
   `cognition/web/src/adopt/speech.js`, invocation goes through
   `driver.callExport('tegmentum:wasi-nn-vits-smoke/tester#run',
   encodeFrame([val.string('/models')]))` — the args and results are
   binary frames encoded by a custom codec, not standard component-model
   values. That's an implementation detail of the JS harness (the
   canonical ABI is respected in the wasm), but it hints at how far the
   design is oriented around wasmos-browser rather than a native host.

The M18.7 wasi-version caveat is a red herring: the composed artifact
imports no `wasi:cli/run@*` at all, and the `wasi:cli/terminal-*@0.2.3`
imports it does carry are resource-only markers whose version mismatch
`wasmtime-wasi` 47 could adapt if that were the only issue.

## `wasm-tools` version-adapter is not applicable

The M18.9 briefing's Step 2 mitigation ("try `wasm-tools compose`
adapter for wasi 0.2.0 → 0.2.12 bridge") is not applicable — there is
no `wasi:*` version bridge that would satisfy `wasip2:host/primitives`
or turn the tester export into a `wasi:cli/run` export. The gap is
architectural, not versional.

## What "same wasm, different host" would require

Two paths would make M18.9 achievable. Both are out of the M18.9 90-min
budget and touch scopes the task explicitly protects.

### Path A — cognition-side compose variant (out of scope per briefing)

Add a `scripts/compose-wasi-nn-smoke.sh --variant=native` mode that:

1. Skips the `wac plug + wasi_stack.wasm` step, leaving the composed
   artifact importing standard `wasi:cli/*` / `wasi:io/*` /
   `wasi:filesystem/*` / … at whatever wasi version the smoke consumer
   was built against. `wasmtime-wasi` satisfies that surface
   natively.
2. Wraps the composed artifact with a small `wasi:cli/command`-shaped
   crate exporting `wasi:cli/run` whose `run()` body calls
   `tegmentum:wasi-nn-vits-smoke/tester.run("/models")` and prints the
   `md5` + `sample-count` fields to stdout for the M18.9 gate to
   assert on.
3. Sets `INFLECT_TTS_ROOT`'s `nano-tvm/` as a preopen at `/models`
   via the standalone binary's `--dir` option (to add).

Blocker: this is cognition-side work the M18.9 briefing explicitly
rules out ("Do NOT modify cognition — composed artifacts are inputs,
don't rebuild"). Also touches wasi-version compatibility (the smoke
consumer imports `wasi:*@0.2.3`; `wasmtime-wasi` 47.0.2 exports at
`@0.2.12`, so a `wasm-tools` version-adapter would still be needed).

### Path B — browser-webgpu-host implements the wasm-cm shim

`browser-webgpu-host` grows a `wasip2_host_primitives` module that:

1. Generates bindings from a hand-authored
   `wit/wasip2-host-primitives.wit` (the interface is fully in
   `wasi-nn-smoke-hybrid.adopt.wasm`; extract with
   `wasm-tools component wit`).
2. Implements all 19 methods against `WasiCtx`:
   - `fs-*` routes to `WasiCtx`'s preopen table via a
     table-of-open-fds mirroring cognition's `wasi-fs-impl.js`
   - `stream-stdout-write` / `stream-stderr-write` writes to
     inherited stdio
   - `args-*` / `env-*` reads from a caller-configured argv / env
   - `clock-*` / `random-*` maps to standard host clocks/random
   - `proc-exit` traps with a status code
3. Adds `--dir HOST:GUEST` and `--env K=V` options to the CLI so the
   caller can wire `/models` → `$INFLECT_TTS_ROOT/…/nano-tvm/`.
4. Changes `run_component` to invoke
   `tegmentum:wasi-nn-vits-smoke/tester#run` directly (via wit-bindgen
   `Instance::instantiate` + a hand-generated `Tester` binding),
   passing `/models` and printing the resulting record.
5. Also implements `wasi:cli/terminal-*@0.2.3` — either by pinning
   the wit at that version to match cognition's imports, or by wiring
   a version-adapter into the linker. `wasmtime-wasi` 47 exports
   `@0.2.4` / `@0.2.12`; either the linker needs `wit-bindgen` output
   at the older version or the wit needs a bridge.

Blocker: this is a full second host lane (~4-6 hours of focused
work), duplicating the JS-side router semantics that already live in
`speech.js`. It effectively turns `browser-webgpu-host` into a native
port of wasm-cm-runtime for this one use case. Worth doing — it's
what "the same wasm runs in a browser and on a server" means for
wasm-cm's shape — but out of the M18.9 budget.

## Recommendation

M18.9's charter — "same wasm, different host, identical output" — is a
worthy gate but needs re-scoping around what "same wasm" means. The
composed cognition artifacts today are wasm-cm-runtime-shaped, and
"different host" therefore means "a second wasm-cm-runtime
implementation," not "a wasmtime CLI runner."

Concrete next steps in order of preference:

1. **Re-open M18 scope**: fold Path B into a new M18.9.1 with a
   realistic budget (4-6 hours) — add `wasip2_host_primitives.rs` to
   `browser-webgpu-host` and finish the parity gate. This is the
   cleanest outcome and directly serves the M18 charter.
2. **Coordinate with cognition** for Path A: add a `--variant=native`
   compose recipe. Cheaper if cognition has bandwidth, but couples
   the two milestones.
3. **Defer M18.9 to a later milestone** and land M18 as
   "compute-path host implementation + WIT round-trip fixture" without
   the parity gate. The M18.8 real-GPU round-trip already proves the
   40 compute-path methods are wire-correct.

## Follow-on to M18.10 / M18.11

- **M18.10 (perf bench)**: also blocked by this — cannot bench "standalone
  vs Node+JSPI" without a runnable standalone artifact. Reset the
  milestone to depend on M18.9.1 (or M18.9 via Path A).
- **M18.11 (completion doc)**: can proceed independently as a record of
  the compute-path work landed in M18.5-M18.8 plus this M18.9 finding.

## Time invested

~45 min: reproduced failure, disassembled the compose pipeline
(`compose-wasi-nn-smoke.sh` + `wasi_stack.wasm`), cross-referenced
cognition's JS-side primitives router in
`web/src/adopt/speech.js`, confirmed the shape mismatch is
architectural not versional.
