# Phase 5.6b Findings — Cognition adopt/provision consumer surfaces

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](../ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Companion to 5.6a (WIT surface) and 5.6c (wasmos ADR/impl integration).
This doc catalogues the downstream consumers of composed .wasm artifacts
in `~/git/cognition/` and characterises the seams that an
artifact-service story would need to slide behind.

Executed as READ-ONLY research. Nothing modified.

---

## 1. Composed artifact consumers (provision lane)

Two structural shapes are in production today. Every consumer loads
artifact bytes via **`Component::from_file`** on a **fs path** passed as
a CLI arg — there is no in-tree fetch/HTTP path and there is no
"artifact by name" resolver on the host side. Every embedder builds a
fresh `wasmtime::Engine` + `Linker` per process; the composed wasm bytes
never cross a WIT.

### 1a. Raw-wasmtime wasmos-hosts (four crates, wasmtime 47)

Each is a small binary + lib pair with a `--component <PATH>` CLI flag
and semantic-specific request/result types.

| Crate | Entry | Load call | Default path |
|---|---|---|---|
| `crates/inflect-component-wasmos-host` | `src/lib.rs:111,146,181` | `Component::from_file` | `target/wasm32-wasip1/release/inflect.composed{,.tvm}.wasm` (or `inflect.partial.wasm` under `--partial`) — `src/main.rs:69-84` |
| `crates/detect-component-wasmos-host` | `src/lib.rs:68` | `Component::from_file` | passed explicitly via `--component` (`src/main.rs:26`) |
| `crates/embed-component-wasmos-host` | `src/lib.rs:54` | `Component::from_file` | passed explicitly |
| `crates/embed-e5-component-wasmos-host` | `src/lib.rs:69` | `Component::from_file` | passed explicitly |

These are wasmtime-only embedders that ship `add_to_linker_composed(...)` for `host:onnx-runtime@0.1.0` (and `add_to_linker_composed_tvm` for `host:tvm-runtime@0.1.0`) from `wasmos-host-primitives-w47` — they do **not** actually link `wasmos_runtime`. They are the "provision" side but not the "wasmos-linked" side.

The Inflect host also carries `inspect.rs:76` (`fs::read` on the artifact for `wasmos-provider-manifest` custom-section parse) — the only current consumer of that section on the wasmos-host side. See `crates/inflect-component-wasmos-host/src/inspect.rs:63-90`.

### 1b. Wasmos-runtime-linked embedders (three crates, wasmtime 47 via `wasmos-runtime`)

Path A of `docs/wasmos-integration-plan.md` §4. Each links `wasmos-runtime = { path = "../../../wasmos" }` and calls `wasmos_runtime::add_all_to_linker` on top of the local `host:onnx-runtime` add. Composed-artifact source is still the local FS.

| Crate | Entry | Manifest smoke |
|---|---|---|
| `crates/detect-component-wasmos-linked` | `src/lib.rs:86` (`Component::from_file`) | `parse_provider_manifest` calls `wasmos_runtime::boot::parse_manifest_from_wasm` — `src/lib.rs:251-264`, invoked from `src/main.rs:70-77` |
| `crates/embed-component-wasmos-linked` | `src/lib.rs` sibling | manifest smoke like detect (`src/main.rs:71`) |
| `crates/embed-e5-component-wasmos-linked` | `src/lib.rs:69` | `src/lib.rs:210` |

None of these three routes through `resolve_from_wasms` at runtime — the manifest parse is a smoke-only bookkeeping print. The Inflect equivalent (`inflect-component-wasmos-linked`) is present as a directory but was not opened in this pass; it is the same shape.

### 1c. Native-host embedders for wasi-nn smoke targets (executorch, litert)

Two independent wasmtime-47 CLI binaries load composed wasi:nn wasm artifacts, satisfy `host:executorch-runtime`/`host:litert-runtime` natively, and forward everything else through `wasmtime_wasi::p2::add_to_linker_sync` (preopen dirs supplied by the operator).

| Crate | Load call | Notes |
|---|---|---|
| `crates/executorch-native-host` | `src/native.rs:203` | Owns `SessionCache` + `SharedTvmHost`; `Cargo.toml:69,85` comments explain the wasmtime code-cache path for `Component::from_file` deserialize. Also wires `host:graph-loader/loader@0.1.0` (`src/native.rs:28`) for the tiered path. |
| `crates/litert-native-host` | `src/main.rs:156` | Simpler — no session cache, no graph-loader; single-table `HostState`. Env var `LITERT_NATIVE_HOST_CACHE_DIR` mirrors executorch. |

Both target the standalone-wasm smoke consumers (`crates/wasi-nn-executorch-mobilenet-smoke/src/lib.rs:210,212,256,265`, `crates/wasi-nn-litert-mobilenet-smoke/src/lib.rs:193,195,238,247`), which call **`std::fs::read`** on model/input paths handed to them **inside a wasi preopen**. That is where the "artifact bytes come from" ends today for the litert/executorch smoke path — wasi:filesystem, not a WIT-mediated fetch.

---

## 2. Adopt lane (browser side)

The adopt lane is **entirely browser JS**, not Rust — there is no `crates/adopt-*` directory (confirmed by `ls ~/git/cognition/crates | grep adopt`). All adopt logic lives under `~/git/cognition/web/src/runtime/`.

### 2a. How the browser gets the composed artifact bytes

Each service module pins a **static URL** and issues a raw `fetch()`:

- `web/src/runtime/speech.js:61-62` — `RUNTIME_GUEST_URL = '/runtime/wasmcm_runtime_guest.wasm'`, `COMPOSED_URL = '/runtime/inflect.runtime.wasm'`. Fetched at `speech.js:1865` (`const compResp = await fetch(composedUrl)`), then handed to `driver.parseComponent(compBytes)` at `speech.js:1872`.
- `web/src/runtime/embed.js:17` — `COMPOSED_URL = '/runtime/embed.runtime.wasm'`, wrapped by `createEmbedRuntimeFactory` in `embed-common.js:388` (`fetchBytes(composedUrl)` → `parseComponent` at line 391).
- `web/src/runtime/embed-e5.js:13` — `COMPOSED_URL = '/runtime/embed-e5.runtime.wasm'`.
- `web/src/runtime/gliner-common.js:322,399,405` — same shape.
- `web/src/runtime/opencv.js:76,107,111` — same shape.

The runtime driver (`bootRuntimeGuestFromUrl(...)`) is imported from `@tegmentum/wasmos-browser` (npm dep `file:../../wit-js-bindgen/examples/wasmos-browser` per `web/package.json:24`). That package fetches `wasmcm_runtime_guest.wasm` for us; the composed component bytes are always fetched **separately by application code** and passed in.

### 2b. Model bytes

Two providers in `web/src/runtime/wasi-fs-impl.js`:

- **Node lane** — `createNodeFsProviderFromModule` (`:170`) reads via `node:fs` from preopened HOST paths; `fsOpen` slurps the whole file into an in-memory Uint8Array (`:129-131` explains the design).
- **Browser lane** — `createFetchFsProvider` (`:395`) **prefetches every listed file** at construction time via `fetch(baseUrl + '/' + name)` (`:412`) into a per-mount Uint8Array cache, then serves `fsOpen`/`fsRead` synchronously from the cache. Consumers (e.g. `speech.js::warmupOrtSessions`) call `listOnnxModels()` to enumerate `.onnx` files across every mount.

So today's adopt lane is a **URL-prefixed prefetch cache masquerading as a wasi:filesystem preopen**. Model bytes and composed-wasm bytes travel the same physical mechanism (`fetch`) but through two different code paths — the composed wasm goes through wasmos-browser's `parseComponent`, and the model bytes go through the fs-router's `fsRead`.

### 2c. Bundled adopt artifacts

`web/public/runtime/` ships 40+ composed .wasm files, transpiled `.mjs` sibling files, JSON reference embeddings, and the runtime-guest wasm. Includes `inflect.adopt*.wasm`, `smoke-executorch.adopt*.wasm`, `wasi-nn-ort-smoke.adopt*.wasm`, `wasi-nn-smoke-{full,hybrid}.adopt*.wasm`. The build orchestration lives in `web/scripts/build-*-adopt.mjs` and `web/scripts/copy-runtime-assets.mjs`.

---

## 3. Composed / partial artifact inventory

### 3a. In `scripts/compose.sh`

Produced by `wac plug`; every consumer above points at one of these under `target/wasm32-wasip1/release/`.

| Artifact | Non-WASI imports (post-composition) |
|---|---|
| `inflect.composed.wasm` | `host:onnx-runtime/runtime@0.1.0` |
| `inflect.partial.wasm` | `tegmentum:ai/inference` |
| `inflect.composed.tvm.wasm` | `host:tvm-runtime/runtime@0.1.0` |
| `detect.composed.wasm` | `host:onnx-runtime/runtime@0.1.0` |
| `embed.composed.wasm` | `host:onnx-runtime/runtime@0.1.0` |
| `embed-e5.composed.wasm` | `host:onnx-runtime/runtime@0.1.0` |

The four-row table in `docs/wasmos-integration-plan.md` §2 remains accurate; embed/embed-e5 composed shapes were not in that original table but follow the same `host:onnx-runtime` pattern.

### 3b. In `scripts/compose-wasi-nn-*.sh` (wasi:nn lane)

- `wasi-nn-litert-composed.wasm` and `wasi-nn-litert-static-composed.wasm` — CPU and static XNNPACK variants (`scripts/compose-wasi-nn-litert-cpu.sh:103`, `compose-wasi-nn-litert-static-cpu.sh:140`). The static variants have **no** `host:litert-runtime` import — the runtime is statically linked in via `litert-runtime-component`.
- `wasi-nn-litert-static-xnnpack-composed.wasm` — `compose-wasi-nn-litert-static-xnnpack.sh:113`.
- `inflect.composed.wasi-nn-executorch-native.wasm` — `compose-wasi-nn-executorch-cpu.sh:80`. Retains `host:executorch-runtime` for the native-host to satisfy.
- `inflect.composed.wasi-nn-executorch-tiered.wasm` — `bench-wasi-nn-executorch-tiered.sh:85`.

### 3c. In `scripts/compose-runtime.sh` (adopt lane, wasi-rs shim stack plugged)

- `inflect.runtime.wasm` — `compose-runtime.sh:428`
- `inflect.adopt.tvm-wasm.wasm`, `inflect.adopt.tvm-webgpu.wasm`, `inflect.adopt.tvm-webgpu-full.wasm` — `compose-runtime.sh:424,420,416`
- `inflect.adopt.wasi-nn-ort-webgpu.wasm`, `inflect.adopt.wasi-nn-tvm-webgpu{,-full}.wasm` — `compose-runtime.sh:404-412`
- `inflect.native.wasi-nn-ort-mobilenet.wasm` (no wasi-shim, no transpile) — the wasi-nn-ort-mobilenet-smoke branch at `compose-runtime.sh:97`.

Every adopt-lane artifact still declares `wasip2:host/primitives@0.1.0` (19 slots v1 / 21 slots v2 — see `speech.js:91-107` for the enumerated wire order), plus `host:onnx-runtime` and `browser:webgpu/gpu@0.9.0` where applicable.

### 3d. In `.github/workflows/ci.yml`

- `ci.yml:305-311` — post-compose verification names `inflect.composed.wasm`, `inflect.partial.wasm`, `inflect.composed.tvm.wasm`, `detect.composed.wasm`, `embed.composed.wasm`, `embed-e5.composed.wasm`.
- `ci.yml:663-668` — the new `build-litert-wasm` job composes `wasi-nn-litert-static-{cpu,xnnpack}` variants after building the litert cargo-components. Standalone job (not folded into `build-wasm`) so a wasi-sdk-side blocker doesn't cascade.

The `build-litert-wasm` job is the pattern any future artifact-service story would need to inherit: two-stage (archives → components → compose), with the composed .wasm treated as a verifiable deliverable.

---

## 4. What would break if artifact-load became async / WIT-mediated

### 4a. `wasmos_runtime::boot` manifest-parse contract

`wasmos_runtime::boot::parse_manifest_from_wasm(bytes)` (called from `detect-component-wasmos-linked/src/lib.rs:262-264` and siblings) takes **`&[u8]`** — plain slice. A WIT-mediated load would either:
- fetch bytes into memory host-side first (compatible, but pointless indirection); or
- expose a streaming/handle-based parse (breaking — requires a `wasmparser`-shaped API on the `wasmos_runtime` side).

### 4b. `wac plug` is entirely build-time

`scripts/compose.sh:154-211` and `scripts/compose-runtime.sh` compose artifacts once during CI/dev-time. Nothing at runtime composes. An artifact-service that shipped **partial** components and asked the host to plug them at load time would be a substantially new mechanism — see `docs/wasmos-integration-plan.md` §5 Q3 (registry). Today the only "artifact-service"-shaped surface the codebase acknowledges is the provider manifest's optional `host:artifact-fetch?` requires-slot (`crates/inference-provider-{tvm,executorch,executorch-tiered}/provider-manifest.json`, e.g. `inference-provider-tvm/provider-manifest.json:8`).

### 4c. `cargo-component` target-world declarations

Every component crate pins `world = "<...>"` under `[package.metadata.component.target]` (see `crates/detect-component/Cargo.toml:36-38`). Extending WIT with new artifact-service imports means every consuming world grows a new declared import — cargo-component's wit-parser type-checks the whole tree, so every crate's `[package.metadata.component.target.dependencies]` (e.g. `detect-component/Cargo.toml:44-69`) needs the new package entry regardless of whether it uses it. See the comment at `Cargo.toml:53-56` — that discipline is called out explicitly.

### 4d. `wit/world.wit` worlds

Every `world *-composed` currently declares its exact single non-wasi import (`inflect-composed:248`, `detect-composed:350`, `embedder-composed:414`, `gliner-ner-composed:519`). Adding a `host:artifact-fetch` or `wasmos:host/artifact-service` import moves them from "one Layer-1 primitive + wasi" to "two primitives + wasi" — a real WIT surface change. The optional-in-manifest side (`host:artifact-fetch?` in `inference-provider-executorch/Cargo.toml:82`) is a manifest hint, **not** an actual `import`.

### 4e. `Component::from_file` sync vs async

Every non-wasmos-linked embedder uses **sync** wasmtime (`inflect-component-wasmos-host`, `detect-component-wasmos-host`, `executorch-native-host`, `litert-native-host`). The wasmos-linked embedders already use async (see `detect-component-wasmos-linked/src/lib.rs:102` — `block_on` around `instantiate_async`). An async WIT-mediated artifact-load call would force the sync consumers off `add_to_linker_sync` (used at `litert-native-host/src/main.rs:166` and `executorch-native-host/src/native.rs:211`), which is a non-trivial edit but bounded.

### 4f. Provider crate `load(name)` stubs

`crates/inference-provider-executorch/src/lib.rs:359-371` returns `model-not-found` today with an explicit comment: "v0.1 has no name resolver — the wasmos artifact-service integration that will turn a registry name into `.pte` bytes lands in v0.2". Same shape in `-tvm` and `-executorch-tiered`. These are the natural first callers of any artifact-service surface — the manifest already declares `host:artifact-fetch?` optionally.

---

## 5. Current litert lane wiring (post-5.5 fold)

- Compose scripts: `scripts/compose-wasi-nn-litert-cpu.sh`, `compose-wasi-nn-litert-static-cpu.sh` (`:140`), `compose-wasi-nn-litert-static-xnnpack.sh` (`:113`). Static variants **fuse** `litert-runtime-component` in-wasm (step1 = satisfier + runtime plug; step2 = smoke + step1). Runtime becomes wasi:*-only after step1 — see `compose-wasi-nn-litert-static-cpu.sh:132-136` sanity check.
- Consumers: `crates/litert-native-host/src/main.rs:156` (`Component::from_file` on the composed wasm; `--dir HOST[:GUEST]` supplies model preopens). Model bytes flow through wasi:filesystem into the smoke wasm's `std::fs::read` (`crates/wasi-nn-litert-mobilenet-smoke/src/lib.rs:193,195`).
- CI: `.github/workflows/ci.yml:503-668` — dedicated `build-litert-wasm` job (see 3d above). Bench harnesses: `scripts/bench-wasi-nn-litert-{static-,}cpu{,-aot}.sh`.

## Executorch lane (parallel)

- Compose: `scripts/compose-wasi-nn-executorch-cpu.sh` → `inflect.composed.wasi-nn-executorch-native.wasm`, `compose-wasi-nn-executorch-tiered.sh` → `inflect.composed.wasi-nn-executorch-tiered.wasm`.
- Consumers: `crates/executorch-native-host` (with tiered graph-loader wiring at `src/native.rs:28,247+`). Same fs-preopen-into-smoke shape.
- Bench: `scripts/bench-wasi-nn-executorch-{cpu,tiered,adopt,webgpu}.sh`.

## ORT lane

- Compose: rolled into `scripts/compose.sh` (produces `inflect.composed.wasm`, `detect.composed.wasm`, `embed*.composed.wasm`). Adopt variants under `compose-runtime.sh`.
- Consumers: `crates/inflect-component-wasmos-host` (`--partial` or default composed), `-detect-*`, `-embed-*`, `-embed-e5-*`, all the `-wasmos-linked` siblings.

## TVM lane

- Compose: same `scripts/compose.sh` block (feature-gated in the Inflect wasmos-host via `#[cfg(feature = "provider-tvm")]` — see `inflect-component-wasmos-host/src/main.rs:74-77`, `lib.rs:178-211`), plus `scripts/bench-tvm-*` and adopt-side `compose-runtime.sh --provider=tvm-*`.

---

## 6. Docs adjacency for a Phase 5.6 landing

- `docs/wasmos-integration-plan.md` — the canonical existing frame; its §3 recommended Path A, §5 open question Q3 (registry) is exactly the artifact-service story. This is where 5.6 should either extend or be sibling-linked.
- `docs/milestone-N-plan.md` / `milestone-N-completion.md` — the historical shape (M4 through M18); every milestone has plan + completion paired docs at repo root under `docs/`.
- `docs/wasmcm-interpreter-replacement-option-e-*.md` series — the interpreter-replacement work (Option E) uses a lettered-suffix scheme (`phase1`, `phase2a` through `phase2l11-landing`, `phase3`). Precedent for a Phase-5.6-styled multi-part landing.
- `docs/litert-wasm-phases/` — **subdir precedent**. Contains `PHASE_5_5A_FINDINGS.md` through `PHASE_5_5C_FINDINGS.md` and their predecessors, folded from the peer litert-wasm repo (see `README.md`). This is the exact fan-out shape 5.6a/b/c should follow — a dedicated subdirectory with a `README.md` index.
- `docs/host-{onnx,tvm,executorch}-runtime-plan.md` — Layer-1 primitive design docs; a `host:artifact-fetch` promotion doc would be a peer.
- `docs/model-manifest-schema.md` — precedent for a "here is the schema of a wasm-native metadata artifact" doc; would inform any WIT-mediated artifact-manifest work.
- `crates/inflect-component-wasmos-host/src/inspect.rs` — the only current in-code precedent for reading `wasmos-provider-manifest` client-side; a Phase 5.6 story might either extend this or supersede it.

---

## 7. Key seams the 5.6 landing must respect

1. **Consumer-side load call is always `Component::from_file`** with a CLI-provided path. Threading a WIT-mediated fetch behind this means either (a) making the CLI arg optional and falling back to a resolver, or (b) inserting a new binary that pre-fetches bytes and hands the path to the existing binaries. Latter is byte-transparent.
2. **`wac plug` is build-time only**; no runtime composition path exists. Artifact-service story either serves composed artifacts (matches current shape) or introduces runtime plug (large new surface — Path B in `wasmos-integration-plan.md` §3).
3. **`host:artifact-fetch?` manifest slot is already reserved** — three provider crates declare it optionally (`inference-provider-{tvm,executorch,executorch-tiered}/provider-manifest.json` + `Cargo.toml`), and comments across `inference-provider-executorch/src/lib.rs:346,362,369,453,461` explicitly name "wasmos artifact-service integration in v0.2" as the plan.
4. **Browser adopt lane already `fetch()`es everything** — composed wasm and model bytes both. A WIT-mediated artifact-service replaces the two ad-hoc `fetch()` sites (one for composed wasm at `speech.js:1865` and siblings, one for model bytes at `wasi-fs-impl.js:412`) with a single WIT-shaped call — natural fit.
5. **Provider manifests already carry `wasmos-provider-manifest` custom sections** on inference providers (via `#[link_section]` in `crates/inference-provider-tvm/src/lib.rs:68`, `-litert/src/lib.rs:48`, `-executorch/src/lib.rs:66`) and on semantic components (`detect-component/src/lib.rs:29`, `embed-component/src/lib.rs:37`, `embed-e5-component/src/lib.rs:33`, `gliner-component/src/wasm.rs:40`). Bytes are ready for consumption.
