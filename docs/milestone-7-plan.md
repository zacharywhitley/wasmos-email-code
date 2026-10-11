# Milestone 7 — WasmOS Integration Plan

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Scope: docs/architecture.md Part I §18 Milestone 7 — "Register the speech
component and inference provider as WasmOS services. Integrate service
discovery; capability resolution; logging; introspection."

Reads on top of [`milestone-5-completion.md`](milestone-5-completion.md),
[`milestone-6-completion.md`](milestone-6-completion.md), and a survey
of the WasmOS repo at `/Users/zacharywhitley/git/wasmos/` conducted for
this plan (WasmOS survey summarized in §2).

Same discipline as the M4 and M5 plans: opinionated defaults everywhere,
open questions called out for user input.

---

## 1. Definition of done

Milestone 7 is done when all of the following hold:

1. `inflect.component.wasm` ships a **`wasmos-provider-manifest`
   custom section** declaring what it provides (`tegmentum:ai/speech`)
   and what it requires (`tegmentum:ai/inference`, `tegmentum:inflect/
   phonemizer`, the WASI subset it actually uses).
2. Two sibling provider components exist and ship their own manifests:
   - **`crates/inference-provider-ort/`** — provides
     `tegmentum:ai/inference` by wrapping the same `ort`-based code
     that's currently in `crates/inflect-component-host/src/host/onnx.rs`.
   - **`crates/phonemizer-provider-piper/`** — provides
     `tegmentum:inflect/phonemizer` by wrapping the same subprocess
     approach currently in `crates/inflect-component-host/src/host/
     phonemizer.rs` (or bundling `piper-phonemize` if 4.6 has
     shipped).
3. A **static `wac plug` composition** produces a single
   `inflect.composed.wasm` that has zero unresolved imports on
   `tegmentum:ai/inference` and `tegmentum:inflect/phonemizer`. The
   composed artifact still imports only WASI and (optionally)
   `host:artifact-fetch` for model bytes.
4. A native embedder in `crates/inflect-component-wasmos-host/` uses
   `wasmos-runtime` (`/Users/zacharywhitley/git/wasmos/src/lib.rs`) in
   **provision mode** (ADR-0006 §4) to instantiate `inflect.composed.wasm`
   and drive its exported `synthesize()`. This is a peer of the existing
   `crates/inflect-component-host/`, not a replacement — the vanilla
   Wasmtime path stays working for regression comparison.
5. Model artifacts (`encoder.onnx`, `decoder.onnx`, `config.json`) are
   fetched via `host:artifact-fetch@0.1.0` (content-addressed digest)
   from the WasmOS embedder, not read directly from disk by the
   provider.
6. `host:inspect` returns a coherent picture: `providers()` includes
   both new provider manifests; `provider-for("tegmentum:ai/speech")`
   returns the Inflect component; `explain(...)` on the Inflect node
   surfaces which inference and phonemizer providers the resolver
   picked. Verified via a small `inspect-dump` binary or an existing
   WasmOS integration test.
7. The end-to-end synthesis test from Milestone 4/5 (nano/CPU/seed=7 →
   MD5 `65c75c8498be18675f140118953cb406`) still produces the same
   perceptually-equivalent output through the WasmOS path. Bit-exact
   match is a stretch, not a gate.

**Non-goals for Milestone 7:**

- **Browser path via `adapter-js`.** Milestone 6 already covers the
  browser via jco + host-JS. Wiring the same composed artifact through
  `adapter-js` is a follow-up — plan §4.7 flags it.
- **Milestone 4.6** (bundling espeak-ng). Phonemizer stays a separate
  provider component; if 4.6 lands independently, its wasm-side
  bundle is what the phonemizer-provider imports.
- **A generalized WasmOS "AI service" abstraction.** M7 registers
  Inflect specifically. The pattern generalizes; the abstraction
  work waits for a second workload (arch doc Milestone 10).
- **Runtime dynamic linking** via `compose:dynlink` — see §3.2 for
  why static composition is the right shape for typed WIT.
- **A wasmos-native admission policy.** The default allow-all
  controller (`crates/controller-allow-all/`) is sufficient for M7;
  real policy is out of scope.

---

## 2. What we know about WasmOS (the short version)

Landed with a full survey; the load-bearing facts:

- **WasmOS is not a daemon.** It's a WIT contract system plus a
  resolver (`wasmos::resolver`) that runs at assembly/boot time. Once
  a composed artifact is instantiated, WasmOS is out of the hot path
  except for the surfaces the guest explicitly imports.
- **Provider registration is manifest-declared, never code-invoked.**
  A component ships a `wasmos-provider-manifest` in one of three
  carriers (custom section for `.wasm`, `package.json` field for JS,
  `[package.metadata.wasmos-provider-manifest]` block for Rust).
  The resolver reads only manifests (ADR-0001 hard rule 3).
- **The resolver is a pure function.** `(CapabilitySet,
  ProviderManifests) → one provider per interface`. Selection:
  `requires ⊆ available` → rank by `enhanced-by` → tie-break by
  `priority` → alphabetic. Fails at build/boot, **never at request
  time** (ADR-0001 hard rule 8). Milestone 7 hands it a
  well-formed input; success looks like green resolution, not a
  request-time lookup.
- **One vocabulary rule.** All capability names live in
  `wit/deps/wasmos-runtime/info.wit`'s standard-names table (~line
  20–97). `tegmentum:*` is already registered (line 90);
  **`internal:*` is not** and would violate ADR-0001 hard rule 4.
  Cheap fix: rename our `internal:inflect/phonemizer` to
  `tegmentum:inflect/phonemizer`. Both agents' Milestone 6 code
  already treats the shim as temporary; this is the natural moment.
- **The dynamic-invoke value type is primitives-only.**
  `wasmos:runtime/component-model.invoke` takes/returns a `value`
  variant limited to `v-i32/v-i64/v-f32/v-f64/v-string/v-bytes/v-null`
  (`wit/deps/wasmos-runtime/types.wit:26-34`). Our
  `variant tensor-data { float32(list<f32>) }` cannot round-trip
  through that seam. **This forces static composition via `wac plug`**
  — the caller must see Inflect's real WIT types through a typed
  link, not through the runtime.
- **`host:inspect@0.1.0` is exactly the introspection surface
  architecture.md §17 wants.** Partially built already on the operator
  side (`crates/wasmos-inspect/`). Milestone 7 doesn't build new
  introspection; it registers such that existing queries return the
  right answers.

The full survey (mental model, registration story, discovery,
capability resolution, logging/introspection, best examples, all file
paths worth reading) lives in scratch and can be re-run if the plan
needs revisiting.

---

## 3. Load-bearing decisions

### 3.1 Composition strategy — static `wac plug`

**Chosen:** static composition at build time via `wac plug`.

The dynamic runtime path (`wasmos:runtime/component-model.invoke`) is
constrained to primitive values only. Our WIT surface uses typed
variants (`tensor-data`), resources (`model`), records with lists,
etc. — none of it round-trips through the primitives-only invoke
signature. The two alternatives are (a) invent a CBOR envelope inside
`v-bytes` and reimplement the type marshalling by hand, or (b) do
`wac plug` at composition time and let the components see each other's
typed interfaces directly.

The plug path is straightforward, matches how every other WasmOS
example works (`examples/guest-continuity-counter/` is the closest
analog), preserves the typed WIT contract end-to-end, and doesn't
introduce a new marshalling layer.

Trade-off: no runtime provider swap. Choosing between ORT-native
and (hypothetical) TVM inference requires a rebuild + recompose,
not a config flip. That's fine — WasmOS's model is that provider
selection is a build/boot decision (ADR-0001 hard rule 8), not a
request-time one. The runtime-swap story is Milestone 9's problem
and it also composes at build time.

### 3.2 `internal:*` rename

**Chosen:** rename `internal:inflect/phonemizer` →
`tegmentum:inflect/phonemizer`. Add `tegmentum:inflect` to the
prefix registry if it isn't already implicit under `tegmentum:*`
(check during 7.1).

The prefix rule (ADR-0001 hard rule 4) is real and inexpensive to
comply with. The rename touches one WIT file, one `wit/world.wit`
import, the component's `Cargo.toml` metadata entry, and any Rust
references to the bindings module. Milestone 4's completion doc
§5 already noted this as a wart to fix; Milestone 7 is the
forcing function.

The alternative (register `internal:*` via a new ADR) is defensible
but heavier and buys nothing.

### 3.3 Guest world shape — actor with warm state

**Chosen:** the Inflect wrapper component exports the actor world
(`host:control-plane/{lifecycle,inspect}`) from
`examples/guest-demo-actor/`. Model bytes fetched at `init`, ORT
sessions warm between `handle` calls.

Alternative is one-shot batch: no init, no shutdown, model loaded per
call. Simpler but throws away model warmth (the M4 completion doc §4
already measured ~0.05s per session recreate; the M5 host-side session
cache fixed that on the CLI path — actor mode is how we keep the fix
under WasmOS).

`inspect` on the actor exposes lineage the same way `host:inspect`
does at the system level — matches the arch doc §17 shape.

### 3.4 Model artifact delivery

**Chosen:** `host:artifact-fetch@0.1.0` (content-addressed digest,
`blake3:` or `sha256:` prefix). Falls back to
`host:bootstrap.get-artifact("encoder-onnx")` if the embedder can't
provide artifact-fetch.

Matches architecture.md §16 §18's "artifact distribution" concern
directly. The alternative (embedder-controlled one-shot bootstrap
artifacts) is less flexible but simpler — worth keeping as a
fallback for the CLI embedder if `artifact-fetch` requires a
content-addressed store we don't have yet.

Concretely for the CLI embedder: bytes come off disk, the embedder
computes and reports the digest, the provider component gets bytes
and knows they matched. For a browser embedder later, the same
digest is fetched over the network with the same interface.

### 3.5 Backend and runtime mode

**Chosen:** `adapter-wasmtime` in **provision mode** (embedder owns
the wasmtime engine — ADR-0006 §4). Matches our existing
`crates/inflect-component-host` toolchain and lets us reuse most of
the ort wiring.

Adapter-js (adopt mode, browser/workerd) is a natural M7-follow-up
that reuses everything except the runtime driver. Deferred here.

### 3.6 Two provider components — one for inference, one for phonemization

**Chosen:** each satisfies exactly one capability. Manifests:

```json
// inference-provider-ort
{ "$schema": "wasmos-provider-manifest/v1",
  "provides": ["tegmentum:ai/inference"],
  "requires": ["wasi:io", "wasi:filesystem?"],
  "enhanced-by": ["cap:onnx-runtime"],
  "priority": 100 }

// phonemizer-provider-piper
{ "$schema": "wasmos-provider-manifest/v1",
  "provides": ["tegmentum:inflect/phonemizer"],
  "requires": ["wasi:io"],
  "enhanced-by": ["cap:espeak-ng"],
  "priority": 100 }
```

Two providers, one manifest each, both single-purpose. Matches
`crates/adapter-endive/` as a template for scoped adapters (survey
§6 item 5).

Alternative: a single "inflect-services" provider that satisfies
both. Rejected — the two providers have different alternative
implementations (a TVM inference provider would replace one; an
espeak-bundled phonemizer would replace the other), so keeping them
separate lets the resolver swap them independently in a later
milestone.

### 3.7 What DOESN'T change

- `wit/speech.wit` — Milestone 3 contract, immutable through M7.
- `wit/inference.wit` — Milestone 5 contract, immutable through M7.
- The component's `synthesize()` implementation in
  `crates/inflect-component/src/lib.rs` — no logic change; only the
  imports rename from `internal::inflect::phonemizer` to
  `tegmentum::inflect::phonemizer` bindings.
- `crates/inflect-component-host/` (the native CLI driver) — stays
  as-is. Milestone 7 adds a *sibling* WasmOS-native embedder; the
  vanilla wasmtime path remains as regression control.
- Browser demo under `web/` — unchanged by M7; the jco path doesn't
  go through WasmOS.

---

## 4. Sub-task breakdown

Six sub-tasks + a completion doc, in order. Sub-tasks 7.2 through 7.4
have real potential to fan out into parallel worktrees (§4.4).

**Status (post-execution — see [`milestone-7-completion.md`](milestone-7-completion.md)):**

| # | Status | Commit |
| --- | --- | --- |
| 7.1 | ✅ done | `cace2bc` |
| 7.2 | ✅ done | `88a27ba` (parallel worktree) |
| 7.3 | ✅ done | `5b61e5a` (parallel worktree) |
| 7.4 | ✅ done | `45539ef` (dual composition: full + partial — see completion §3) |
| 7.5 | ✅ done | `a1d353e` (uses wasmtime directly, not wasmos-runtime — see completion §3) |
| 7.6 | ✅ done | `30380fa` (off-disk manifest reader, not live host:inspect — see completion §3) |
| 7.7 | ✅ done | `a241c7a` (this plan doc update + `milestone-7-completion.md`) |

Key finding during execution: **`ort` cannot build for wasm32-wasip1**.
Consequences reshaped 7.4 (dual composition) and 7.5 (embedder still
provides inference natively). Detailed in
[`milestone-7-completion.md`](milestone-7-completion.md) §3.

### 7.1 — WIT rename + provider manifest for the Inflect component

- Rename `internal:inflect/phonemizer` → `tegmentum:inflect/phonemizer`
  in `wit/deps/inflect/inflect-shim.wit`.
- Move the file to `wit/deps/inflect/phonemizer.wit` (or leave in place
  and rename the package) and update `wit/world.wit`.
- Update `crates/inflect-component/Cargo.toml`
  `[package.metadata.component.target.dependencies]` entry.
- Update `crates/inflect-component/src/lib.rs` to import
  `bindings::tegmentum::inflect::phonemizer` instead of
  `bindings::internal::inflect::phonemizer`.
- Verify `tegmentum:*` is registered in
  `/Users/zacharywhitley/git/wasmos/wit/deps/wasmos-runtime/info.wit`
  standard-names table (survey confirmed it is, line ~90) — no ADR
  required.
- Add a `wasmos-provider-manifest` custom section to the built
  component. Practical shape:
  - Add `provider-manifest.json` sidecar to
    `crates/inflect-component/`.
  - Add a `#[link_section]` block in `src/lib.rs` (pattern:
    `crates/adapter-wasmtime/src/lib.rs:27-46`).
  - Or `[package.metadata.wasmos-provider-manifest]` in Cargo.toml
    if cargo-component + wasmos tooling supports it (verify during
    execution).
- All existing tests still pass (32 lib + 3 host + 1 e2e for the
  vanilla path).

### 7.2 — `crates/inference-provider-ort/` — WasmOS-native inference provider

- New crate. Not a plain library — a **WasmOS provider component**
  that exports `tegmentum:ai/inference` and ships a
  `wasmos-provider-manifest` custom section declaring it.
- Wraps the same `ort` code currently in
  `crates/inflect-component-host/src/host/onnx.rs`. Session cache,
  model resource lifecycle, named tensors, everything survives from
  the M5 rewrite.
- Model bytes come in via `host:artifact-fetch@0.1.0` (deferred:
  fallback to `host:bootstrap.get-artifact` per §3.4).
- `provider-manifest.json` in the crate root; `#[link_section]` embed
  in the wasm output.
- Cargo.toml uses cargo-component 0.21 + wit-bindgen-rt 0.44 (matches
  our existing crate + all wasmos guest crates per survey §7).
- Provider is single-purpose: satisfies exactly
  `tegmentum:ai/inference`.
- **Depends on 7.1** (needs the renamed WITs to build against).

### 7.3 — `crates/phonemizer-provider-piper/` — WasmOS-native phonemizer provider

- New crate. Same shape as 7.2.
- Exports `tegmentum:inflect/phonemizer` (post-rename).
- Implementation: wraps `piper-phonemize` via the same technique the
  M5 CLI host uses (subprocess or WASM sub-component — decide during
  execution).
- If Milestone 4.6 has landed by execution time, this crate can be
  the bundled espeak-ng home instead. The manifest+export shape is
  identical either way.
- **Depends on 7.1**. Fully independent of 7.2.

### 7.4 — Compose via `wac plug`

- Add a `wac plug` recipe (likely under `crates/inflect-component-wasmos-host/`
  or a repo-root `justfile`) that:
  1. Takes `inflect.component.wasm`, `inference_provider_ort.wasm`,
     `phonemizer_provider_piper.wasm`.
  2. Runs `wac plug` to produce `inflect.composed.wasm`.
- Verify with `wasm-tools component wit inflect.composed.wasm`:
  the composed artifact should export `tegmentum:ai/speech` and
  import only `wasi:*` (plus `host:artifact-fetch` from §3.4).
- **Depends on 7.1, 7.2, 7.3** — can't compose without all three.

### 7.5 — `crates/inflect-component-wasmos-host/` — the WasmOS embedder

- New crate. Rust binary that uses `wasmos-runtime` in provision mode
  to instantiate `inflect.composed.wasm`.
- Sibling of `crates/inflect-component-host/` (which stays as the
  vanilla-wasmtime regression control).
- Provides host implementations of:
  - `host:artifact-fetch@0.1.0` — reads model bytes from disk (CLI
    `--model-dir` arg), computes+returns digest, verifies on
    subsequent fetches (same digest per session).
  - The default allow-all controller
    (`crates/controller-allow-all/` from WasmOS) is registered as
    the admission policy.
- CLI shape matches `crates/inflect-component-host/`:
  `--composed <inflect.composed.wasm> --model-dir <dir> --text ...
  --seed N --output out.wav`.
- Prints inference time and MD5, same as the vanilla host.

### 7.6 — Introspection wiring + verification

- Wire `host:inspect` so `providers()` returns both new manifests and
  the Inflect one; `provider-for("tegmentum:ai/speech")` returns the
  Inflect node; `explain(...)` shows the dependency chain.
- Write a small `inspect-dump` binary (or extend the embedder with an
  `--inspect` flag) that dumps the resolved graph as JSON or plain
  text. The output should read roughly like:

  ```
  tegmentum:ai/speech
      implementation: inflect-component
      component: inflect.component.wasm
      requires:
          tegmentum:ai/inference           → inference-provider-ort
          tegmentum:inflect/phonemizer     → phonemizer-provider-piper
          wasi:io                          → host-native
          host:artifact-fetch@0.1.0        → host-native (CLI embedder)
  ```

  (Matches architecture.md §17.)
- Add one integration test: run synthesis end-to-end through the new
  embedder, verify MD5 stays within Milestone 5's tolerance band.

### 7.7 — Completion doc

- `docs/milestone-7-completion.md` in the same shape as
  `milestone-4-completion.md`, `milestone-5-completion.md`,
  `milestone-6-completion.md`.
- Update this plan doc's §4 with a status table (sub-tasks and their
  landing commits).

---

## 5. Fan-out opportunities

7.1 is prerequisite for everything. Once it lands:

- **7.2, 7.3, and 7.4 (setup only)** could fan out to three parallel
  agents. 7.4's actual composition depends on 7.2 and 7.3's artifacts,
  but the recipe/tooling for it doesn't. **Recommended:** fan out
  7.2 and 7.3 in parallel; do 7.4 sequentially in the merge phase
  since it's a one-liner once both providers exist.
- **7.5 and 7.6** are sequential — the embedder needs to exist for
  `inspect-dump` to run against.

Decision: **7.1 → (7.2 || 7.3) → 7.4 → 7.5 → 7.6 → 7.7**. Confirm
with the user before executing whether to actually fan out 7.2/7.3
or run them serially in a single big-bang commit.

---

## 6. Migration story

Two parallel driver paths coexist post-M7:

- `crates/inflect-component-host/` — vanilla wasmtime + ort; the M5
  path. Stays as-is for regression comparison.
- `crates/inflect-component-wasmos-host/` — wasmos-runtime provision
  mode; the M7 path. Same CLI shape; same output shape; runs the
  composed component through a real WasmOS stack.

Both invoke `synthesize()` on the same underlying Inflect
`crates/inflect-component/`. The M7 e2e test asserts perceptual
equivalence between the two outputs.

Deleting the vanilla path is deferred — it's the "everything works
without WasmOS" fallback and the natural place to test that the
Inflect component itself hasn't regressed independent of WasmOS
plumbing changes.

---

## 7. Testing strategy

Three tiers:

1. **Existing tests unchanged.** 32 lib + 3 host + 1 e2e in the
   vanilla path continue to pass. No regressions from the WIT
   rename or provider extraction.
2. **New wasmos-side smoke.** `crates/inflect-component-wasmos-host/
   tests/e2e.rs`: runs the standard baseline sentence through the
   composed component, MD5-compares to M5's output. Same
   tolerance-band-fallback pattern as
   `crates/inflect-component-host/tests/e2e.rs`.
3. **Introspection sanity check.** `--inspect` dump asserted to
   contain each provider and each capability edge. String-match is
   fine for now; structured assertion when the operator surface
   solidifies.

Golden vectors from earlier milestones (RNG bit-exact, normalize_text
cases) live in the shared Inflect crate and don't need to be
re-tested at the WasmOS layer.

---

## 8. Decisions (all three questions answered)

Three calls needed to be made before execution could begin. All three
went with the plan's recommendation:

1. **Composition strategy: static `wac plug` at build time.** Dynamic
   linking via `compose:dynlink` would force reimplementing our WIT
   type marshalling by hand inside a CBOR envelope; static composition
   preserves the typed contract end-to-end (§3.1).
2. **Rename to `tegmentum:inflect/phonemizer`.** `tegmentum:*` is
   already registered in WasmOS's standard-names table
   (`wit/deps/wasmos-runtime/info.wit:~90`); no new ADR needed.
   Milestone 4 completion doc §5 already flagged this as a wart;
   M7 is the forcing function (§3.2).
3. **Fan out 7.2 and 7.3.** Two parallel worktree agents; 7.4 (the
   `wac plug` step) waits for both to land and does the composition
   sequentially at merge time (§5).

Everything else — provider count and manifest shape, model artifact
delivery, backend, runtime mode, actor-vs-batch, introspection wiring
— was a call the plan makes without pre-decision.

---

## 9. Risks and unknowns

- **`wasmos-provider-manifest` custom-section byte layout.** ADR-0001
  Consequences notes the format is "stable but exact byte layout
  deferred to a follow-up ADR." Practical answer: copy verbatim from
  `crates/adapter-wasmtime/src/lib.rs`'s working example. Change if
  it doesn't work; document in the completion.
- **`host:artifact-fetch` maturity.** The WIT exists at
  `wit/deps/host-artifact-fetch/fetch.wit` (survey §7); an
  implementation on the embedder side may still be immature. Fallback
  to `host:bootstrap.get-artifact` if needed; noted in §3.4.
- **`wac plug` on cargo-component output.** The three new component
  wasms must be compatible with each other's WIT world exactly. If a
  version mismatch (wit-bindgen version, WIT syntax version) blocks
  plug, `wasm-tools component new` + hand-crafted composition is the
  escape hatch — same shape `crates/adapter-wasm-cm/` uses per survey
  §7.
- **Actor mode complexity.** The actor world is bigger than a
  one-shot batch world (init + handle + shutdown + inspect). If the
  wiring turns out heavier than expected, downgrading to batch mode
  for M7 and revisiting warmth later is defensible. Track during 7.5.
- **Cargo-component + wasmos crate publishing story.** WasmOS crates
  aren't on crates.io as far as the survey found. The Rust crates in
  our workspace will need path-dep references
  (`path = "../../wasmos/crates/..."`). Manageable but couples us to
  a specific wasmos checkout location; the CLI-embedder's Cargo.toml
  should default this to `~/git/wasmos/` and be overridable.

---

## Summary of decisions

Load-bearing choices, all recommended defaults, all overridable:

| # | Decision | Choice |
| --- | --- | --- |
| §3.1 | Composition strategy | Static `wac plug` at build time. |
| §3.2 | Rename `internal:*` | `internal:inflect/phonemizer` → `tegmentum:inflect/phonemizer`. |
| §3.3 | Guest world shape | Actor (init + handle + inspect + shutdown), warm state across calls. |
| §3.4 | Model artifact delivery | `host:artifact-fetch@0.1.0` primary, `host:bootstrap` fallback. |
| §3.5 | Backend + runtime mode | `adapter-wasmtime` in provision mode. Adapter-js browser follow-up deferred. |
| §3.6 | Provider components | Two: `inference-provider-ort`, `phonemizer-provider-piper`. Single-purpose each. |
| §5 | Execution shape | 7.1 sequential; 7.2 + 7.3 fan out (subject to user confirmation); 7.4–7.7 sequential. |
