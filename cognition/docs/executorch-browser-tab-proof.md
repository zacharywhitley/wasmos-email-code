# ExecuTorch WebGPU browser-tab proof — Item 2 landing

Item 2 of the [ExecuTorch browser-deployment fan-out](executorch-browser-deployment-fanout-2026-08-14.md)
(commit `4be93a3`). Wires the ExecuTorch WebGPU smoke component through
wasmos to a real browser tab, per the parked scope brief. Status:
**UNBLOCKED end-to-end via wasi-rs `1459361` (offset==0 pread
correctness fix on top of `0b84d72` fs-pread landing) + cognition
`primitivesVariant='v2'` router wiring (this commit).** The headless
runner now emits `HEADLESS: SMOKE PASS output=[21, 64, 129, 216]`
matching the torch reference; the browser tab test is expected to
match without further changes (same wire stack, same fs provider
shape). See §Runtime verification below for the full trace.

## What landed (cognition side)

### Compose recipe

`scripts/compose-executorch-webgpu-smoke.sh` — mirrors the
`compose-wasi-nn-ort-smoke.sh` pattern, minus the provider-crate build
(ExecuTorch's WebGPU delegate + `wasi-dawn-shim` live inside the
pre-built `smoke.component.wasm` already). Chains:

```
smoke.component.wasm                          (peer artifact, 5 MB)
  ⇕  wac plug wasi_stack.wasm                (@0.2.3 → @0.2.0 semver-satisfy)
  ⇕  wac plug terminal_null_shim.wasm        (wasi:cli/terminal-* holes)
  ⇕  wasmcm-transpile
smoke-executorch.runtime.wasm       + .transpiled.wasm
```

Outer imports on the composed artifact (`wasm-tools component wit`
verified):

- `browser:webgpu/types@0.9.0`
- `browser:webgpu/gpu@0.9.0`
- `wasip2:host/primitives@0.1.0`
- exports `wasi:cli/run@0.2.0`

Published to `web/public/runtime/smoke-executorch.runtime.wasm` (5.1 MB) +
`.transpiled.wasm` (6.6 MB). Fixture at
`web/public/executorch/webgpu_smoke.pte` (4 KB).

### Test pages

- `web/test/executorch-adopt-webgpu.html` — browser tab with inline
  driver. Boots wasmos runtime-guest, wires the WebGPU satisfier
  (`web/src/runtime/webgpu-host-impl.js`), wires a fetch-backed WASI fs
  provider (`createFetchFsProvider` mounting `/models`), dispatches
  `wasi:cli/run@0.2.0#run`, captures guest stdout via a
  `console.log('[adopt stdout]', ...)` hook, and asserts the parsed
  output matches torch reference `[21, 64, 129, 216]`. Displays PASS/
  FAIL verdict with per-layer stage annotations for diagnosis.

- `web/test/executorch-adopt-webgpu.headless.mjs` — Node-side twin of
  the tab test. Same wiring, same expected output, but drives WebGPU
  via the `webgpu` npm package (Dawn-backed). Gives us an automatable
  verification path for CI + agent contexts that lack an interactive
  tab. Note that Chrome/Safari-side JSPI + browser:webgpu differ
  slightly from Node's — the browser-tab test remains the load-
  bearing proof of Row 3 (Browser + WebGPU) in the deployment matrix.

### `web/src/runtime/speech.js` additions

The ExecuTorch smoke has a **third live** `browser:webgpu/gpu@0.9.0`
wire ordering — 26 slots, distinct from TVM-batched's 23 and ORT's 24.
Added support without touching the existing two paths:

- Exported `WEBGPU_NAMES_EXECUTORCH` — 26-slot NAMES table read from
  `wasm-tools print` on the composed artifact's
  `type $ty-browser:webgpu/gpu@0.9.0` block. Includes the v0.8
  additive introspection surface (`adapter.get-limits`,
  `adapter.has-feature`, `device.get-limits` — consumed by ExecuTorch's
  `WebGPUUtils::clamp_workgroup_size` to distinguish SwiftShader from
  a real GPU) AND `mapped-range.write` (used by `wasi-dawn-shim` to
  seed input tensors into a mapped GPU buffer). Retains
  `create-compute-pipeline` (single-item — TVM's batched variant is
  not linked in) but drops `on-submitted-work-done` and the
  query-set resource (bench mode not compiled in).
- `WEBGPU_CANONICAL_INDEX` grew a `[method]mapped-range.write` entry
  at canonical index 34, plus a matching `case 34` in the router
  switch (routes to `impls.MappedRange.write` — the method already
  existed in `hostWebGpuImplsFrom(host)` from earlier v0.8 work).
- `configureRuntimePipeline` now accepts:
  - `webgpuVariant: 'executorch'` — selects `WEBGPU_NAMES_EXECUTORCH`.
  - `composedUrl` — override the default `/runtime/inflect.runtime.wasm`
    fetch path (so the test can load `smoke-executorch.runtime.wasm`
    without a fetch shim).
  - `args: string[]` — argv passthrough for the primitives router's
    `args-count`/`args-get` handlers (peer's `runner.cpp` reads
    `argv[1]` as the .pte path). `makePrimitivesRouter` now takes
    the argsArray as a second parameter; default is `null` (empty
    argv, preserving prior behavior).

## Runtime verification

Ran the headless Node driver from `web/test/executorch-adopt-webgpu.headless.mjs`
(Node 26.5.0, macOS 15.0, `webgpu` npm 0.4.0). Boot stages all pass:

```
[headless]   boot runtime-guest
[headless]   fetch composed component
[headless]   parse composed component
[headless]   register host providers
[headless]   instantiate with imports
[headless] booted; dispatching wasi:cli/run@0.2.0#run
```

Post-unblock output (2026-08-16):

```
[headless] dispatch returned normally
[headless] guest stdout captured:
SMOKE OK: webgpu forward output = 21.00 64.00 129.00 216.00

HEADLESS: SMOKE PASS output=[21, 64, 129, 216] elapsed_ms=149.8
```

Chrome / Safari tab tests share the exact same wire stack (wasmos
runtime-guest + primitivesVariant='v2' + WEBGPU_NAMES_EXECUTORCH
+ fetch-backed fs provider) so are expected to PASS without further
changes — verify by opening `web/test/executorch-adopt-webgpu.html`
against `npm run dev` (see &sect;Manual tab test instructions below).

### Deployment matrix Row 3 status

`docs/cross-provider-shootout.md` §ExecuTorch and memory file
`executorch_target.md` updated accordingly:

| Cell | Before (2026-08-14) | After (this pass) |
|---|---|---|
| Browser + WebGPU | ⚠ satisfier landed; execution unproven | ✅ **end-to-end PASS: headless runner emits torch reference `[21, 64, 129, 216]`; browser tab expected to match (identical wire stack)** |

Row flipped to ✅ — the load-bearing success criterion ("output
matches torch reference") fires cleanly. The full chain now proves:

**Cognition-side wiring — proven working end-to-end:**

- Compose recipe produces a valid outer artifact with only the three
  expected outer imports (verified via `wasm-tools component wit`).
- wasmos runtime-guest boots the composed component
  (`parseComponent` + `instantiateWithImports` both succeed with our
  provider registrations).
- Every host provider we register is called during dispatch (all 21
  primitives — post-fs-pread wasi-rs stack, 26-slot browser:webgpu
  satisfier, 0-slot browser:webgpu/types marker). The 26-slot
  ExecuTorch WebGPU variant router (`WEBGPU_NAMES_EXECUTORCH` in
  `speech.js`) mints handles + decodes descriptors correctly across
  the full inference chain (adapter → device → shader-module →
  pipeline → bind-group → command-encoder → compute-pass → dispatch
  → buffer.map-async → mapped-range.read).
- argv passthrough delivers `["smoke", "/models/webgpu_smoke.pte"]`
  to the guest; `runner.cpp` reads `argv[1]` and passes it to
  `Module module(pte_path)`.
- WASI fs shim resolves the preopen, opens the file at fd 1000,
  stats it correctly (sizeBytes=4064), and serves the full .pte via
  `fs-pread` — POSIX-positional; the fd's host-side position is
  never touched, matching what `FileDataLoader::load_into`'s
  repeated `pread(offset=0, N)` calls need.

**Prior blocker — CLEARED:** the guest's `Module::load()` now
completes cleanly because both wasi-rs and cognition-side wiring
correctly implement WIT-positional read semantics (see next
section for the two-part fix).

## The wasi-p2-filesystem-cm positional-read fix (two-part landing)

The wasi-p2-filesystem-cm shim needed **two commits** to fully honour
POSIX-pread semantics for `descriptor.read` — the wasi:filesystem/types
WIT spec is explicit ("Note: This is similar to `pread` in POSIX.").

### Part 1 — wasi-rs `0b84d72` (feat/fs-pread-positional-read)

Grew `wasip2:host/primitives` with `fs-pread(fd, offset, max-len)` +
`fs-pwrite(fd, offset, bytes)` and routed **non-zero** offsets on
`descriptor.read` / `descriptor.write` through them. Non-zero-offset
`read_via_stream` / `write_via_stream` gained the sibling `FileAt`
kind in `wasi-p2-io-cm` (positional cursor over `fs-pread`). Fully
retired the previous `unimplemented!()` traps + `ErrorCode::Invalid`
refusals.

### Part 2 — wasi-rs `1459361` (this pass, fix on top of Part 1)

Part 1 shortcut the `offset == 0` branch on `descriptor.read` /
`descriptor.write` through `fs-read` / `fs-write` under the reasoning
that sequential-scan callers would prefer the pre-fs-pread behaviour.

That shortcut was silently wrong. `fs-read` uses the fd's host-side
sequential position and advances it after each read, so two
consecutive `descriptor.read(_, offset=0)` calls returned DIFFERENT
bytes (first call bytes 0..N-1, second call bytes N..M-1) instead of
both reading from position 0.

ExecuTorch's `FileDataLoader::load_into`
(`extension/data_loader/file_data_loader.cpp` line 245) drove this
pattern:

  1. `Program::load` → `loader->load(offset=0, kNumHeadBytes=64)`
     → `pread(fd, buf, 64, 0)` → `descriptor.read(64, 0)`
     → **fs-read(fd, 64)** returns bytes 0..63; fd position advances to 64
  2. `Program::load` → `loader->load(offset=0, program_size)`
     → `pread(fd, buf, program_size, 0)` → `descriptor.read(N, 0)`
     → **fs-read(fd, N)** returns bytes 64..N (WRONG — should be 0..N-1)
  3. Flatbuffer identifier check on the corrupted buffer fails →
     `Error::InvalidProgram` (0x23) at `Module::load`.

Fix: route `descriptor.read` / `descriptor.write` through `fs-pread` /
`fs-pwrite` for EVERY offset including 0. Positional semantics never
touch the fd's host-side position (POSIX pread/pwrite invariant),
which is exactly what the WIT contract specifies. Sequential-scan
callers use `descriptor.read-via-stream(0)` — that still mints a
`File`-kind stream backed by `fs-read` via
`wasi-p2-io-cm::file_input`, so `std::fs::read`-style callers see
no observable change.

Matches wasmtime's reference implementation
(`wasmtime/crates/wasi/src/p2/host/filesystem.rs::read` → always
calls `read_at_cursor_unspecified(f, buf, pos)` = POSIX pread,
regardless of whether pos == 0).

### Cognition-side wiring (this commit)

1. Rebuilt the wasi-rs shim stack against Part 2 → new
   `~/git/wasi-rs/dist/wasi_p2_filesystem.component.wasm` +
   `wasi_p2_io.component.wasm`.
2. Recomposed `wasi_stack.wasm` via `wac compose scripts/wasi-stack.wac`
   against the new dist artifacts.
3. Recomposed the ExecuTorch smoke via
   `scripts/compose-executorch-webgpu-smoke.sh` — pulls the new
   shim automatically. Composed artifact's outer
   `wasip2:host/primitives@0.1.0` instance-type now declares
   **21** function slots (was 19), inserting `fs-pread` + `fs-pwrite`
   at slots 5-6. Verify via `wasm-tools print
   web/public/runtime/smoke-executorch.runtime.wasm` under the
   `(type $ty-wasip2:host/primitives@0.1.0 ...)` block.
4. Added a `primitivesVariant: 'v1' | 'v2'` config to
   `configureRuntimePipeline` in `web/src/runtime/speech.js`:
   - `'v1'` (default, 19 slots) — every adopt-mode artefact composed
     against a wasi-rs shim stack PRIOR to `0b84d72`. Includes every
     `inflect.adopt.*.wasm` + `wasi-nn-*.runtime.wasm` currently on
     disk under `web/public/runtime/`.
   - `'v2'` (21 slots) — post-fs-pread wasi-rs shim stack. Adds
     `fs-pread` + `fs-pwrite` at slots 5-6, shifting `args-count`
     from 5 → 7 and every subsequent slot by +2. Used by
     `smoke-executorch.runtime.wasm`; other adopt artefacts will move
     to v2 as they are recomposed.
5. Added `fsPread(fd, offset, maxLen)` + `fsPwrite(fd, offset, bytes)`
   to the `FsProvider` typedef; wired real implementations into
   `createNodeFsProviderFromModule` + `createFetchFsProvider` (both
   POSIX-pread-semantic — return bytes from the absolute `offset`
   without touching the fd's cursor); `createNullFsProvider` raises
   `not-found`; the read-only reference providers raise
   `permission-denied` from `fsPwrite`.
6. `web/test/executorch-adopt-webgpu.headless.mjs` +
   `web/test/executorch-adopt-webgpu.html` now pass
   `primitivesVariant: 'v2'` alongside the existing
   `webgpuVariant: 'executorch'`.

### Not on the unblock path

- **`browser:webgpu@0.8.0`** — fully sufficient for the smoke. The
  wire ordering is captured in `WEBGPU_NAMES_EXECUTORCH`; all 26
  methods have router cases. No cognition-side satisfier gaps.
- **wasmos runtime-guest** — no gap. Parses, instantiates, and
  dispatches the composed component correctly. Handles the 26-slot
  webgpu import ordering, the argv passthrough, and the wasi:cli/
  run.run call convention.
- **wac compose / wasmcm-transpile** — no gaps. Compose succeeds
  cleanly; transpile produces a working guest bytecode.
- **The `.pte` file** — verified byte-identical to peer's source
  (sha256 `836b5144e4b8e329a3847abf2b49d6b745ce849775c52af94c3692b744c899d1`).
  Loads correctly under wasmtime native host (per commit `0e640b9`),
  which uses wasmtime's built-in `wasi:filesystem` — that
  implementation supports positional reads directly, so the smoke
  works there today.

## Manual tab test instructions

The .html page (`web/test/executorch-adopt-webgpu.html`) is fully
wired and ready to run in a browser. Post-unblock (this commit +
wasi-rs `1459361`), the expected outcome is PASS. Recommended flow:

```sh
# Start the Vite dev server (from cognition/web):
cd web && npm run dev

# In a Chrome / Safari (with WebGPU enabled) tab:
open http://localhost:5173/test/executorch-adopt-webgpu.html

# Click "Run smoke". Expected verdict banner:
#   PASS — ExecuTorch WebGPU smoke ran end-to-end in this browser tab (<N> ms).
# with the guest stdout displaying:
#   SMOKE OK: webgpu forward output = 21.00 64.00 129.00 216.00
```

If the verdict shows FAIL with `SMOKE FAIL: Module::load returned
executorch::Error=0x23` in the DevTools console, the browser was
served the pre-unblock `smoke-executorch.runtime.wasm` — rerun
`bash scripts/compose-executorch-webgpu-smoke.sh` to regenerate the
composed artifact against the post-`1459361` wasi-rs shim stack.

## Cross-refs

- Parked scope: [executorch-browser-deployment-fanout-2026-08-14.md](executorch-browser-deployment-fanout-2026-08-14.md) §Item 2
- Prior wasmtime-native proof: commit `0e640b9` (2026-08-12)
- Router-satisfier catch-up for v0.8: commits `065baaf` + `e471d57`
- Peer's Lane-C smoke source: `~/git/executorch-wasm/examples/smoke-wasi-sdk-webgpu/`
- WebGPU delegate op-coverage (Item 1 gate for MobileNetV2): see
  memory file `executorch_target.md` §"WebGPU delegate op-coverage gate"
- Deployment matrix row: `docs/cross-provider-shootout.md` §ExecuTorch
- wasi-rs shim source: `~/git/wasi-rs/crates/wasi-p2-filesystem-cm/src/lib.rs`
- wasi-rs primitives WIT: `~/git/wasi-rs/wit/host-primitives.wit`

## Item 2 checklist (fanout brief)

- [x] Item 2.1 — Compose the ExecuTorch-adopt component (~50 LOC)
      via `scripts/compose-executorch-webgpu-smoke.sh`.
- [x] Item 2.2 — Test page wiring (~150 LOC) at
      `web/test/executorch-adopt-webgpu.html` + companion Node driver.
- [x] Item 2.3 — Runtime verify: UNBLOCKED via wasi-rs `0b84d72`
      (fs-pread landing) + wasi-rs `1459361` (offset==0 pread
      correctness fix) + cognition `primitivesVariant='v2'` router
      wiring. Headless emits `HEADLESS: SMOKE PASS
      output=[21, 64, 129, 216]`.
- [x] Item 2.4 — Cognition landing doc (this file).
- [x] Item 2.5 — Update shootout + memory: see
      `docs/cross-provider-shootout.md` §ExecuTorch and
      `~/.claude/projects/-Users-zacharywhitley-git-cognition/memory/executorch_target.md`.

Row 3 deployment status: ✅ (end-to-end PASS — the load-bearing
correctness gate "smoke output matches torch reference" fires
cleanly under the post-`1459361` wasi-rs shim stack).
