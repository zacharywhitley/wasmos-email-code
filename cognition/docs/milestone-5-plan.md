# Milestone 5 — Inference Provider Seam Plan

Scope: docs/architecture.md Part I §18 Milestone 5 — "Introduce the
smallest useful generic inference-provider interface. Implement an ORT
Web-backed provider. Verify that the Inflect component has no direct ORT
Web dependency."

This is a plan, not the work itself. Reads on top of
[`milestone-4-plan.md`](milestone-4-plan.md),
[`milestone-4-completion.md`](milestone-4-completion.md),
[`milestone-2-decomposition.md`](milestone-2-decomposition.md), and the
provisional `wit/inference.wit` header comment (which enumerates the
problems Milestone 5 must answer).

Same discipline as the Milestone 4 plan: opinionated defaults everywhere,
open questions called out for user input, spikes named when uncertainty
warrants one.

---

## 1. Definition of done

Milestone 5 is done when all of the following hold:

1. `wit/inference.wit` declares a **real** generic interface (not
   Inflect-specific). Package `tegmentum:ai`, interface `inference`.
2. The Inflect component (`crates/inflect-component/`) imports
   `tegmentum:ai/inference` and no longer imports
   `internal:inflect/onnx-shim`. Every existing pipeline stage that
   crossed the shim now crosses the generic seam.
3. The host driver (`crates/inflect-component-host/`) implements the
   generic interface using the same `ort` crate as before. The
   `crates/inflect-component-host/src/host/onnx.rs` machinery is
   rewritten against the new WIT but keeps the ONNX Runtime bindings.
4. `wit/deps/inflect/inflect-shim.wit`'s `interface onnx-shim` is
   **deleted** (the `phonemizer` interface in the same file survives —
   different sub-task).
5. `wit/world.wit` imports only `tegmentum:ai/inference` (plus the
   phonemizer, plus the speech export). No more
   `internal:inflect/onnx-shim` import.
6. Every existing test passes unchanged: 32 lib + 3 host + 1 e2e.
   The end-to-end WAV output is length- and sample-count-identical to
   Milestone 4's, and MD5 either matches Milestone 4's exactly (if
   nothing behavioral changed) or lands within the same ~1.6% sample
   diff / ≤2 int16 amplitude tolerance already tracked in
   [`milestone-4-completion.md`](milestone-4-completion.md) §4.

The acceptance test from architecture.md Part I §11:

> Application: unchanged. WIT speech API: unchanged. Inflect semantic
> behavior: unchanged. Inference provider: replaced.

For Milestone 5 the "replaced" is Inflect-specific-shim → generic
interface; the provider IMPLEMENTATION (native ONNX Runtime) is the
same. Milestone 9 tests the same acceptance criterion against a *truly
different* provider (TVM/AOT).

**Non-goals for Milestone 5:**

- **Performance improvement.** Milestone 5 fixes the abstraction, not
  the boundary cost. The value-based `list<u8>` tensor path is
  explicitly chosen for simplicity; resource-based tensors are §3.1
  future work.
- **Fixing the phonemizer shim.** That's Milestone 4 sub-task 4.6.
  `internal:inflect/phonemizer` stays as-is.
- **Model caching at the component level.** Provider caches internally;
  component still calls `load()` per synthesis for now.
  [`milestone-4-completion.md`](milestone-4-completion.md) §6 flags a
  proper fix.
- **Model introspection.** The component still knows Inflect-specific
  shapes (encoder/decoder input/output names, `noise_scale_w`
  conditional). Introspection lands when a second workload arrives
  and forces the abstraction.
- **Browser integration** (Milestone 6), **WasmOS integration**
  (Milestone 7), **JavaScript elimination** (Milestone 8), **alternative
  provider** (Milestone 9).

---

## 2. Language and tooling

No changes from Milestone 4. Rust + cargo-component + wit-bindgen for the
component; wasmtime + ort for the host. Same version pins.

The known warts from Milestone 4 still apply and don't need re-solving:

- `cargo test -p inflect-component --lib` must run *after*
  `cargo component build --release -p inflect-component` or bindings
  regeneration lags.
- `PKG_CONFIG_PATH= PKG_CONFIG_LIBDIR=` for the host build to avoid
  Homebrew's onnxruntime pkg-config file breaking the ort link path.
  (**Update:** `LIBONNXRUNTIME_NO_PKG_CONFIG=1` is the cleaner
  single-var alternative adopted in the M10.6 hygiene round; the
  two-var form still works.)

Both belong in a README dev section (still not written) and are
orthogonal to Milestone 5.

---

## 3. WIT design — the load-bearing part

The interface has to accommodate what Milestone 4 discovered about
Inflect (from
[`milestone-4-completion.md`](milestone-4-completion.md) §2 and the
current `wit/deps/inflect/inflect-shim.wit`):

- Two ONNX graphs per model (encoder, decoder), called in sequence with
  component-side work between them.
- Named inputs, one of them (`noise_scale_w`) optionally absent from
  the graph.
- Application-level config (`sampling_rate`, `add_blank`,
  `inter_channels`) that lives alongside the graphs but isn't part of
  them.
- Value-based tensor passing is the current shim's shape; Milestone 5
  doesn't need to improve on it, just generalize it.

### 3.1 Tensor representation — the biggest single choice

**Chosen for Milestone 5:** value-based, typed variant.

```wit
variant tensor-data {
    float32(list<f32>),
    float16(list<u16>),
    int32(list<s32>),
    int64(list<s64>),
    uint8(list<u8>),
    int8(list<s8>),
}

record tensor {
    shape: list<u32>,
    data: tensor-data,
}
```

**Alternatives considered:**

| Option | Pro | Con |
| --- | --- | --- |
| **Typed variant (chosen)** | Type-safe at the WIT layer, no bytes-to-typed reinterpretation on either side. Discriminator adds one byte per tensor — negligible. | No performance improvement over the current shim (still full canonical-ABI copies per call). |
| Byte buffer + `element-type` enum | What the current placeholder `wit/inference.wit` uses. Marginally simpler. | Requires safe reinterpretation on both sides. The typed-variant is the same size and safer. |
| **Resource-based tensor** (`resource tensor { constructor(...); write-*; read-*; }`) | Enables future zero-copy passthrough between chained `invoke` calls (`invoke(model, [encoder_out_handle])` without reading it in between). | Non-trivial lifecycle. **Doesn't help Inflect specifically** — the component *always* reads the encoder outputs to do RNG-based z_p construction. Also the wrong shape for a value-in/value-out mental model that most callers will start with. |
| Hybrid (resources for large, values for scalars) | Best of both worlds in theory. | Two APIs for one job. Complexity without a caller who needs it. |

The resource option is *the* future perf work — architecture.md Part II
§25 specifically warns that repeated `list<f32>` calls "may destroy
performance through repeated canonical ABI copying." Milestone 5's
choice defers that fight until we have benchmarks proving it matters
for a real workload. In the meantime, the interface is designed so
resource-based tensors can be added as a *second* tensor path without
breaking the value-based one.

**Sizing sanity check** (from
[`milestone-2-decomposition.md`](milestone-2-decomposition.md) analysis):
per Inflect chunk on nano, the crossings are ~800 KB total (encoder
outputs 3 × 100 KB up, z_p 100 KB down, waveform 300 KB up, scalars).
Multi-chunk takes multiply that. For the current CLI driver that's
tolerable; for a browser at 60 fps it would not be. Deferring is
defensible; hiding it would not be. Recorded as a §6 risk.

### 3.2 Model bundle + graph names

**Chosen:** one `model` resource covers **multiple named graphs**.
Callers `invoke(model, graph_name, inputs) -> outputs`.

Reasoning: Inflect's encoder and decoder aren't independently useful —
they're two halves of one operation. Making them two separate `model`
resources would require the caller to load both, coordinate them, and
duplicate metadata queries. Making the model own multiple graphs
matches how real deployment bundles typically ship (a directory of
`.onnx` files plus a manifest) and matches architecture.md Part II §13's
"model package" concept for Milestone 7.

```wit
resource model {
    /// Names of the graphs this model exposes. For Inflect: ["encoder", "decoder"].
    graphs: func() -> list<string>;

    /// Bytes of a named metadata blob. Convention: "config.json" for
    /// the model's application config, other keys reserved for future
    /// use (labels, tokenizer, provenance, ...).
    metadata: func(key: string) -> option<list<u8>>;
}

load: func(name: string) -> result<model, inference-error>;
```

`load(name)` takes a string identifier (`"inflect-nano"`,
`"inflect-micro"`, etc.). The provider is responsible for resolving
the name to whatever bytes are needed — for the CLI driver that's a
filesystem path passed in via `--model-dir`, later WasmOS artifact
service (§6).

The `metadata("config.json")` call is what replaces the shim's
`get-model-config`. The component parses config.json itself using the
existing `crates/inflect-component/src/config.rs` — one code path for
config, whether the JSON came from disk or from an artifact service.

### 3.3 `invoke` signature

**Chosen:** by-name inputs and outputs.

```wit
record named-tensor {
    name: string,
    value: tensor,
}

invoke: func(
    model: borrow<model>,
    graph: string,
    inputs: list<named-tensor>,
) -> result<list<named-tensor>, inference-error>;
```

Named passing matches ONNX's own model convention (`session.run({tokens:
..., lengths: ...})`), lines up with what JavaScript's `onnxruntime-web`
already does, and doesn't force callers to know input ordering. The
alternative (positional `list<tensor>`) is smaller-typed but leaks the
model's argument order into every call site.

**Optional inputs handled at the caller level.** The Inflect encoder
takes `noise_scale_w` only when `use_sdp` is true. The generic
interface doesn't need special sugar for optional inputs — the
component simply builds the `inputs` list conditionally (already the
Rust pattern in `synthesize_impl`). If the graph doesn't declare an
input and the caller sends it, the provider errors (see §3.5); if the
graph declares it and the caller omits it, likewise. **The
`has-noise-scale-w` fixture from the shim's `model-config` goes away**
— the component instead queries which inputs the graph accepts:

```wit
input-names: func(model: borrow<model>, graph: string) -> list<string>;
```

Small enough to include in Milestone 5 and directly maps to
`onnxruntime`'s `session.inputs` — Inflect's `has_noise_scale_w`
check becomes `input_names.contains(&"noise_scale_w")`, exactly the
JavaScript pattern from `inflect.worker.js:141-144`.

### 3.4 Model lifecycle

The provider caches sessions across `load(name)` calls for the same
`name`. Dropping the `model` resource on the guest side does NOT force
the provider to unload — the provider is free to keep the session
warm for the next load. Naming Milestone 7 as the eventual owner of
explicit lifecycle (`unload`, resource-limit-based eviction).

This is a behavioral note, not a WIT change. The current shim reloads
per `synthesize()` call and takes ~0.05s per load (fresh ORT session
creation). Fixing that is a host-side change with no WIT implication.

### 3.5 Errors

**Chosen:** small variant with string payloads, extendable in place.

```wit
variant inference-error {
    /// Provider couldn't find the named model.
    model-not-found(string),
    /// The named graph doesn't exist on this model.
    unknown-graph(string),
    /// One of the inputs was wrong (name unknown to the graph, shape
    /// mismatch, dtype mismatch, missing required input, ...).
    invalid-input(string),
    /// The provider ran the graph but the runtime raised an error.
    execution-failed(string),
    /// The provider doesn't support something the caller asked for
    /// (an element-type it doesn't handle, a specific optimization
    /// hint, ...).
    unsupported(string),
}
```

Same discipline as `wit/speech.wit`'s `speech-error` (per
[`milestone-3-speech-wit.md`](milestone-3-speech-wit.md) §4): coarse
variants + string payloads. Grow only when a concrete caller needs to
branch on a specific case.

### 3.6 The full WIT, sketched

Putting §3.1–§3.5 together:

```wit
package tegmentum:ai;

/// Generic inference-provider seam. Callers request named models and
/// invoke named graphs on them with named tensors. The interface
/// intentionally says nothing about ONNX, TVM, wasi:nn, or any
/// specific runtime.
///
/// Tensor representation is value-based (list<T> variants). Resource-
/// based tensors for zero-copy passthrough are a future addition —
/// they can be added as a second tensor path without breaking value-
/// based callers. See docs/milestone-5-plan.md §3.1.
interface inference {
    resource model {
        graphs: func() -> list<string>;
        input-names: func(graph: string) -> list<string>;
        metadata: func(key: string) -> option<list<u8>>;
    }

    variant tensor-data {
        float32(list<f32>),
        float16(list<u16>),
        int32(list<s32>),
        int64(list<s64>),
        uint8(list<u8>),
        int8(list<s8>),
    }

    record tensor {
        shape: list<u32>,
        data: tensor-data,
    }

    record named-tensor {
        name: string,
        value: tensor,
    }

    variant inference-error {
        model-not-found(string),
        unknown-graph(string),
        invalid-input(string),
        execution-failed(string),
        unsupported(string),
    }

    load: func(name: string) -> result<model, inference-error>;

    invoke: func(
        model: borrow<model>,
        graph: string,
        inputs: list<named-tensor>,
    ) -> result<list<named-tensor>, inference-error>;
}
```

Notice `input-names` is a method on the `model` resource, taking the
graph name. Same for `graphs()` and `metadata()`. The resource's
methods share its lifetime; the caller borrows a `&model` through the
`borrow<model>` handle.

---

## 4. Sub-task breakdown

Six sub-tasks. Each is intended to be one PR / one commit's worth of
work, with 5.1's design decisions frozen before any code is written.

### Execution status (post-milestone)

| Sub-task | Status | Commit |
| --- | --- | --- |
| 5.1 — WIT rewrite | Landed | `73546b6` (big-bang) |
| 5.2 — Host generic implementation | Landed | `73546b6` (big-bang) |
| 5.3 — Component rewire | Landed | `73546b6` (big-bang) |
| 5.4 — Shim deletion | Landed | `73546b6` (big-bang) |
| 5.5 — Verification | Passed | Bit-exact MD5 match against Milestone 4; see `milestone-5-completion.md` §4. |
| 5.6 — Completion doc | Landed | `docs: close out Milestone 5 (sub-task 5.6)` |

The big-bang migration from plan §5 held together as intended:
5.1 + 5.2 + 5.3 + 5.4 in one commit, followed by 5.6 as this doc.

### 5.1 — WIT: replace the placeholder `wit/inference.wit`

- Rewrite `wit/inference.wit` with the shape from §3.6.
- Delete `wit/deps/inflect/inflect-shim.wit`'s `interface onnx-shim`
  block. Keep the `phonemizer` interface (Milestone 4.6's problem).
  If the `phonemizer` is the only interface remaining, the package
  and file can stay under `wit/deps/inflect/`.
- Update `wit/world.wit` to import `tegmentum:ai/inference` (not
  `internal:inflect/onnx-shim`). Keep the `internal:inflect/phonemizer`
  import.
- Update the `[package.metadata.component.target.dependencies]` entry
  in `crates/inflect-component/Cargo.toml` — the `internal:inflect`
  dependency stays (needed for phonemizer) but its purpose comment
  gets rewritten.
- Verify: `cargo component build --release -p inflect-component`
  succeeds; `wasm-tools component wit …` reports the new imports.

**Nothing Rust-facing yet** — 5.1 is WIT + config only. Rust still
compiles because the component's `synthesize_impl` doesn't reference
the shim types until 5.2 (and cargo-component's tree-shaking hides the
mismatch until then). Actually — this is a lie: the current
`synthesize_impl` DOES reference `bindings::internal::inflect::onnx_shim`.
The Rust build will break. 5.1 either goes to a broken-Rust
intermediate state (bad) or does the WIT + a minimal Rust stub
returning `Err(unsupported)` (fine). Prefer the second.

### 5.2 — Host: implement the generic interface

- Rewrite `crates/inflect-component-host/src/host/onnx.rs` and
  `src/host/mod.rs` against the new WIT. Same `ort` code, different
  glue.
- `Model` host state now holds a map of `graph_name -> Session` plus
  the config-file bytes for the `metadata` accessor.
- `load(name)` maps names to model directories (same
  `--model-dir` CLI arg for now; the mapping from name to path can
  be a small in-memory table hardcoded to `nano` and `micro`).
- `invoke(model, graph, inputs)` looks up the session by graph name
  and calls `session.run(inputs)` with the tensor conversions done
  via the new `tensor-data` variant.
- Host still caches sessions across calls (a real change from the
  shim, which loaded per call).

### 5.3 — Component: rewire `synthesize_impl` against the new interface

- Update `crates/inflect-component/src/lib.rs` to use
  `bindings::tegmentum::ai::inference::*` instead of the shim.
- Model loading: `inference::load("inflect-nano")`. The hardcoded name
  stays until Milestone 7.
- Config: `model.metadata("config.json")` → `config::ModelConfig::from_json`.
  Same code path as the current 4.3 parser; no changes to `config.rs`.
- Optional inputs: `let inputs = model.input_names("encoder");` →
  conditionally include `noise_scale_w` if in the list. Deletes the
  `cfg.has_noise_scale_w` field from the code path.
- Encoder call: build a `Vec<named-tensor>` for `{tokens, lengths,
  length_scale, noise_scale_w?}`, `invoke("encoder", inputs)`, unpack
  the returned tensors by name.
- Decoder call: same pattern for `{z_p, y_mask}` → waveform.

### 5.4 — Delete the shim

- Remove the `onnx-shim` interface from
  `wit/deps/inflect/inflect-shim.wit`.
- If nothing else remains in `wit/deps/inflect/`, the whole directory
  can go — but the `phonemizer` interface still lives there, so it
  probably stays.
- Grep the repo for `onnx-shim` / `onnx_shim` / `ModelKind` / any
  other shim leftovers; excise.

### 5.5 — Verification

- All 32 lib tests unchanged and passing.
- All 3 host tests unchanged and passing.
- The 1 e2e test either:
  - Produces the same MD5 as Milestone 4 (`65c75c84…`) — expected,
    since we're using the same ort version and doing the same math;
  - Or lands within the existing tolerance band (same length, same
    sample count, ≤1.6% samples differ by ≤2/32768). Anything worse
    is a bug and gets fixed before commit.
- New host CLI test: run the same command from
  [`milestone-4-completion.md`](milestone-4-completion.md) §4 and
  compare the MD5. Log it in the completion doc regardless of match.

### 5.6 — Completion doc

- Write `docs/milestone-5-completion.md` in the same shape as
  `milestone-4-completion.md`.
- Update the plan doc's §4 with a status table (same pattern as
  milestone-4-plan.md now has post-execution).

---

## 5. Migration story: how to swap without breaking

The component's `synthesize()` export must not regress. Two options:

- **Big-bang** — sub-tasks 5.1, 5.2, 5.3, 5.4 all in one commit or
  tightly coupled series. Component and host update in lockstep.
  Fewest broken intermediate states. Biggest commit.
- **Additive** — leave `internal:inflect/onnx-shim` in place while
  `tegmentum:ai/inference` lands alongside. Component uses the new
  interface, host implements both temporarily. Delete the shim last.
  More commits, no broken intermediates.

**Chosen:** big-bang. Reasoning: the additive approach requires the
host to implement both interfaces, which is duplicated glue code
that would be deleted immediately after. The Rust component's Guest
impl calls exactly one interface at a time. Big-bang means one commit
with concurrent changes to WIT, host, and component — easier to
review as a single unit, easier to bisect, and no dead-code interval.

The commit will be big (probably 500–1000 line diff), but it's a
mechanical rewrite: no logic changes, just glue-code changes. Similar
in shape to the Milestone 3 speech.wit revision — a coordinated
rewrite of related files, not new design.

---

## 6. Risks and open questions

Three risks, none blocking:

- **wit-bindgen may not generate the resource-method binding shape we
  want.** The `resource model { graphs: func(); … }` syntax is
  standard WIT, but wit-bindgen's Rust output for resource methods
  has historically been awkward (associated functions vs. methods on a
  wrapper type). If it produces something painful, a fallback is to
  make `graphs`, `input-names`, `metadata` top-level functions taking
  `borrow<model>`. Same semantics, marginally worse ergonomics.
  Discover during 5.1.
- **`ort`'s `graphs`/`input-names` mapping to real ONNX metadata is
  straightforward, but its output tensor extraction returns a
  `DynValue` that has to be cast to the expected tensor type**.
  Milestone 4's host already handles this for two hardcoded tensor
  shapes; Milestone 5 has to generalize it. Should not be hard;
  worst case is an exhaustive match on `tensor-data` variants when
  packing/unpacking.
- **Metadata blob key naming**. `"config.json"` is my recommendation,
  but "config" or "manifest" or something else could win. Not
  load-bearing — the component and host agree on the string; no
  external consumer cares. Just pick one.

Two decisions (both went with the plan's recommendation):

1. **Tensor representation: typed variant.**
   `variant tensor-data { float32(list<f32>), … }`. Type-safe at the
   WIT layer; no bytes-to-typed reinterpretation on either side.
   Same size as the byte-buffer alternative modulo a one-byte
   discriminator.
2. **Model resource: one bundle covering multiple graphs.**
   `resource model { graphs, input-names, metadata }` +
   `invoke(model, graph, inputs)`. Matches Milestone 7's package
   concept and Inflect's actual usage; per-graph would have forced
   caller-side coordination that no single-graph model needs.

Everything else was a call the plan makes without pre-decision.

---

## 7. Testing strategy

Same tiers as Milestone 4 (`milestone-4-plan.md` §9):

1. **Rust unit tests** — no additions expected. The existing pure-
   function tests don't touch the inference boundary.
2. **Host unit tests** — the WAV writer tests carry over unchanged. If
   the tensor conversion in `onnx.rs` warrants isolated tests, add
   them.
3. **Integration tests** — the existing `e2e.rs` runs unchanged (its
   `--model-dir /Users/…/nano` argument doesn't care whether the
   internal seam is `onnx-shim` or `tegmentum:ai/inference`). If MD5
   matches Milestone 4's, log it; if it lands within tolerance, log
   the diff.

No new test files strictly needed. If sub-task 5.2 or 5.3 introduces a
subtle bug the existing tests don't catch, the immediate fix is
adding coverage right there rather than plumbing new suites.

---

## 8. Reference

- `wit/deps/inflect/inflect-shim.wit` — the shim being replaced. Every
  function and record on `onnx-shim` maps to something in the new
  interface (encoder/decoder → graph names; model-config → metadata +
  input-names; encoder-out → generic `invoke` return).
- `crates/inflect-component/src/lib.rs`
  (function `synthesize_impl`) — the caller being migrated. Line-by-
  line rewrite target.
- `crates/inflect-component-host/src/host/onnx.rs` — the ort-facing
  host code being generalized. Session management + tensor conversion
  survive; the wasmtime bindgen glue rewrites.
- `docs/milestone-4-completion.md` §4 — baseline numbers Milestone 5
  must match or beat (perceptual equivalence, not bit-exact).

---

## Summary of decisions

Load-bearing choices, all recommended defaults, all overridable:

| # | Decision | Choice |
| --- | --- | --- |
| §3.1 | Tensor representation | Value-based typed variant. Resource-based deferred. |
| §3.2 | Model shape | One `model` per bundle; multiple named graphs per model. |
| §3.3 | Invoke inputs/outputs | Named `list<named-tensor>`, not positional. |
| §3.3 | Optional graph inputs | Caller checks `input_names(graph)` and includes conditionally. |
| §3.4 | Model lifecycle | Provider caches; guest resource drop doesn't force unload. |
| §3.5 | Errors | Five coarse variants + string payloads. |
| §5 | Migration | Big-bang single commit for 5.1–5.4. |
