# Milestone 5 — Completion

Scope: reconciles `docs/milestone-5-plan.md`. Written after the big-bang
commit covering sub-tasks 5.1 through 5.4 landed and verification (5.5)
passed. Sub-task 5.6 is this document.

Reads on top of the earlier docs:

- [`milestone-3-speech-wit.md`](milestone-3-speech-wit.md)
- [`milestone-4-plan.md`](milestone-4-plan.md)
- [`milestone-4-completion.md`](milestone-4-completion.md)
- [`milestone-5-plan.md`](milestone-5-plan.md)

---

## 1. Status

Milestone 5 is complete. All six sub-tasks landed:

- 5.1 through 5.4 in one big-bang commit (`feat: replace onnx-shim with
  tegmentum:ai/inference`).
- 5.5 is the verification below; every gate held.
- 5.6 is this doc plus the plan-doc §4 status-table update.

Definition-of-done from `milestone-5-plan.md` §1, checked against
what actually shipped:

| Gate | State |
| --- | --- |
| 1. `wit/inference.wit` declares a **real** generic interface — package `tegmentum:ai`, interface `inference`. | Held. See §2.1. |
| 2. Inflect component imports `tegmentum:ai/inference` and no longer imports `internal:inflect/onnx-shim`; every pipeline stage that crossed the shim now crosses the generic seam. | Held. See §2.3. |
| 3. Host implements the generic interface via `ort`. `crates/inflect-component-host/src/host/onnx.rs` is rewritten against the new WIT but keeps the ONNX Runtime bindings. | Held. See §2.2. |
| 4. `wit/deps/inflect/inflect-shim.wit`'s `interface onnx-shim` is deleted; `phonemizer` interface survives. | Held. See §2.1. |
| 5. `wit/world.wit` imports only `tegmentum:ai/inference` (plus phonemizer, plus speech export). | Held. See §2.1. |
| 6. Every existing test passes unchanged (32 lib + 3 host + 1 e2e); e2e MD5 matches Milestone 4's or lands within tolerance. | Held. **Bit-exact MD5 match against Milestone 4** — `65c75c8498be18675f140118953cb406`. See §4. |

The plan's acceptance criterion from architecture.md Part I §11
(application unchanged, WIT speech API unchanged, Inflect semantic
behavior unchanged, inference provider replaced) is satisfied.
"Replaced" for this milestone means Inflect-specific-shim →
generic interface; the ORT backend under the hood is the same
version. Milestone 9's test against a truly-different backend (TVM/AOT)
is unchanged.

Non-goals from plan §1 all remained out of scope:

- No performance work (§3.1 explicitly deferred resource-based tensors).
- No phonemizer changes (§4.6 territory).
- No component-side model caching (host caches; still one `load()` per
  synthesize call from the guest side).
- No model introspection beyond the graph's declared inputs.
- No browser (M6), WasmOS (M7), JS elimination (M8), or alternative
  provider (M9) work.

---

## 2. What landed, section by section

One commit — `feat: replace onnx-shim with tegmentum:ai/inference
(Milestone 5.1-5.4)` — 692 insertions, 576 deletions across 13 files.
Mechanical in shape as the plan §5 predicted; the entire diff is
glue-code, not logic changes.

### 2.1 — WIT surface (5.1)

**`wit/inference.wit` — rewritten.** Package `tegmentum:ai`,
interface `inference`. Contents match plan §3.6 verbatim:

- `resource model` with three methods: `graphs() -> list<string>`,
  `input-names(graph: string) -> list<string>`, `metadata(key: string)
  -> option<list<u8>>`. Serves as the model bundle covering multiple
  named graphs plus any application-level metadata.
- `variant tensor-data { float32(list<f32>), float16(list<u16>),
  int32(list<s32>), int64(list<s64>), uint8(list<u8>), int8(list<s8>) }`
  paired with `record tensor { shape: list<u32>, data: tensor-data }`.
  Typed variant so neither side does bytes-to-typed reinterpretation.
- `record named-tensor { name: string, value: tensor }` used as
  `list<named-tensor>` on both sides of `invoke`.
- `variant inference-error` with five variants: `model-not-found`,
  `unknown-graph`, `invalid-input`, `execution-failed`, `unsupported`,
  all with string payloads.
- Top-level `load: func(name: string) -> result<model, inference-error>`
  and `invoke: func(model: borrow<model>, graph: string, inputs:
  list<named-tensor>) -> result<list<named-tensor>, inference-error>`.

Long doc-comment lives on the `interface` declaration per the M4
lesson (nothing above `package ...;`).

**`wit/deps/inflect/inflect-shim.wit` — `onnx-shim` deleted.** The
`phonemizer` interface stays (Milestone 4.6's problem). While in the
file, the doc-comment stacking wart from
[`milestone-4-completion.md`](milestone-4-completion.md) §5 was
cleaned up: one clean doc-comment now sits above `interface
phonemizer`, no orphaned onnx-shim comment left behind.

**`wit/world.wit` — updated.** Imports `inference` and
`internal:inflect/phonemizer`; exports `speech`. World doc-comment
rewritten to reflect that the ad-hoc shim is gone.

**`crates/inflect-component/Cargo.toml` — updated.** The
`[package.metadata.component.target.dependencies]` entry for
`internal:inflect` stays (still needed for the phonemizer) but the
comment above it now notes that this entry is purely for the phonemizer
and disappears when 4.6 lands.

### 2.2 — Host rewrite (5.2)

**`crates/inflect-component-host/src/host/onnx.rs` — rewritten**
against the new WIT. Same `ort` calls (`Session::builder()`,
`commit_from_file`, `session.run(inputs)`, `try_extract_tensor::<T>()`);
different glue.

Key design points:

- `LoadedModel` now holds `sessions: HashMap<String, Session>`
  (keyed by `"encoder"` / `"decoder"`) plus the raw `config_bytes`.
  The Milestone 4 `encoder`/`decoder`/`config` triple + a derived
  `has_noise_scale_w` bool is now a map lookup + a call into the
  session's declared inputs.
- Tensor conversion is a pair of functions
  (`generic_to_ort_value`, `ort_value_to_generic`) that pattern-match
  the `tensor-data` variant. **Float32 and Int64 are wired up in
  both directions** — those cover Inflect's full input surface
  (tokens/lengths i64; length_scale, noise_scale_w, z_p, y_mask f32)
  and its full output surface (m_p_expanded, logs_p_expanded, y_mask,
  waveform all f32). **Float16, Int32, Uint8, and Int8 return
  `Err(unsupported)`** — no caller needs them for Milestone 5.
- `invoke(model, graph, inputs)` looks up the session by graph name,
  validates that every named input is declared by the graph
  (cleaner error than ort's default), converts inputs, runs, converts
  outputs.

**`crates/inflect-component-host/src/host/mod.rs` — rewritten.**
The `bindgen!` macro now maps `tegmentum:ai/inference/model` to a
new lightweight `ModelHandle { name: String }` type, not directly
to `LoadedModel`. The heavyweight sessions live in
`HostState::model_cache: HashMap<String, LoadedModel>`. This is the
one meaningful behavioral change vs. Milestone 4:

- The host caches sessions across `load(name)` calls with the same
  name. First `load` populates the cache; second `load` returns
  instantly.
- Guest-side resource drop (`HostModel::drop`) only removes the
  handle from the resource table; the cached model stays warm for
  the next `load(name)`. This matches the plan §3.4 lifecycle note.
- `load(name)` accepts `"inflect-nano"` or `"inflect-micro"` and
  serves both out of `--model-dir` (the CLI decides which model is
  under it). Any other name errors with `model-not-found`.

`inf::HostModel` trait provides the resource methods —
`graphs`, `input_names`, `metadata`, `drop`. wit-bindgen's wasmtime
output for resource methods was clean; the plan §6 fallback (moving
these to top-level functions taking `borrow<model>`) was not needed.
`input_names` for an unknown graph returns an empty list at the WIT
level (the interface has no fallible signature for it) — a caller
that then tries to `invoke` the unknown graph gets a proper
`unknown-graph` error.

**`crates/inflect-component-host/src/lib.rs`,
`src/main.rs`, `tests/e2e.rs` — updated.** `ModelKind` is gone; the
CLI no longer takes `--model-kind`. `SynthesisRequest` loses the
`model_kind` field. `HostState::new` takes only `model_dir`. The e2e
test skips `model_kind: ModelKind::Nano`.

**`crates/inflect-component-host/src/config.rs` — deleted.** The host
no longer parses `config.json`; the component reads it via
`model.metadata("config.json")` and parses with the existing
`crates/inflect-component/src/config.rs`. One code path for config,
whether the JSON came from disk or from an artifact service later.

### 2.3 — Component rewire (5.3)

**`crates/inflect-component/src/lib.rs` — rewritten** to call the
new inference interface. Roughly line-for-line the same shape as
Milestone 4, with:

- `inf::load(MODEL_NAME)` (hardcoded `"inflect-nano"`) replaces
  `shim::load_model(ModelKind::Nano)`.
- Config comes from `model.metadata("config.json")` fed into the
  existing `ModelConfig::from_json`. Missing-metadata surfaces a
  clean error.
- `has_noise_scale_w` is now derived from
  `model.input_names("encoder")` — the graph is authoritative. The
  old `cfg.has_noise_scale_w` field on the shim's `model-config` is
  gone.
- Encoder call builds a `Vec<NamedTensor>` for tokens (int64 shape
  `[1, N]`), lengths (int64 shape `[1]`), length_scale (f32 scalar,
  empty shape), and optionally noise_scale_w (f32 scalar). Calls
  `inf::invoke(&model, "encoder", &inputs)` and pulls
  `m_p_expanded`, `logs_p_expanded`, `y_mask` out of the returned
  `Vec<NamedTensor>` by name. Frame count comes from the returned
  tensor's `shape.last()` instead of a dedicated `frame-count: u32`
  field.
- Decoder call: same pattern for `z_p` (f32 shape `[1, C, T]`) and
  `y_mask` (f32 shape `[1, 1, T]`); waveform pulled out by name.

Every pipeline stage that stays in the component (normalize,
phonemize overrides, tokenize, add_blank, RNG, z_p, edge fade,
boundary pause, concat, clamp) is untouched. All 32 lib tests pass
unchanged; the tensor-plumbing rewrite doesn't affect anything the
tests cover.

`ModelConfig::use_sdp` is kept in `crates/inflect-component/src/config.rs`
even though the pipeline no longer consults it. The graph's declared
inputs are authoritative for the `noise_scale_w` decision; `use_sdp`
stays purely for hypothetical future consumers. It's harmless.

### 2.4 — Leftover deletion (5.4)

Grep-swept the worktree for `onnx-shim`, `onnx_shim`, `OnnxShim`,
`ModelKind`, `EncoderOut`, `InferencePlaceholderModel`,
`HostModelConfig`, `model_kind_hint`. Only remaining references are:

- `docs/milestone-4-completion.md` and `docs/milestone-4-plan.md` —
  historical documentation, correctly describes what used to exist.
- `docs/milestone-5-plan.md` — this milestone's plan doc, correctly
  describes what's being replaced.
- `wit/world.wit`'s doc-comment — one sentence noting that the shim
  is gone.
- `crates/inflect-component/src/lib.rs` — a local `has_noise_scale_w`
  variable name (unrelated to the shim's field of the same name).

---

## 3. Deviations from the plan

None material. The plan's chosen defaults all held up:

- Big-bang migration (§5) landed in one commit as expected.
- Typed tensor variant (§3.1) worked without needing the resource-
  based tensor fallback.
- Model bundle with multiple graphs (§3.2) mapped cleanly to
  `sessions: HashMap<String, Session>`.
- Named inputs/outputs (§3.3) — the `input-names` method replaces
  `has-noise-scale-w` exactly as sketched.
- Provider-caches-sessions lifecycle (§3.4) — implemented via
  `HostState::model_cache`.
- Coarse error variants (§3.5) — the five variants are enough for
  every error the host actually raises.

Small trade-off flagged in the plan §6 that also held: wit-bindgen
resource-method bindings on both the guest and host sides came out
clean — no need to fall back to top-level functions taking
`borrow<model>`.

Two minor implementation details worth naming:

1. **`input_names` for unknown graphs returns empty at the WIT
   level, not an error.** The `input-names` signature is
   `func(graph: string) -> list<string>`, not `result<list<string>,
   error>`. Callers that ask about a nonexistent graph get `[]`
   back; the follow-up `invoke` on the same graph then surfaces
   the proper `unknown-graph` error. The trade-off is called out
   at the impl site; making `input-names` fallible was doable but
   noisier than warranted for the single caller that exists.
2. **Model name whitelist.** The host recognizes only
   `"inflect-nano"` and `"inflect-micro"`; any other name errors
   with `model-not-found`. This is a placeholder for Milestone 7's
   real artifact-service resolution; the whitelist keeps a
   misconfigured caller from silently synthesizing with the wrong
   model, at the cost of tying the host slightly closer to
   Inflect's naming than the interface itself requires.

---

## 4. Baseline reconciliation

### Numerical

Same run as Milestone 4:
`text = "A small voice can still have something meaningful to say."`,
`seed = 7`, `speed = 1.0`, `variation = 0.667`, model = nano, CPU.

| | Milestone 4 | Milestone 5 |
| --- | --- | --- |
| File size | 155,692 bytes | 155,692 bytes |
| Sample count | 77,824 | 77,824 |
| Sample rate | 24,000 Hz | 24,000 Hz |
| Channels | 1 | 1 |
| MD5 | `65c75c8498be18675f140118953cb406` | `65c75c8498be18675f140118953cb406` |
| Steady-state inference | ~0.34s | ~0.26s |

**Bit-exact MD5 match** against Milestone 4. This was the expected
outcome: same ONNX Runtime version (`ort` 2.0-rc.10 → onnxruntime
1.22), same graph inputs, same math on the component side. The
tensor plumbing changed shape, not content.

The still-present divergence against the Node CLI baseline
(`c997b90578b41eb7b7e4257ca5d0f056` — 1.6% samples differ by ≤2 on
i16) is unchanged from Milestone 4 and has the same cause: ONNX
Runtime version drift (1.22 vs 1.27). Fixing that is not a
Milestone 5 concern.

### Timing

0.26s vs. 0.34s in Milestone 4 = ~0.08s faster on the same sentence.
Two contributing changes:

- **Session caching.** Milestone 4 called `Session::builder()...
  commit_from_file` inside `load_model` on every synthesize
  invocation. Milestone 5 caches the loaded model across `load(name)`
  calls with the same name in `HostState::model_cache`. The plan §3.4
  budgeted ~0.05s per load; this looks about right.
- **Small ORT API delta.** The Milestone 4 path used `ort::inputs!`
  macros with borrowed `TensorRef`s where possible; Milestone 5
  builds owned tensors and pushes them into a
  `Vec<(Cow<str>, SessionInputValue)>` for `Session::run`. Both go
  through the same underlying ORT call; the wrapper cost differs
  slightly. The MD5 confirming bit-exactness means no math changed,
  so any timing delta is pure ceremony.

---

## 5. Warts and rough edges

Everything from
[`milestone-4-completion.md`](milestone-4-completion.md) §5 still
applies, minus the "model loaded fresh per synthesize call" item
(session caching fixed that) and the doc-comment stacking wart in
`inflect-shim.wit` (cleaned up as part of 5.1).

New for Milestone 5:

**`input-names` is infallible.** Calling `input_names("nonexistent")`
returns `[]` instead of an error. A follow-up `invoke` on the same
graph will surface the proper `unknown-graph` error, so callers can't
silently sleepwalk into wrong behavior — but making the signature
`result<list<string>, inference-error>` would have been cleaner. Not
worth the churn without a concrete caller who needs the distinction.

**Host recognizes exactly two model names.** `load("inflect-nano")`
and `load("inflect-micro")` both resolve to `--model-dir`; other
names error. This is a Milestone 5 shortcut. Milestone 7's WasmOS
artifact service is the real answer.

**No new tests.** The existing 32 + 3 + 1 suite covers the rewrite
transitively (pipeline math didn't change; the e2e test confirms
bit-exactness end-to-end). If a future subtle bug in tensor
conversion surfaces, add coverage right at the boundary
(`host/onnx.rs::generic_to_ort_value` / `ort_value_to_generic`)
rather than plumbing new suites.

**Component still knows Inflect-specific shapes.** The pipeline still
hardcodes `"encoder"` / `"decoder"` / `"tokens"` / `"lengths"` /
`"m_p_expanded"` / etc. The generic interface can carry any tensor
plumbing; only when a second workload arrives does the caller-side
knowledge of Inflect's shape start to feel wrong. Plan §1 non-goal
noted this and it holds — introspection lands when it earns its
keep.

The `PKG_CONFIG_PATH=` / `PKG_CONFIG_LIBDIR=` workaround for
Homebrew's onnxruntime clash and the `cargo component build` before
`cargo test` ordering both still apply. Both belong in a README dev
section that still isn't written.

**Update:** `LIBONNXRUNTIME_NO_PKG_CONFIG=1` is the cleaner single-var
alternative to the two-var form and is what current tests use (adopted
in the M10.6 hygiene round). The two-var form still works.

---

## 6. Deferred follow-ups

Everything deferred from Milestone 4 (§6) stays deferred:

- 4.6 — Bundle espeak-ng into the component (spike).
- 4.7 — Extended integration coverage.
- README dev section documenting the two ordering gotchas.

New for Milestone 5:

**Component-side artifact resolution.** `load("inflect-nano")` in
`synthesize_impl` hardcodes the name and hardcodes it as
Inflect-specific. Milestone 7's artifact service will make model
selection a first-class caller concern (via `synthesis-options` or a
sibling interface). Note here for whoever picks up 7.

**`input-names` fallibility.** If a second caller of
`tegmentum:ai/inference` arrives that meaningfully needs to
distinguish "graph unknown" from "graph has no inputs", make
`input-names` return `result<list<string>, inference-error>` and
migrate. Cheap change; no reason to do it without a caller.

**Milestone 5-flavored e2e coverage.** Micro model, multi-chunk
text, non-default synthesis options — same list from
[`milestone-4-completion.md`](milestone-4-completion.md) §6, still
worth doing, still not blocking.

---

## 7. What this milestone actually proved

Milestone 5's job was to answer:

> Does the generic inference-provider seam accommodate the same
> workload the Inflect-specific shim did — same math, same output —
> while presenting an interface that says nothing about ONNX?

**Yes, bit-exactly.** The e2e output matches Milestone 4's byte for
byte, the shim and its Inflect-specific record types are gone, and
the new interface talks about `model`, `graphs`, `named-tensor`,
and `inference-error` — no ONNX-shaped vocabulary.

The abstractions on
[`docs/architecture.md`](architecture.md) Part I §8 and Part II §9
now have a real WIT and a real implementation behind them. Milestone
9's later gate — the same acceptance criterion against a
truly-different provider — has a concrete target to aim at.
