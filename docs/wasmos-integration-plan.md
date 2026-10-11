# WasmOS Integration Plan

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Cognition today ships two "wasmos hosts" (`crates/inflect-component-wasmos-host/`, `crates/detect-component-wasmos-host/`) that link `wasmtime` directly and satisfy `host:onnx-runtime@0.1.0` natively. They prove the components work through the WIT abstraction, but `wasmos-runtime` never runs. This plan enumerates what "actually run under wasmos" would look like.

## 1. Current state — wasmos

- **Runtime binary?** No. `wasmos-runtime` is a Rust library at `~/git/wasmos/src/lib.rs` (~5,000 LOC). Native embedders link it. Example CLIs live under `~/git/wasmos/examples/guest-demo-*/`. Standalone `wasmosctl` / `wasmos-daemon` were extracted downstream (see `docs/design-space.md`).
- **Public surface for embedders.** `HostState`, `WasiCtxBuilder`, `add_all_to_linker`, `caps::*` per-cap registrations (`~/git/wasmos/src/lib.rs:796-1279`). Guest instantiation goes through `HostComponentLinker::instantiate` (`src/lib.rs:4048-4065`), which is a `wasmtime::component::Linker::instantiate_async` under a heavier `HostState`.
- **ADR-0001 resolver.** Implemented. `~/git/wasmos/crates/resolver/src/lib.rs` (~437 LOC pure algorithm) plus `system.rs` (~800 LOC boot-time integration). The classic algorithm consumes `ProviderManifest` JSON; `wasmos-runtime`'s `boot` module extracts `wasmos-provider-manifest` custom sections from wasm bytes via `wasmparser`, hands them to the resolver, returns a `Resolved` binding graph. Zero-engine dependency.
- **Layer-1 primitives shipped.** `host:bootstrap`, `host:caps`, `host:grants`, `host:control-plane`, `host:wasmtime` (all wasmtime interfaces), `wasi:preview2` via `wasmtime-wasi`, `wasmos:host/timers`, `wasmos:host/http`, `wasmos:host/kv`. **`host:onnx-runtime` is not there** — no mention anywhere in wasmos.
- **Vocabulary.** `wasm:*`, `wasi:*`, `component-model[:*]`, `wasmos:*`, `resource-limits:*`, `<vendor>:*` in `wit/deps/wasmos-runtime/info.wit`. Vendor prefixes are ADR-permitted (Decided #5). `tegmentum:*` would qualify but is undeclared.

## 2. Gap analysis

Verified via `wasm-tools component wit`:

| Artifact | Non-WASI imports |
|---|---|
| `inflect.partial.wasm` | `tegmentum:ai/inference` |
| `inflect.composed.wasm` | `host:onnx-runtime/runtime@0.1.0` |
| `detect.composed.wasm` | `host:onnx-runtime/runtime@0.1.0` |
| `detect_component.wasm` (partial) | `tegmentum:ai/inference` |

All four import wasi 0.2.3 (`cli/*`, `io/*`, `clocks/*`, `filesystem/*`, `random`). Verified with `wasm-tools objdump`: each carries a `wasmos-provider-manifest` custom section (611 bytes on `inflect.composed.wasm`).

Gaps to run these under wasmos:

1. **`host:onnx-runtime@0.1.0` has no host-side impl in wasmos.** Our current embedder's `host/onnx_runtime.rs` (~278 LOC) is what would need to move over — either into wasmos as a Layer-1 primitive, or into a wasmos-linking crate that stays in cognition.
2. **`tegmentum:ai/inference`, `tegmentum:inflect/phonemizer`** are Layer-2 seams that live above wasmos. `wac plug` already resolves them into the `.composed.wasm` artifacts, so only the partial path needs a native impl.
3. **WIT locations.** `wit/deps/host-onnx-runtime/runtime.wit` lives in cognition; wasmos hosts it nowhere. If wasmos is to satisfy it natively, either wasmos vendors the WIT or cognition publishes it as a separately-consumable package.
4. **Vocabulary registration.** `tegmentum:ai/*`, `tegmentum:inflect/*`, and `host:onnx-runtime` need entries in `info.wit`'s standard-names table before resolver diagnostics stay clean.
5. **No WIT conflicts detected.** WASI versions align (both at 0.2.x); wasmtime pin is 46/47 in wasmos, we're compatible.

## 3. Integration paths

- **Path A — Vendor + wasmos-runtime-linked embedder.** New crate (either in cognition or `~/git/wasmos/examples/guest-demo-cognition/`) that links `wasmos-runtime`, calls `add_all_to_linker`, plus one call to a hand-written `add_to_linker` for `host:onnx-runtime` (copied verbatim from `crates/inflect-component-wasmos-host/src/host/onnx_runtime.rs`). Then `linker.instantiate` the `.composed.wasm`. Effort: 1–2 days. Risk: low. Nothing changes in wasmos itself.
- **Path B — External component source.** No mechanism exists in wasmos today. `host:bootstrap.list-artifacts` is the only artifact-serving surface and consumes preloaded bytes. Would require a new "component-registry-lite" WIT + implementation. Effort: 1–2 weeks. Defer.
- **Path C — Full ADR-0001 integration.** Requires (i) `host:onnx-runtime` promoted to a wasmos Layer-1 primitive (own WIT-vendored surface + host impl), (ii) `tegmentum:*` prefixes registered in `tegmentum:common@0.1.0` (ADR Decided #5), (iii) provider manifests on our components' capability names actually appear in the resolver's `available` set, (iv) a component-distribution story so the resolver has candidates to select from. Effort: multi-week; blocked on registry decision.

## 4. Recommended first step

Path A. Concretely: fork `crates/inflect-component-wasmos-host/` into `crates/inflect-component-wasmos-linked/`, replace direct `wasmtime::Config` + `Linker::new` + `wasmtime_wasi::p2::add_to_linker_sync` with `wasmos_runtime::HostState` + `wasmos_runtime::add_all_to_linker`, keep the `host:onnx-runtime` add_to_linker call unchanged, keep the composed-plug execution path. Result: `wasmos-runtime` is the driver; the audio comes out; every WASI import goes through wasmos's WasiCtx; the resolver can be exercised on the artifact bytes via `wasmos_runtime::boot::resolve_from_wasms` as a proof-of-manifest-parse.

## 5. Open questions

1. **Who owns `host:onnx-runtime`?** Stays in cognition and wasmos consumers link the impl, or promoted into `~/git/wasmos/wit/deps/host-onnx-runtime/` as a first-party Layer-1 primitive alongside `host:wasmtime`?
2. **Vendor prefix registration.** Does `tegmentum:ai/*` land in `wit/deps/wasmos-runtime/info.wit`'s standard-names table now, or wait for `tegmentum:common@0.1.0` (ADR Decided #5)?
3. **Registry.** Path B/C are blocked here. Local filesystem preloads only, or is a registry story on cognition's roadmap?
4. **Adopt vs. provision.** Cognition components are targeting the "provision" mode (native embedder owns wasmtime). Any interest in the "adopt" mode (browser / workerd) — i.e., running Inflect under `adapter-js`?
5. **PR direction.** Do the Path A embedder and any Layer-1 promotion live in this repo, land as PRs against wasmos, or a third staging repo?
