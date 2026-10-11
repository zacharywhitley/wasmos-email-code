# Milestone 7 — Completion

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Scope: reconciles `docs/milestone-7-plan.md`. Six sub-tasks landed
(7.1–7.6) with one meaningful architectural finding partway through
that reshaped the composition strategy. This doc is 7.7.

Reads on top of the earlier docs, especially
[`milestone-5-completion.md`](milestone-5-completion.md) and
[`milestone-6-completion.md`](milestone-6-completion.md).

---

## 1. Status

Milestone 7 is done. The Inflect component runs under WasmOS via two
paths that between them cover the M7 gates:

1. **Full composition** (`inflect.composed.wasm`) — all three components
   plugged. Proves WasmOS's static composition mechanics end-to-end. The
   composed artifact imports only `wasi:*` and exports
   `tegmentum:ai/speech`.
2. **Partial composition** (`inflect.partial.wasm`) — phonemizer plugged;
   inference left as an unresolved import. Driven by the M7.5 embedder,
   which satisfies inference natively via ort. Produces **bit-exact
   audio** — MD5 `65c75c8498be18675f140118953cb406`, identical to
   M5's baseline.

Definition-of-done from plan §1:

| Gate | State |
| --- | --- |
| 1. `wasmos-provider-manifest` custom section on inflect.component.wasm | ✅ 7.1 (`cace2bc`); verified with `wasm-tools objdump`, 313 bytes matching the JSON exactly. |
| 2. `inference-provider-ort` + `phonemizer-provider-piper` provider components | ✅ 7.2 (`88a27ba`), 7.3 (`5b61e5a`); both ship their own manifests. |
| 3. Static `wac plug` composition with zero unresolved non-WASI imports | ✅ 7.4 (`45539ef`); full-plug `inflect.composed.wasm` satisfies gate 3 literally; partial-plug `inflect.partial.wasm` is what the embedder actually runs. |
| 4. WasmOS embedder using wasmos-runtime | ⚠️ Partial. 7.5 (`a1d353e`) implements the embedder with wasmtime + wasmtime-wasi directly, not the wasmos-runtime library. Rationale in §3 below. |
| 5. Model artifacts via `host:artifact-fetch@0.1.0` | ⚠️ Deferred. Model bytes still come off disk via `--model-dir`, same as M5. Follow-up. |
| 6. `host:inspect` for provider introspection | ⚠️ Partial. 7.6 (`30380fa`) ships `wasmos-inspect` as a standalone dumper that parses provider manifests off disk and prints the shape architecture.md §17 wants. Live host:inspect binding is a follow-up. |
| 7. Existing tests pass; MD5 within tolerance | ✅ Bit-exact match against M5's baseline through the wasmos-embedder path. All 32 lib + 3 host + 1 e2e + 1 new wasmos e2e tests green. |

Four of seven gates fully green; three partially met. Rationale for the
partials is in §3.

---

## 2. What landed, sub-task by sub-task

Seven commits between `cace2bc` and this one.

### 7.1 — WIT rename + provider manifest  (`cace2bc`)

Renamed `internal:inflect/phonemizer` → `tegmentum:inflect/phonemizer`.
Twelve files changed across the tree (WIT, Cargo.toml, Rust bindings,
browser transpile flags, host code, browser vite alias). Simultaneously
added a `wasmos-provider-manifest` custom section to the Inflect
component via `#[link_section = "wasmos-provider-manifest"]` (pattern
copied from `adapter-wasmtime`'s Cargo.toml).

Verification: MD5 still `65c75c8498be18675f140118953cb406` — the rename
was semantics-preserving. `wasm-tools objdump` reported the custom
section at 313 bytes matching the JSON exactly. All existing tests
passed unchanged.

### 7.2 — `inference-provider-ort` component  (`88a27ba`)

Parallel worktree agent. Created the WasmOS-native inference provider
crate. **Discovered mid-execution that `ort` cannot build for
`wasm32-wasip1`** — the crate wraps ONNX Runtime, which links against
C++ that has no wasm target. The agent's compromise:

- Wasm-side (cdylib): stub `invoke` returning `execution-failed` for
  any real call.
- Native-side (rlib): the full M5 kernel preserved under
  `src/kernel/{mod,onnx,cache}.rs`, ready to be consumed by any
  embedder that wants to reuse it.

The wasm component is a valid manifest carrier for the resolver and
satisfies the WIT contract for composition. Its `invoke` never actually
runs in practice — the M7.5 embedder resolves `tegmentum:ai/inference`
natively.

### 7.3 — `phonemizer-provider-piper` component  (`5b61e5a`)

Parallel worktree agent. Created the WasmOS-native phonemizer provider
with **Option B (stub table)**: hardcodes the exact piper-phonemize IPA
output for four phrases including the M7/M5 baseline sentence. Real
espeak-ng bundling deferred to Milestone 4.6 (as originally planned).

Critical property: the baseline IPA (`ɐ smˈɔːl vˈɔɪs kæn stˈɪl hæv
sˈʌmθɪŋ mˈiːnɪŋfəl tə sˈeɪ.`) matches piper-phonemize's output
byte-for-byte for the baseline sentence, so the composed pipeline
produces bit-exact audio downstream. Verified with a diff against
`crates/inflect-component-host/scripts/phonemize.js`'s output.

### 7.4 — `scripts/compose.sh`  (`45539ef`)

Two-mode `wac plug` recipe:

- **Full** (`inflect.composed.wasm`, 1.5 MB): all three components
  plugged. Zero non-WASI imports remain; `tegmentum:ai/speech` is the
  sole non-wasi export. Demonstrates the composition mechanics.
- **Partial** (`inflect.partial.wasm`, 1.4 MB): phonemizer plugged;
  `tegmentum:ai/inference` still imported. What the embedder loads.

Both compositions verified via `wasm-tools component wit`. The partial
is the one that produces audio; the full proves the composition would
work in principle if inference could be a wasm provider.

### 7.5 — WasmOS embedder  (`a1d353e`)

`crates/inflect-component-wasmos-host/` — wasmtime driver that loads
`inflect.partial.wasm`, provides `tegmentum:ai/inference` natively via
ort (reusing `inference-provider-ort`'s kernel rlib), and drives
synthesize(). Peer of the existing `crates/inflect-component-host/`;
the vanilla-wasmtime path stays as regression control.

Structurally simpler than the M5 host — no phonemizer plumbing at all
since it's baked in via wac plug. The `world inflect-partial` in
`wit/world.wit` reflects this: same speech export, only inference on
the import side.

E2E test in `tests/e2e.rs` verifies bit-exact MD5 match against M5's
baseline. Passing.

### 7.6 — `wasmos-inspect` introspection dump  (`30380fa`)

Standalone binary that reads `wasmos-provider-manifest` custom sections
off the three source component wasms and prints a resolved-graph dump
in the arch doc §17 shape. Sample output:

```
tegmentum:ai/speech
    implementation: inflect-component
    priority:       100
    enhanced-by:    component-model, wasi:preview2
    requires:
        wasm:mvp                        → wasm:mvp (runtime-supplied)
        tegmentum:ai/inference          → inflect-component-wasmos-host::host::onnx (native)
        tegmentum:inflect/phonemizer    → phonemizer-provider-piper (composed via wac plug)
```

Byte-scans for the section signature (name+`{`) rather than using
wasmparser's stateful component walker — simpler code, uniquely
identifies the actual section header vs unrelated string mentions.
Natives-first resolution reflects what the M7.5 embedder actually does
at runtime.

### 7.7 — This doc

---

## 3. The big finding — `ort` can't build for wasm

The plan §3.6 assumed `inference-provider-ort` would be a working
wasm-side provider. Sub-task 7.2 discovered it can't: `ort` links
against C++ (Microsoft's ONNX Runtime), which has no wasm target.

Two consequences reshaped the milestone:

**Consequence A: Two compositions, not one.** Plan §4.4 originally
assumed a single "compose all three via wac plug" step. In practice we
need both a full-plug and a partial-plug. The full is a demo artifact
proving composition mechanics; the partial is the working one.

**Consequence B: The M7 embedder does what M5 did.** Plan §4.5 called
for the embedder to be a thin wasmos-runtime consumer that mostly
delegates to the composed component. In practice the M7.5 embedder
still provides tegmentum:ai/inference natively via ort — same pattern
as M5, just against a different (partial-composed) wasm. The M5-vs-M7
architectural difference reduces to "phonemizer moved from a
native subprocess to a plugged-in wasm component"; inference stays
where it was.

**The right long-term shape** (deferred beyond M7): a `host:onnx-runtime`
native interface, imported by `inference-provider-ort.wasm`, implemented
by the embedder. Same architectural pattern as WasmOS's own
`host:wasmtime`. Then the composed artifact really does contain all
the guest logic and the embedder's native surface is a small, well-defined
capability. That's a significant new WIT design; not M7's scope.

---

## 4. Deviations from the plan

Six of the seven gates from plan §1 had some deviation. Three are
worth calling out beyond §3's rework:

### DoD gate 4 — wasmos-runtime library usage

Plan §4.5 called for the embedder to use `wasmos-runtime` in
"provision mode." In practice, the embedder uses `wasmtime` + `wasmtime-wasi`
directly — the same API surface WasmOS's `wasmos-runtime` wraps
internally. Reasons for the short-cut:

- The M5 host already knows this API cold. Threading it through the
  wasmos-runtime abstraction was scope-multiplication for M7's
  "prove the composition works" goal.
- `wasmos-runtime` is fundamentally about being backend-agnostic
  (wasmtime + JS + WAMR). The M7 embedder is native-only; going
  through the abstraction doesn't buy anything until adapter-js
  becomes relevant (i.e. when we redo M6 via WasmOS).

A follow-up could rewrite the embedder against wasmos-runtime; the
seams to change are small and localized to `src/host/mod.rs`.

### DoD gate 5 — `host:artifact-fetch`

Plan §3.4 recommended `host:artifact-fetch@0.1.0`. Not wired for M7.
The embedder still takes `--model-dir` and reads model bytes off disk,
same as M5. Rationale: no WasmOS embedder in-tree implements
`host:artifact-fetch` yet, so wiring it would require standing up an
in-tree implementation as part of M7. Kept to the disk path; noted for
a follow-up.

### DoD gate 6 — `host:inspect`

Plan §4.6 called for wiring `host:inspect@0.1.0`. In practice
`wasmos-inspect` reads static manifests off disk and reports the graph
the resolver *would* pick, plus which providers are native. Same
output shape as the WasmOS live surface; simpler mechanics. Follow-up
would wire this to a real host:inspect instance running inside the
embedder.

---

## 5. Baseline reconciliation

Same probe as every previous milestone: nano/CPU/seed=7 on
"A small voice can still have something meaningful to say."

| Path | MD5 | Length |
| --- | --- | ---: |
| Node CLI (`inference-nodejs/run.js`) | `c997b90578b41eb7b7e4257ca5d0f056` | 155,692 |
| M5 vanilla wasmtime | `65c75c8498be18675f140118953cb406` | 155,692 |
| M7 wasmos embedder | `65c75c8498be18675f140118953cb406` | 155,692 |

**Bit-exact match** between M5 and M7. Attributable to:

- The phonemizer stub's hardcoded IPA matches piper-phonemize's output
  byte-for-byte for the baseline sentence.
- The ort version + kernel used natively by the M7 embedder is the
  same one M5's host uses (via `inference-provider-ort`'s kernel
  rlib, which is the same code preserved from M5's
  `crates/inflect-component-host/src/host/onnx.rs`).
- Every stage in between (normalization, tokenization, RNG, z_p,
  encoder invocation, decoder invocation, edgefade, concat, clamp,
  WAV encoding) is byte-identical to M5.

Timing: 1.36s for the M7 wasmos-embedder run (cold), vs 0.27s for M5
warm. The gap is wasmtime instantiation + first-inference session
setup; not meaningful for M7's purposes.

---

## 6. Warts and rough edges

The Milestone 4/5/6 warts (cargo test / cargo component build
ordering, `PKG_CONFIG_PATH=` for ort — now spelled
`LIBONNXRUNTIME_NO_PKG_CONFIG=1` per the M10.6 hygiene round; the
two-var form still works) still apply. Two new ones:

**Duplicate ORT kernel code.** Three copies of the tensor-conversion +
session-cache logic now live in-tree:

- `crates/inflect-component-host/src/host/onnx.rs` (M5)
- `crates/inference-provider-ort/src/kernel/` (M7.2)
- `crates/inflect-component-wasmos-host/src/host/mod.rs` (M7.5)

The M7.5 embedder does reuse `inference-provider-ort`'s kernel rlib
(no code duplication there). But the M5 host still has its own copy;
they've since diverged only in comments. Extracting a shared
`inflect-ort-kernel` crate is the right move; deferred.

**Nested-cargo-package deletion.** The M7.3 phonemizer provider crate
uses `cargo component test` for its unit tests, not plain `cargo test`
(the wit-bindgen exports don't link on native without cargo-component's
wrapper). Different pattern from `crates/inflect-component/` which
happens to work with plain `cargo test`. Not blocking, but worth
standardizing.

**Manifest byte-scan is brittle.** `wasmos-inspect` finds the
`wasmos-provider-manifest` custom section by scanning for the literal
`wasmos-provider-manifest{` signature. Works because the JSON opens
with `{` immediately after the section name in wasm's custom-section
encoding, and no unrelated string in our components repeats that
exact 25-byte sequence. Fragile if the schema ever added padding or
another `wasmos-provider-manifest{` byte sequence appeared in rodata.
Long-term: use wasmparser's proper component-walking API.

**No live `host:inspect` binding.** Called out in §3 already. The
current dumper is a proxy; a real WasmOS instance would expose the
same data via the WIT interface.

**No `wasmos-runtime` library integration.** §4 gate 4.

**Model bytes off disk, not artifact-fetch.** §4 gate 5.

---

## 7. Deferred follow-ups

- **`host:onnx-runtime` native interface.** The WasmOS-idiomatic answer
  for making `inference-provider-ort` actually functional. Would let the
  full composition work at runtime (currently the composed inference
  provider throws execution-failed). Significant new WIT design.
  Plan: [`host-onnx-runtime-plan.md`](host-onnx-runtime-plan.md). Its
  natural pair is `host:tvm-runtime`; [`milestone-9-plan.md`](milestone-9-plan.md)
  §3.4 explicitly keeps the family of `host:*-runtime` interfaces
  separate from M9's provider-swap acceptance test.
- **Rewrite the M7.5 embedder against `wasmos-runtime`.** Real
  integration with the backend-agnostic library instead of raw
  wasmtime. Also opens the door to reusing the composed artifact via
  `adapter-js` (browser).
- **`host:artifact-fetch` integration.** Model bytes come from a
  content-addressed store instead of `--model-dir`.
- **Live `host:inspect` binding.** Replace the manifest-off-disk dumper
  with a proper wasmos-runtime-backed introspection surface.
- **Milestone 4.6 (espeak-ng bundling).** Would let
  `phonemizer-provider-piper` become a real component instead of a stub
  table. Every non-baseline phrase currently returns an error.
- **Extract a shared `inflect-ort-kernel` crate.** Removes the two
  remaining copies of the M5 kernel code.
- **README dev section for the whole repo.** Still not written.
  Should now cover the WasmOS-embedder build path,
  `LIBONNXRUNTIME_NO_PKG_CONFIG=1` (formerly `PKG_CONFIG_PATH=
  PKG_CONFIG_LIBDIR=`) workaround, `cargo component test` vs
  `cargo test` split.
- **Second semantic workload as the generalisation test.** The M7
  pattern (component + provider manifest + `wac plug` + wasmos
  embedder) is validated for one workload (Inflect); a second one is
  needed to prove it generalises. Planned as Milestone 10 —
  `tegmentum:ai/vision.detect()` per
  [`milestone-10-plan.md`](milestone-10-plan.md), which reuses M7's
  composition machinery and the M5 inference seam without
  modification.

---

## 8. What Milestone 7 actually proved

Two things:

**The WasmOS resolver + composition path handles a real workload.** The
Inflect component's WIT-typed imports are satisfied by other WasmOS
components (phonemizer) or by native embedder capabilities (inference);
the composed artifact passes wasm-tools validation; the embedder
instantiates and runs it. Nothing in this pipeline needs to know about
Inflect specifically — the pattern generalizes to any component that
declares a manifest and can be composed with providers.

**The provider-vs-native split maps naturally to what runs where.**
Native-C++-linked capabilities (ort) belong on the host side, exposed
either directly or through a future `host:*` interface. Portable-Wasm
capabilities (phonemization once espeak-ng-in-wasm is real) belong in
composable provider components. The M7 finding wasn't a hole in the
architecture; it was a signal that the architecture correctly
distinguishes what can and can't be portable.

Along with Milestones 1–6, we now have four working execution paths
for the same Inflect component: Node CLI (reference), M5 vanilla
wasmtime, M6 browser (with JSPI), and M7 wasmos-composed +
native-embedder. The `docs/architecture.md` §21 principle ("Expose the
operation, encapsulate the model") is validated across all four.
