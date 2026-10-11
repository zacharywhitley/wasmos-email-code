# Phase 5.5c Findings — WIT + component-surface wiring for the litert-wasm→cognition fold

**Scope.** How the litert-wasm surface slots into cognition's WIT world
graph, Layer-2 variant-agnostic satisfier, compose scripts, and bench
harness. File movement (5.5a) and build-script env contract (5.5b) are
out of scope — both are assumed solved; this doc describes wiring in
WIT-package + satisfier-registrar + bench-call-site terms.

**Non-negotiable validation gate.** Post-fold, `bench-wasi-nn-litert-*`
MUST emit

```
argmax=795 argmax_value=0.3838
```

byte-identical to Phase 2.5b (MobileNetV2 1.0 224 float, 13.9 MB,
random ramp input, 1×3×224×224 f32 → 1×1001 f32). This is not a soft
target — divergence means the fold broke the tensor plumbing between
the satisfier, the Layer-1 primitive, and libtensorflowlite_c.a.

## 1. WIT-Package Inventory — litert-wasm side

Three packages under `wit/deps/`, all vendored, plus three local
world files under `crates/*/wit/`:

| Path | Package | Role |
|---|---|---|
| `wit/deps/host-litert-runtime/host-litert-runtime.wit` | `host:litert-runtime@0.1.0` | Layer-1 primitive (session/tensor/delegate/runtime-error). ADR-0004 sibling to `host:onnx-runtime`, `host:tvm-runtime`, `host:executorch-runtime`. |
| `wit/deps/tegmentum-ai/inference.wit` | `tegmentum:ai` | Layer-2 portable capability seam. **Vendored byte-identical from cognition** per the file's own header comment. |
| `wit/deps/wasi-nn/wasi-nn.wit` | `wasi:nn@0.2.0-rc-2024-10-28` | Standard wasi-nn spec. Vendored byte-identical from upstream. |
| `crates/litert-runtime-component/wit/world.wit` | `tegmentum:litert-runtime-component` | Exports `host:litert-runtime` (Phase 4.5 wasm-side satisfaction). |
| `crates/inference-provider-litert/wit/world.wit` | `tegmentum:inference-provider-litert` | Imports `host:litert-runtime`, exports `tegmentum:ai/inference`. |
| `crates/wasi-nn-litert-component/wit/world.wit` | `tegmentum:wasi-nn-litert-component` | Imports `host:litert-runtime`, exports the four wasi:nn interfaces. |

**Notably absent:** no `litert-runtime-component-webgpu` world. The
5.4b mirror candidate (cognition's `tvm-runtime-component/wit/world.wit:63`
sibling `tvm-runtime-component-webgpu`) still needs to be *authored*
in litert-wasm before or during the fold. See §5.

## 2. Cognition WIT Graph — before-fold

Cognition already has near-complete copies of the litert-wasm surface —
this is not a fresh integration, it is a **merge of two live copies**.

WIT packages (under `wit-packages/`):

- `wit-packages/host-litert-runtime/wit/litert-runtime.wit` — **byte-identical** to litert-wasm's `wit/deps/host-litert-runtime/host-litert-runtime.wit` (verified via `diff`, empty output; delegate arm count identical at 32 grep hits).
- `wit-packages/host-tvm-runtime/`, `host-onnx-runtime/`, `host-executorch-runtime/`, `host-graph-loader/`, `browser-webgpu/`, `wasi-nn/`, `ocr-model-provider/`, `tesseract-ocr/` — siblings.

Crates (under `crates/`):

- `wasi-nn-litert-component/` — has its own `wit/world.wit` that DIFFERS from litert-wasm's copy in docstring language only (siblings named "wasi-nn-executorch-component" vs "executorch peer"; comment path "in litert-wasm's docs/PHASE_1_FINDINGS.md" vs "in docs/PHASE_1_FINDINGS.md"). Interface surface identical.
- `inference-provider-litert/` — mirror of litert-wasm crate.
- `litert-runtime-native/` — Rust FFI shim wrapping libtensorflowlite_c.
- `litert-native-host/` — wasmtime embedder that satisfies `host:litert-runtime`.
- `wasi-nn-litert-mobilenet-smoke/` — bench consumer.

Bench + compose scripts (7 total):

- `scripts/bench-wasi-nn-litert-cpu.sh` (Phase 4 native-host path).
- `scripts/bench-wasi-nn-litert-static-cpu.sh` (Phase 4.5 wasm-static, CPU).
- `scripts/bench-wasi-nn-litert-static-xnnpack.sh` (Phase 5.1 wasm-static, XNNPACK via `--env LITERT_DELEGATE=xnnpack`).
- `scripts/bench-wasi-nn-litert-static-cpu-aot.sh` (Phase 5.3 wasmtime AOT).
- `scripts/compose-wasi-nn-litert-cpu.sh`, `compose-wasi-nn-litert-static-cpu.sh`, `compose-wasi-nn-litert-static-xnnpack.sh`.

All three compose scripts reference `LITERT_WASM_ROOT="${LITERT_WASM_ROOT:-$HOME/git/litert-wasm}"` and cross-build `litert-runtime-component` via `cargo component build --manifest-path "$LITERT_WASM_ROOT/Cargo.toml" -p litert-runtime-component`. This is the sibling-repo edge that the fold removes.

## 3. Merge Plan — WIT packages

| Package | Litert-wasm copy | Cognition copy | Fold disposition |
|---|---|---|---|
| `host:litert-runtime@0.1.0` | `wit/deps/host-litert-runtime/host-litert-runtime.wit` | `wit-packages/host-litert-runtime/wit/litert-runtime.wit` | **Keep cognition's** (identical bytes; cognition is the merge target). Delete litert-wasm's after 5.5a moves any downstream references. |
| `tegmentum:ai` | `wit/deps/tegmentum-ai/inference.wit` | `wit/inference.wit` (authoritative) | **Keep cognition's** — cognition IS the authoritative source; litert-wasm's is an explicit vendored mirror per its header. Delete litert-wasm's. |
| `wasi:nn@0.2.0-rc-2024-10-28` | `wit/deps/wasi-nn/wasi-nn.wit` | `wit-packages/wasi-nn/…` | **Keep cognition's** — both are upstream mirrors of the same 2024-10-28 revision. Delete litert-wasm's. |
| `tegmentum:litert-runtime-component` (local world) | `crates/litert-runtime-component/wit/world.wit` | *(does not exist)* | **Move to cognition** at `crates/litert-runtime-component/wit/world.wit` (new). |
| `tegmentum:inference-provider-litert` (local world) | `crates/inference-provider-litert/wit/world.wit` | `crates/inference-provider-litert/wit/world.wit` | **Deconflict** — diff and pick canonical. Both should match; adjust cognition's to match litert-wasm's if this crate's authoritative source is the sibling repo. |
| `tegmentum:wasi-nn-litert-component` (local world) | `crates/wasi-nn-litert-component/wit/world.wit` | `crates/wasi-nn-litert-component/wit/world.wit` | **Keep cognition's** — docstring language already merge-target-native (references sibling as `wasi-nn-executorch-component`, not "executorch peer"). |

**Versioning + reexport strategy.** No package versions change. The
fold is purely file-move + deduplication; every `import
host:litert-runtime@0.1.0` and every `export wasi:nn/*@0.2.0-rc-2024-10-28`
line stays byte-identical. `cargo component build`'s WIT resolver picks
up `wit-packages/host-litert-runtime/` via cognition's existing
`Cargo.toml` `[package.metadata.component.target]` entries; the
folded `litert-runtime-component` crate adds one more consumer.

## 4. Satisfier Delta — Layer-2 variant-agnostic registrar

**Before fold:** `crates/wasi-nn-litert-component/src/lib.rs:435-443`
already wires all four `Delegate` arms via the `LITERT_DELEGATE`
env-var Layer-1 selector:

```rust
"xnnpack"    => Some(lrt::Delegate::Xnnpack),
"gpu-auto"   => Some(lrt::Delegate::GpuAuto),
"ml-drift"   => Some(lrt::Delegate::MlDrift),
"cpu"        => Some(lrt::Delegate::Cpu),
```

**After fold:** unchanged — still 4 arms. This is the point 5.4b made:
the Layer-2 satisfier is variant-agnostic and needs zero source change
across every wire-ordering variant (`WEBGPU_NAMES_TVM_BATCHED`,
`_ORT`, `_EXECUTORCH`, and the fourth `_LITERT` NAMES table added
under 5.4). Delegate selection is the only Layer-1 knob the satisfier
touches, and it is env-driven, not variant-driven.

**Registrar count before/after:** 1 → 1 (`wasi-nn-litert-component`).
The fold does NOT add a new registrar; it consolidates two copies of
the same registrar into one.

## 5. Bench Harness Integration — exact call-site line-item

**Existing bench emit (from `bench-wasi-nn-litert-static-xnnpack.sh:145-149`):**

```
BENCH: provider=litert-wasm-static leg=xnnpack delegate=xnnpack warmup=3 runs=10 inference_median_ms=... samples=1001 argmax=795 argmax_value=0.3838
```

**Post-fold delta.** No CHANGE to the four existing bench scripts;
they already work against a folded tree because they build via
`cargo component build -p wasi-nn-litert-component` which finds the
crate under whichever workspace it lives in. Two path fixups are
required in the three compose scripts:

- `compose-wasi-nn-litert-static-cpu.sh`, `-static-xnnpack.sh`,
  `-static-cpu-aot.sh` (if the AOT variant crosses repos too) —
  remove the `LITERT_WASM_ROOT="${LITERT_WASM_ROOT:-$HOME/git/litert-wasm}"`
  header and the cross-manifest `cargo component build --manifest-path`
  invocation. Replace with an in-tree `cargo component build -p litert-runtime-component`.
- Delete the `if [ ! -d "$LITERT_WASM_ROOT/crates/…" ]` guards and
  their user-facing error messages.

**New bench script (unblocks 5.4 GPU arm).** Once the
`litert-runtime-component-webgpu` world is authored (see below),
add a fifth bench:

```
scripts/bench-wasi-nn-litert-static-ml-drift.sh
scripts/compose-wasi-nn-litert-static-ml-drift.sh
```

whose bench line emits:

```
BENCH: provider=litert-wasm-static leg=ml-drift delegate=ml-drift ... argmax=795 argmax_value=0.3838
```

Same discipline as the XNNPACK variant: `--env LITERT_DELEGATE=ml-drift`,
model + input fixtures identical, expected argmax + value identical.

## 6. Compose-Script Delta — pathway consolidation

**Before:**
```
COGNITION/scripts/compose-wasi-nn-litert-static-*.sh
    ├─→ $HOME/git/cognition/crates/wasi-nn-litert-mobilenet-smoke (in-tree)
    ├─→ $HOME/git/cognition/crates/wasi-nn-litert-component (in-tree)
    └─→ $LITERT_WASM_ROOT/crates/litert-runtime-component (sibling)
```

**After:**
```
COGNITION/scripts/compose-wasi-nn-litert-static-*.sh
    ├─→ crates/wasi-nn-litert-mobilenet-smoke
    ├─→ crates/wasi-nn-litert-component
    └─→ crates/litert-runtime-component  (moved from sibling repo)
```

The `wac plug` two-pass composition (satisfier ⇔ runtime → step1;
smoke ⇔ step1 → composed) is byte-shape identical; only the
$RUNTIME path resolves in-tree instead of via `$LITERT_WASM_ROOT`.
Validation checks (`wasm-tools component wit "$STEP1" | grep
'host:litert-runtime'` → must be empty) survive verbatim.

## 7. `litert-runtime-component-webgpu` world — TO-AUTHOR

**Status:** does NOT exist in litert-wasm today. Only the base
`litert-runtime-component` world is defined
(`crates/litert-runtime-component/wit/world.wit:26-28`):

```wit
world litert-runtime-component {
    export host:litert-runtime/runtime@0.1.0;
}
```

**Mirror target** (`cognition/crates/tvm-runtime-component/wit/world.wit:63-66`):

```wit
world tvm-runtime-component-webgpu {
    export host:tvm-runtime/runtime@0.1.0;
    import browser:webgpu/gpu@0.9.0;
}
```

**Recommended addition** — add sibling world to
`crates/litert-runtime-component/wit/world.wit`:

```wit
world litert-runtime-component-webgpu {
    export host:litert-runtime/runtime@0.1.0;
    import browser:webgpu/gpu@0.9.0;
}
```

This is a pure additive semver change (new world in an existing package;
no arms change on existing types). Ships as part of the fold or as a
preceding standalone commit — either way is a one-line-of-real-code
addition.

## 8. Biggest wiring risk

**The two `wasi-nn-litert-component/wit/world.wit` copies are
DIVERGED** (docstring language only, but the file-level content
compare reports "differ"). If 5.5a naively resolves the fold via
`cp -r` from one repo into the other, one docstring version silently
wins and the loser's edits are lost. Concrete mitigation: 5.5a MUST
be preceded by an explicit `diff` + human-audited pick of the
canonical copy for THIS FILE (recommended: cognition's, since its
docstring already refers to sibling crates by their in-cognition
names). All other WIT files diff clean (byte-identical), so this is
the only file that needs a merge decision.

## 9. Validation gate — recap

Post-fold, run all four existing bench scripts and confirm:

```
argmax=795 argmax_value=0.3838
```

on every leg (cpu/xnnpack/aot; the ml-drift leg is a 5.4-follow-up).
Divergence means the fold broke tensor plumbing — do NOT ship the
merge until every leg matches Phase 2.5b's byte-identical outputs.

## Summary counts

- WIT packages in fold: 3 shared (host-litert-runtime, tegmentum:ai, wasi:nn) + 3 local worlds (litert-runtime-component, inference-provider-litert, wasi-nn-litert-component)
- Delegate arms wired: 4 before / 4 after (no delta)
- Registrar count: 1 before / 1 after (deduplication only)
- Compose scripts: 3 need `$LITERT_WASM_ROOT` removal + `--manifest-path` collapse
- Bench scripts: 4 unchanged; +1 optional (ml-drift leg) unblocked by 5.4 §7 world addition
- Biggest risk: divergent docstrings in `wasi-nn-litert-component/wit/world.wit` — audit before merge
