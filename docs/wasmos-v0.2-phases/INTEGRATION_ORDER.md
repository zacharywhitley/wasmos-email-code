# Phase 5.6 Integration Order — Wasmos host:artifact-service@0.2.0

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](../ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Introduce `host:artifact-service@0.2.0` as a Layer-1 primitive in wasmos, then wire cognition's provision and adopt lanes to fetch model/side-input bytes through that WIT rather than through preloaded `BootstrapArtifact` maps or browser `fetch()` calls. The seam lands at the same 0.2.0 lineage wasmos already uses for `wasi:*@0.2` and `browser:webgpu`, satisfied on the wasmos side by the existing `ArtifactSource` trait stack (FsCache / MemoryCache / Composed / HTTP) and registered on the embedder via the ADR-0027 `with_linker_builder(Arc<dyn LinkerBuilder<HostState>>)` hook. Composed `.wasm` component bytes stay outside the surface (still `Component::from_file`); only model and side-input bytes flow through the new WIT — this keeps the fold additive and semver-safe.

---

## Steps

### 1. Land `host:artifact-service@0.2.0` WIT + ADR-0028 in wasmos (upstream PR)

**Where:** `~/git/wasmos/` — needs a real PR against upstream `main`.

**WHAT:**
- New file `~/git/wasmos/wit/deps/host-artifact-service/service.wit` defining `package host:artifact-service@0.2.0` with:
  - `artifact` resource (`manifest()` eager, `read() -> result<list<u8>, artifact-error>` buffered, `open-stream() -> async result<stream<u8>, artifact-error>` streaming — verbatim mirror of `wasmos:runtime/http-streaming.fetch`).
  - Interface-level `lookup(name: string, hint: option<string>) -> result<artifact, artifact-error>` and `list() -> list<artifact-manifest>` (snapshot).
  - `artifact-error` variant: `not-found | integrity | io(string) | resource-exhausted | internal(string)` — arm-for-arm identical to `wasmos:bootstrap-host/artifact-error` so provider guards switch once.
- New file `~/git/wasmos/docs/adr/ADR-0028-artifact-service-interface.md` (verify the next free number against `docs/adr/`; 5.6a notes 0028+ is not reserved). Content: rationale, why not extend `host:artifact-fetch@0.1.0` (mixes admission/runtime — ADR-0004 one-primitive-per-concern), why not `wasmos:bootstrap-host/artifact-source` (bootstrap-only, one-shot, "MUST stay primitive"), why `@0.2.0` (versionally distinguishes runtime surface from admission surface, aligns with the wasmos v0.2 lineage the aspirational `wasmos:host@0.2.0` ADR-0007 snippet named).
- Update ADR-0002 Item 12 stub reference to point at ADR-0028; note ADR-0017 delivery mapping row 3 is now satisfiable.

**WHY:** 5.6c (WIT design), 5.6a (existing surfaces + reserved ADR slot). Blocks every other step because both cognition provider worlds and the wasmos Rust impl import this package.

**DONE:** Upstream wasmos PR opened; `wit-parse wit/deps/host-artifact-service/` clean; ADR-0028 merged to `main`; `git rev-parse HEAD` in `~/git/wasmos/` pinned in the cognition-side notes for Step 3.

---

### 2. Land wasmos-side Rust satisfier for `host:artifact-service@0.2.0` (upstream PR)

**Where:** `~/git/wasmos/` — same PR as Step 1 or immediate follow-on.

**WHAT:**
- New crate `wasmos-artifact-service-host` (or module inside `wasmos-runtime-provider`) that:
  - Exposes `add_to_linker::<T: HostArtifactService>(&mut Linker<T>, get: fn(&mut T) -> &mut Ctx)`.
  - Backs the WIT by adapting the existing `wasmos-artifact-cache::ArtifactSource` trait (FsCache / MemoryCache / Composed / HTTP via `wasmos-artifact-cache-http`). Name→digest lookup routes through `wasmos-artifact-resolver` walking the current `DeploymentManifest`.
  - Wires `open-stream` on top of `ArtifactSource::populate` or a new `stream(digest)` method (additive on the trait).
- Extend `wasmos-runtime-provider` per ADR-0017 §Consequences ("gains an artifact-cache mode alongside its existing engine-selection responsibilities") — additive-only.
- Do **not** change `wasmos:manifest.workload-ref.artifact-name`'s binding to `host:bootstrap.get-artifact`; leave the bootstrap coupling intact (breaking it is beyond ADR-0017 scope).

**WHY:** 5.6a (ArtifactSource trait is the drop-in seam; ADR-0017 promises it; ADR-0027 gives the linker hook). 5.6c (streaming shape mirrors http-streaming.fetch).

**DONE:** `cargo test -p wasmos-artifact-service-host` green upstream; example in `~/git/wasmos/examples/` shows a `HostState` registering the service via `BootstrapOptions::with_linker_builder(...)` and a guest calling `lookup(name).read()` end-to-end.

---

### 3. Mirror WIT into cognition byte-identical

**Where:** `~/git/cognition/` — direct commit, no PR (following LiteRT 5.5 discipline).

**WHAT:**
- Copy `wit/deps/host-artifact-service/service.wit` from the pinned wasmos SHA (Step 1) into `wit-packages/host-artifact-service/wit/service.wit` **and** `wit/deps/host-artifact-service/service.wit`. Both must be byte-identical to the wasmos source (mirror the two-location pattern used by `wit-packages/host-webgpu/` before the recent `browser:webgpu@0.8.0` rename).
- Verify with `diff -q` against the wasmos file at the pinned SHA.
- No `wit/world.wit` changes yet — that happens in Step 4.

**WHY:** 5.6a (extend-don't-fork rule; WIT is a public API), LiteRT 5.5 fold precedent (byte-verify shared pkgs is its own step).

**DONE:** `diff -q ~/git/wasmos/wit/deps/host-artifact-service/service.wit ~/git/cognition/wit/deps/host-artifact-service/service.wit` exit 0; same for `wit-packages/`. Commit under `feat(wit): mirror host:artifact-service@0.2.0 from wasmos <sha>` (conventional commits, no `--no-verify`, author `zachary.whitley@tegmentum.ai`).

---

### 4. Update cognition provider worlds + cargo-component deps

**Where:** `~/git/cognition/wit/world.wit`, `crates/inference-provider-*/Cargo.toml`, `crates/{detect,embed,embed-e5,inflect,phonemizer-provider-piper}-component/Cargo.toml` (the M-marked Cargo.tomls in current git status suggest these are already in-flight).

**WHAT:**
- Add `import host:artifact-service/service@0.2.0;` to the four provider worlds `inference-provider`, `inference-provider-tvm`, `inference-provider-executorch`, `inference-provider-litert` (per 5.6c, wit/world.wit lines 50, 71, 100, 200).
- Add matching entries under `[package.metadata.component.target.dependencies."host:artifact-service"]` in every cargo-component crate that pulls in one of those provider worlds (discipline noted at `crates/detect-component/Cargo.toml:53-56`).
- Composed worlds inherit transitively via `wac plug` — no `world *-composed` edits.

**WHY:** 5.6b (WIT-package-per-crate discipline; wire-ordering brittleness — additive imports only). 5.6c (four-provider surface delta).

**DONE:** `cargo component check -p inference-provider-{tvm,executorch,litert}` green; `wit-parse wit/world.wit` green; no changes to router variant count in `web/src/runtime/*.js` yet (adopt lane wired in Step 8).

---

### 5. Flip provider-manifest.json capability slots

**Where:** `crates/inference-provider-{tvm,executorch,executorch-tiered}/provider-manifest.json` and their `[package.metadata.wasmos-provider-manifest]` mirror in `Cargo.toml`.

**WHAT:**
- Replace `"host:artifact-fetch?"` with `"host:artifact-service?"` (per 5.6c). The `?` optional-requires stays; the slot flips from never-wired-because-digest-only to actually-satisfiable.
- Update the "wasmos artifact-service integration in v0.2" comments in `inference-provider-executorch/src/lib.rs:346,362,369,453,461` to point at the new WIT and delete the stub `unimplemented!()` paths behind those comments (guarded by a new `wasmos-artifact-service` cargo feature so this step is opt-in).

**WHY:** 5.6b (spec'd-but-not-wired seam; explicit comments already point at v0.2 integration).

**DONE:** `jq '.capabilities.requires' provider-manifest.json` shows the new slot; `inflect-component-wasmos-host inspect <composed.wasm>` (the custom-section reader at `inspect.rs:63-90`) reports the new capability name in the parsed manifest.

---

### 6. Wire wasmos-host embedders (inflect + detect) via `with_linker_builder`

**Where:** `crates/inflect-component-wasmos-host/`, `crates/detect-component-wasmos-host/`.

**WHAT:**
- In each host's `main.rs`, register a `LinkerBuilder<HostState>` (ADR-0027) that calls `wasmos_artifact_service_host::add_to_linker(...)` before `wasmos_runtime::add_all_to_linker`. Back it with an `FsCache` rooted at the CLI-selected model directory (piper voice + espeak-ng data for inflect; onnx model for detect).
- Keep `Component::from_file(<--component PATH>)` unchanged — composed `.wasm` bytes do not flow through the new WIT (byte-transparent to `wasmos_runtime::boot::parse_manifest_from_wasm`).
- Preserve the existing `host:onnx-runtime` `add_to_linker` call — additive-only.
- Sync embedders using `add_to_linker_sync` may need to move to the async variant if `open-stream` is exercised; leave sync path for `read()`-only for now.

**WHY:** 5.6a (ADR-0027 is the sole supported linker hook), 5.6b (two wasmos-host crates; `wasmos_runtime::boot::parse_manifest_from_wasm` takes `&[u8]` — do NOT double-buffer; component bytes stay direct).

**DONE:** `cargo run -p inflect-component-wasmos-host -- --component target/wasm-out/inflect.composed.wasm --say "hello world"` produces `.wav` bytes identical to the pre-fold `fs::read` path. `--component target/wasm-out/detect.composed.wasm` on a fixed input image produces the same detection JSON.

---

### 7. Wire native-host embedders (executorch + litert) with the same pattern

**Where:** `crates/executorch-native-host/src/native.rs`, `crates/litert-native-host/src/main.rs`, and the two `wasi-nn-*-mobilenet-smoke` consumers.

**WHAT:**
- Same `LinkerBuilder` registration as Step 6, targeting the executorch tiered `SessionCache` + `SharedTvmHost` + graph-loader wiring and the litert simpler main.
- Replace the `std::fs::read` model-byte load inside `wasi-nn-{executorch,litert}-mobilenet-smoke/src/lib.rs` (lines 210/212 and 193/195 respectively) with `host:artifact-service.lookup("mobilenet-v2").read()` guarded by the `wasmos-artifact-service` feature — keep the fs::read fallback so smoke tests can A/B compare.

**WHY:** 5.6b (two native embedders; smoke-test consumers already have the fs::read seam identified).

**DONE:** Both `cargo test -p wasi-nn-{executorch,litert}-mobilenet-smoke --features wasmos-artifact-service` green; class prediction and top-5 logits byte-identical to `--no-default-features` run.

---

### 8. Adopt-lane satisfier (browser side)

**Where:** `web/src/runtime/*.js` (speech.js, embed.js, embed-e5.js, gliner-common.js, opencv.js) and `web/src/runtime/wasi-fs-impl.js`.

**WHAT:**
- Add a `host:artifact-service` satisfier in `web/src/runtime/wasi-fs-impl.js` (or a new sibling module) that maps `lookup(name)` → `fetch('/runtime/models/' + name)` and streams via `Response.body.getReader()` for `open-stream`. Reuse the `createFetchFsProvider` prefetch cache as the eager warm path.
- Add one new router variant per composed artifact that declares the new import — expected: exactly the four provider-world families from Step 4, each in v1 and v2 primitive orderings (mirror the pattern at speech.js:91-107).
- Do **not** collapse the existing `fetch('/runtime/*.wasm')` component-bytes fetch into the WIT — component load stays outside the surface (matches Step 6/7 discipline; deferred per open question below).

**WHY:** 5.6b (adopt lane is 100% JS; wire-ordering brittleness in speech.js router; `createFetchFsProvider` is the existing byte-source seam).

**DONE:** `pnpm --filter web build && pnpm --filter web test` green; browser-devtools inspection of an adopt-lane inflect run shows model bytes traversing the WIT satisfier (not `createFetchFsProvider`) with identical wav output.

**LANDED (m5.6 Step 8b, scaffold-only):**
- `web/src/runtime/artifact-service-impl.js` gained `makeArtifactServiceRouter(impl, opts?)` and `ARTIFACT_SERVICE_NUM_FUNCS`. Router mints an `own<artifact>` handle on `lookup` success and dispatches `[method]artifact.manifest` / `.read` through an internal pipeline-scoped handle table (same tolerance as the ORT `_sessionInstances` map in speech.js).
- `speech.js::configureRuntimePipeline({ artifactServiceBackend })` accepts either a raw `HostArtifactServiceBackend` or a pre-constructed `ArtifactServiceImpl`; `buildImportSpec` conditionally appends the `host:artifact-service/service@0.2.0` spec entry only when set (mirrors the existing `webgpuProvider` conditional pattern).
- `embed-common.js::createEmbedRuntimeFactory` + `gliner-common.js::createGlinerRuntimeFactory` extend their `configure(...)` seams with the same option.
- opencv routers skipped — opencv is pure image ops with no model-bytes need.
- Tests in `web/test/adopt-artifact-service.test.mjs` cover all four wire slots (14 total, all green).

Composed .wasm artifacts on disk under `web/public/runtime/` were composed before the provider WITs added the import (Step 4); the router stays dormant on those until they are re-composed. Wire-in is now a one-line `configureRuntimePipeline({ artifactServiceBackend })` for any consumer whose composed artifact declares the import.

---

### 9. CI addition + smoke-test verification

**Where:** `.github/workflows/ci.yml`, `scripts/compose*.sh` (only if a new compose variant is needed — expected: none, since composed worlds inherit transitively).

**WHAT:**
- Add a `build-artifact-service-smoke` job modeled on the `build-litert-wasm` isolation precedent (ci.yml:500-503, 663-668). Job runs Step 6, 7, 8 DONE criteria as an end-to-end matrix (`inflect`, `detect`, `wasi-nn-executorch-mobilenet-smoke`, `wasi-nn-litert-mobilenet-smoke`, `web adopt`).
- Extend the existing composed-artifact-check jobs (ci.yml:305-311, :663-668) to grep the composed `.wasm` custom sections for `host:artifact-service` presence via the `inflect-component-wasmos-host inspect` binary.
- Smoke test acceptance (replaces bench byte-identity from LiteRT 5.5): the same composed `.wasm` loaded twice — once with `--features wasmos-artifact-service`, once without — must produce byte-identical outputs (`.wav` for inflect, detection JSON for detect, top-5 logits for wasi-nn smokes).

**WHY:** 5.6b (litert lane's isolated CI job is the precedent; existing compose-sanity checks are the extension point). LiteRT 5.5 fold precedent (dedicated verification step).

**DONE:** CI green on a branch; artifact-service and legacy paths byte-identical across all four smoke targets; cognition changes stay on the local branch until user explicitly says "push".

**LANDED (m5.6 Step 9, build-gate only):**
- New CI job `build-artifact-service-smoke` in `.github/workflows/ci.yml` (`ubuntu-latest`, 20 min timeout, ~2 min real cost). Builds both `wasi-nn-litert-mobilenet-smoke` and `wasi-nn-executorch-mobilenet-smoke` in BOTH cargo-feature modes (default `fs::read` path and `--features wasmos-artifact-service` WIT-lookup path).
- Asserts `host:artifact-service/service@0.2.0` is ABSENT in default-mode WIT (rustc + cargo-component dead-strip the unreferenced bindings module) and PRESENT in feature-mode WIT — proves both that the feature gate toggles behaviour AND that LTO reaches into the bindings module.
- Asserts default-mode and feature-mode .wasm bytes DIFFER (catches accidental no-op feature gates).
- Runs `node --test web/test/adopt-artifact-service.test.mjs` for the adopt-lane satisfier + wire-ABI coverage (14 tests).

**DEFERRED (runtime A/B):** end-to-end `.wav` / detection-JSON / top-5-logits byte-identity across feature modes remains a fixture-harness gap: needs `.tflite` / `.pte` fixtures on the runner, native ExecuTorch C++ + LiteRT wasi-sdk archives (build-litert-wasm already produces the latter), and the native-host binaries wired to run the composed .wasm against the fixtures. Landing that lives past m5.6.

---

## Open questions to resolve first (block Step 1)

1. **Namespace + version of the new WIT.** Recommended `host:artifact-service@0.2.0` (5.6c consensus: sibling to `host:artifact-fetch@0.1.0`; `@0.2.0` distinguishes runtime from admission and matches the aspirational `wasmos:host@0.2.0` lineage the task names). Alternative `wasmos:host/artifact-service@0.2.0` matches ADR-0004 Layer-1 discipline but diverges from the user's working name. **Must be decided before Step 1 opens the ADR.**

2. **Scope of the surface: model bytes only, or composed `.wasm` bytes too?** Recommended: **model + side-input bytes only**. Component load stays `Component::from_file` / `fetch('/runtime/*.wasm')`. Rationale: byte-transparent, keeps `wasmos_runtime::boot::parse_manifest_from_wasm(&[u8])` API stable, matches inference-provider comments' scope, avoids the multi-week Path B runtime-composition work. **Must be locked before Step 6 wiring.**

3. **Adopt lane: does JS `fetch('/runtime/*.wasm')` collapse into the WIT satisfier, or does the adopt lane stay `fetch()`-based and only Rust provision-lane gets the WIT?** Recommended: WIT for model bytes on both lanes; component bytes stay `fetch()` on adopt, `Component::from_file` on Rust (mirrors question 2). **Affects Step 8 router-variant count.**

4. **ADR home.** Cognition opens ADR-0028 in wasmos (recommended — WIT lives upstream) vs cognition ships a design doc that references the WIT. **Affects whether Step 1 is a wasmos PR or a cognition-only staging step.**

---

## Deferred / out-of-scope

- **`host:artifact-fetch@0.1.0` → `@0.2.0` extension.** Explicitly beyond ADR-0017 scope; new `host:artifact-service@0.2.0` sibling package supersedes the need.
- **`wasmos:manifest.workload-ref.artifact-name` → `host:bootstrap.get-artifact` re-binding.** Load-bearing coupling; breaking it belongs in a separate ADR (5.6a flag).
- **`wasmos:runtime@0.1.0` (wit-latest/ mirror) → `@0.3.0` bump in cognition.** Independent fold; the new artifact-service WIT does not `use` from `wasmos:runtime`.
- **Manifest signing / ADR-0017 Phase D2 trust envelope composition.** The delivery layer's signature verification over the manifest carrying digests is orthogonal to the WIT-mediated byte fetch — track separately.
- **Byte-range parameter on `artifact.open-stream`.** Additive to v0.2.1 later; punted per 5.6c.
- **`source: string` provenance on `artifact-manifest` (`"cache"`/`"origin"`/`"workload-manifest"`).** Additive to v0.2.1; punted.
- **Push-based artifact enumeration** (stream-based `list()`). Snapshot chosen for v0.2.0; stream enumeration is a follow-up capability.
- **Retiring `inflect-component-wasmos-host/inspect.rs` custom-section reader.** Keep as an independent verification tool; Step 5's DONE criterion uses it.
- **Cognition-only staging step ahead of wasmos WIT landing.** Rejected — provider-manifest `host:artifact-fetch?` slot exists today but has no satisfier; wait for upstream WIT per Step 1 dependency order.
- **Cutting a wasmos v0.2 lineage for `wasmos:host` itself.** Aspirational per ADR-0007; only `wasmos:workflow` is currently wasmos-owned `@0.2.0`. This fold declares its own `host:artifact-service@0.2.0` sibling without needing the parent lineage to land.
- **Push of cognition branch to `origin/main`.** Per LiteRT 5.5 discipline, cognition stays local until explicit "push" from user.
