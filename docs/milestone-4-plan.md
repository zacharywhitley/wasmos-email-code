# Milestone 4 — Inflect Component Execution Plan

Scope: docs/architecture.md Part I §18 Milestone 4 — "Move all practical
TTS-specific processing into WebAssembly. Produce
`inflect.component.wasm` exporting the speech interface."

This is a plan, not the work itself. Reads on top of
[`milestone-1-inventory.md`](milestone-1-inventory.md),
[`milestone-2-decomposition.md`](milestone-2-decomposition.md),
[`milestone-1-baseline.md`](milestone-1-baseline.md), and
[`milestone-3-speech-wit.md`](milestone-3-speech-wit.md).

The plan is deliberately opinionated. Where a call needs empirical
evidence before we commit, it's called out as a **spike**, not a
decision.

---

## 1. Definition of done

The milestone is done when all of the following are true:

1. A Rust crate under `crates/inflect-component/` compiles to a
   WebAssembly component that exports `tegmentum:ai/speech` (i.e.
   satisfies the world in `wit/world.wit`).
2. The component's `synthesize(text, options)` produces audio that
   is **perceptually equivalent** to the baseline WAVs from
   [`milestone-1-baseline.md`](milestone-1-baseline.md) for the same
   inputs. Bit-exact CPU match is a stretch goal, not a gate — same
   argument as `milestone-3-speech-wit.md` §6.
3. Every stage classified as **semantic** in
   [`milestone-2-decomposition.md`](milestone-2-decomposition.md) §4
   (rows 2–19) runs inside the component. In particular:
   text normalization, phonemization, tokenization, tensor
   construction, seeded RNG, `z_p` construction, waveform postprocessing,
   WAV encoding.
4. Everything **classified as inference provider** (rows 12, 15, 22,
   24–26) does NOT run inside the component. It's called across an
   import — the exact shape of which is a Milestone 4 decision spelled
   out in §7 below.
5. The component can be exercised end-to-end from a Wasmtime CLI host
   (no browser needed) that supplies a stub inference implementation
   loading the same ONNX bytes and returning tensors of the right
   shape. This is what makes the milestone verifiable independently
   of Milestone 5's real provider seam and Milestone 6's browser demo.

Explicit non-goals for Milestone 4:

- The generic `tegmentum:ai/inference` interface (Milestone 5).
- Any browser integration (Milestone 6).
- Running under WasmOS (Milestone 7).
- Any performance target beyond "it works and the audio sounds right."
  Baseline comparisons for real numbers are Milestone 5 or later.

---

## 2. Language and tooling

**Chosen:** Rust + `cargo-component` + `wit-bindgen`.

Alternatives considered:

- **C / C++ + `wit-bindgen`.** Feasible; the closest match to the
  existing espeak-ng C source we'll be linking (see §4). Rejected
  because the rest of the pipeline (regex-heavy normalization, symbol
  tables, tight numeric loops) is much more comfortable in Rust, and
  the string-handling story alone justifies it.
- **Go + TinyGo.** Component Model support in TinyGo is still catching
  up; more risk for less payoff.
- **AssemblyScript / JS.** Would defeat the point — we're moving *away*
  from JS.

Version pins to establish in the first commit (§8.1):

- `rustc` — pin via `rust-toolchain.toml` (or accept whatever the
  developer has and note the minimum in `crates/inflect-component/Cargo.toml`
  `rust-version`).
- `cargo-component` — 0.19+ (Component Model 0.2.x wave). Concrete
  version chosen at scaffold time; recorded in a repo `Justfile`
  or `scripts/setup.sh`.
- `wit-bindgen` — whatever `cargo-component` pulls in transitively.
- `wasm-tools` — for `wasm-tools component wit`, `component new`, etc.
  in local scripts.

`edition = "2021"` in the crate's `Cargo.toml`. `crate-type = ["cdylib"]`
already set in the current stub.

**Repo-level implication.** The scaffold today has one crate directly
under `crates/`. A workspace `Cargo.toml` at the repo root becomes
useful when a second crate lands (helper crates for the phonemizer
work, maybe a `-tests` crate). Add it then, not preemptively.

---

## 3. Rust crate structure

Single crate for now — `crates/inflect-component/`. Internal module
layout mirrors the pipeline decomposition:

```
crates/inflect-component/
├── Cargo.toml
├── src/
│   ├── lib.rs           // wit-bindgen glue + speech::Guest impl
│   ├── text/
│   │   ├── mod.rs
│   │   ├── normalize.rs // normalize_text() port
│   │   ├── numbers.rs   // n2words replacement (§5)
│   │   ├── phonemize.rs // espeak-ng wrapping (§4)
│   │   └── symbols.rs   // PAD + PUNCT + LETTERS + LETTERS_IPA table
│   ├── audio/
│   │   ├── mod.rs
│   │   ├── rng.rs       // mulberry32 + Box-Muller
│   │   ├── zp.rs        // z_p = m + noise * exp(logs) * variation
│   │   ├── fade.rs      // edge fade + boundary gap
│   │   └── wav.rs       // (optional) WAV encoder if we still want it
│   ├── infer.rs         // the inference-import boundary (§7)
│   └── config.rs        // parses config.json { inter_channels, ... }
```

No files, no modules until the code that fills them exists. This tree
is the *target* — each row of `milestone-2-decomposition.md` §4 that's
tagged "semantic" corresponds to something in `text/` or `audio/`, and
the plan below (§8) builds the tree bottom-up.

---

## 4. Espeak-ng packaging — the biggest open question

This is the load-bearing risk. The choices matter enough that we should
spike before committing.

Constraints:

- Milestone 4 says *"no TTS-specific JavaScript remaining outside the
  component."* Espeak-ng is TTS-specific — it must move inside the
  component, or become a WasmOS-native service imported by the
  component. Leaving it as a JS npm package is not allowed by the
  milestone acceptance test.
- Espeak-ng is a ~1MB C codebase with a ~2MB data blob (dictionaries,
  rules, voices). Neither the code nor the data is trivial to reproduce.
- The Node CLI uses `piper-phonemize` (Node WASM bridge to espeak-ng);
  the frontend uses the `phonemizer` npm package (embedded gzipped
  espeak-ng-data, own inflation at module load). Both wrap the same
  underlying espeak-ng.

Options, ranked by preference:

### 4.A — Compile espeak-ng via wasi-sdk into a Wasm module linked into the Rust component (**recommended**)

- Build espeak-ng from source with `wasi-sdk`'s clang, targeting
  `wasm32-wasip1`.
- Bake `espeak-ng-data` into the resulting Wasm using `--preload-file`
  (wasi-sdk equivalent) or embed as a Rust `include_bytes!` asset that
  the component writes to a WASI-preopen at init.
- Bind from Rust via `extern "C"` declarations against espeak-ng's
  small runtime API (`espeak_Initialize`, `espeak_TextToPhonemes`,
  `espeak_Terminate`).

Effort: ~1–3 days of build fiddling, most of it in getting the
espeak-ng CMake dance to cooperate with wasi-sdk. There is precedent
(the `piper-phonemize` project ships an Emscripten build; adapting for
wasi-sdk is a smaller step than starting from scratch).

Payoff: single deliverable, no service dependencies, matches the
architecture principle ("capability, not merely the neural network"
— Part I §13).

Cost: adds several MB to `inflect.component.wasm`. Acceptable — the
whole point is a portable capability artifact.

### 4.B — Extract just the espeak-ng data + rules and write a smaller Rust reimplementation of the tokenization / IPA-lookup path

- Espeak-ng's phoneme output for English is largely a dictionary
  lookup with a fallback letter-to-sound rule engine. Both are files
  we could parse in Rust.
- Full behavioral parity is a decades-of-development problem though —
  we'd end up shipping a subset.

Effort: high. Worst kind of scope creep.

Reject unless the wasi-sdk build turns out to be blocked and 4.C is
also blocked.

### 4.C — Expose phonemization as an imported WIT service (`tegmentum:ai/phonemizer` or similar)

- The component imports `phonemize(text) -> string`.
- The host provides an implementation. For the Wasmtime test harness
  and the browser demo, that's a wrapper around the same
  `phonemizer` npm package (browser) or `piper-phonemize` (Node) the
  current code already uses.

Effort: low — an hour of WIT + a day of harness plumbing.

Cost: the component now has a runtime dependency the milestone
explicitly wanted to eliminate. **This violates Milestone 4's acceptance
test as stated.** But it does *stage* the work — Milestone 4 has a
working component with an imported phonemizer, and a follow-up sub-task
(4.5 in §8 below) actually bundles espeak-ng.

Reasonable position: **do 4.C first as an unblocker, then do 4.A as
part of the same milestone.** The plan does exactly that (§8, sub-tasks
4.5 and 4.6).

### 4.D — Reuse the existing `phonemizer` npm Wasm bytes directly

- The `phonemizer` package's espeak-ng.wasm is an Emscripten build.
  Emscripten bakes in a specific ABI (JS syscall shims, EM_JS bridges,
  its own memory layout). Loading it into a wasi-sdk-linked Rust
  component means implementing the Emscripten runtime in Rust.

Effort: worst kind of yak-shaving. Rejected.

**Recommendation:** Plan sub-tasks 4.5 (import-shape phonemizer, unblock
the rest of the pipeline) and 4.6 (real wasi-sdk espeak-ng build) as
sequential. 4.5 is the fallback if 4.6 hits a hard blocker.

---

## 5. `n2words` replacement

`n2words` (English number-to-words) is a small dep — cardinals and
ordinals with an "and" separator. Rust options:

- **Pure Rust reimplementation.** English cardinals/ordinals up to
  billions are ~150 lines of `match` and string concatenation.
  Deterministic, easy to test, avoids a third-party dep. **Recommended.**
- **`num-format` + a small ordinal helper.** Doesn't cover words,
  just digit grouping. Not enough.
- **`num_to_words` / `numeric_utils` / other crates.** Some exist,
  none are widely maintained. Not worth the transitive-dep risk.

Effort: half a day. Landing this in a `text/numbers.rs` module with
a golden-vector test against the `n2words` output (from the JS side)
buys correctness confidence cheaply.

Milestone-1 inventory §5 lists the concrete patterns
`normalizeText` calls into (`toCardinal`, `toOrdinal`, with `and`
separator). Test those specifically.

---

## 6. Model artifact handling

Where do `encoder.onnx`, `decoder.onnx`, and `config.json` come from
during a `synthesize()` call?

The component itself is model-agnostic on the interface — `synthesize()`
takes `text` and `options`, not a model. So the model has to be
established out-of-band. Options:

- **Baked in via `include_bytes!`.** Component becomes ~15 MB (nano)
  or ~36 MB (micro). Reject — matches nothing about the artifact
  story WasmOS wants long-term (Part I §16, Part II §13).
- **Passed via `set_model(bytes)` before `synthesize()`.** Works,
  but stateful. Doesn't compose well.
- **Fetched inside the component via a WasmOS artifact service.** The
  right long-term shape (Milestone 7 seam C). Wrong milestone.
- **Passed as-a-service via the inference import.** The inference
  provider owns model loading; the component asks "give me a handle
  to model X" and then invokes it. This is exactly the shape the
  current `wit/inference.wit` (`load: func(name: string) -> result<model>`)
  already sketches, and it's what Milestone 5 will formalize.

**Chosen:** the last option. The component treats models as opaque
handles obtained from the inference import. The Wasmtime test
harness reads `encoder.onnx` / `decoder.onnx` / `config.json` from
disk and hands the component a handle plus a small metadata bundle
(`sample_rate`, `inter_channels`, `add_blank`, `has_noise_scale_w`)
that the component uses to drive tokenization and z_p construction.

That leaves one open question: how does the component ask for a
*specific* model? For the vertical slice we hard-code the name
(`"inflect-nano"`) inside the component. Milestone 5 or Milestone 7
generalizes.

---

## 7. Inference calls — the Milestone 4/5 seam

This is the awkward part. Milestone 4 needs to *use* an inference
provider, but Milestone 5 is what makes the provider seam generic.
Options:

- **Wait for Milestone 5.** Reverse the arch doc order. Reasonable
  but the arch doc's ordering has a rationale: Milestone 4 answers
  "does the pipeline factor cleanly out of JS?" *before* Milestone 5
  answers "what does a good tensor-passing interface look like?"
  Reordering risks designing Milestone 5's tensor rep against a
  hypothetical component instead of a real one.
- **Milestone 4 uses the current `wit/inference.wit` (bad tensor rep)
  as-is.** Cheapest. Wastes some wit-bindgen effort when Milestone 5
  revises the interface.
- **Milestone 4 declares a *private, ad-hoc* inference import that's
  Inflect-specific.** Named `internal:inflect/onnx-shim` or similar,
  living in `wit/inflect-shim.wit`, only used by this component.
  Milestone 5 replaces it with the generic seam.

**Chosen:** the third option. Ad-hoc Inflect-specific shim, marked
as such, deleted in Milestone 5. Sketch:

```wit
package internal:inflect;

// Placeholder for Milestone 4 only. Replaced by tegmentum:ai/inference
// in Milestone 5. Sized to fit exactly what Inflect needs and no more.
interface onnx-shim {
    resource model;

    load-model: func(kind: model-kind) -> result<model, string>;

    // Encoder: tokens[int64 1,T], lengths[int64 1], length_scale[f32 scalar],
    //   noise_scale_w[f32 scalar] (optional) -> m_p_expanded, logs_p_expanded, y_mask
    run-encoder: func(
        model: borrow<model>,
        tokens: list<s64>,
        lengths: list<s64>,
        length-scale: f32,
        noise-scale-w: option<f32>,
    ) -> result<encoder-out, string>;

    // Decoder: z_p[f32 1,C,T'], y_mask[f32 1,1,T'] -> waveform[f32]
    run-decoder: func(
        model: borrow<model>,
        z-p: list<f32>,
        y-mask: list<f32>,
        inter-channels: u32,
        frame-count: u32,
    ) -> result<list<f32>, string>;

    // Metadata the component needs to drive tokenization + z_p construction.
    model-config: func(model: borrow<model>) -> model-config;

    enum model-kind { nano, micro }
    record encoder-out {
        m-p-expanded: list<f32>,
        logs-p-expanded: list<f32>,
        y-mask: list<f32>,
        frame-count: u32,
    }
    record model-config {
        sample-rate: u32,
        inter-channels: u32,
        add-blank: bool,
        has-noise-scale-w: bool,
    }
}
```

Rules for this shim:

- Lives in `wit/inflect-shim.wit`, package `internal:inflect`. **Not**
  in `tegmentum:ai`.
- The component's world in `wit/world.wit` imports it explicitly:
  `import internal:inflect/onnx-shim;`.
- Sub-task 5.x of Milestone 5 deletes this file and rewires the
  component to `tegmentum:ai/inference`. The commit message names it
  so future readers can find the seam.

This resolves the ordering awkwardness cleanly: Milestone 4 proves
the semantic pipeline factors correctly against a real (if narrow)
inference interface, and Milestone 5 designs the generic seam with
a real caller to test against.

---

## 8. Sub-milestone breakdown

Each of these is intended to be one PR / one commit's worth of work.
Numbers are order, not parallel — later ones depend on earlier ones.

**Status (post-execution — see [`milestone-4-completion.md`](milestone-4-completion.md)):**

| # | Status | Commit |
| --- | --- | --- |
| 4.1 | ✅ done | `4cdea4c` |
| 4.2 | ✅ done | `b4d2e62` |
| 4.3 | ✅ done | `f2be623` (parallel worktree) |
| 4.4 | ✅ done | `aeba646` (parallel worktree) |
| 4.5 | ✅ done | `85a1d88` (worktree agent) |
| 4.6 | ✅ done | wasi-sdk espeak-ng bundling, spike report in [`milestone-4-6-spike.md`](milestone-4-6-spike.md) |
| 4.7 | ⏳ deferred | extended integration coverage |
| 4.8 | ✅ done | this plan doc + `milestone-4-completion.md` |

### 4.1 — Cargo + cargo-component scaffold

- Pin `rust-toolchain.toml` (or accept host + declare `rust-version`).
- Add `cargo-component` install to `docs/setup.md` (or the README).
- Wire `Cargo.toml` for `wit-bindgen`-generated bindings against
  `wit/world.wit` + `wit/speech.wit` (still with the current empty
  inference import; sub-task 4.4 replaces it).
- `cargo component build` produces an empty component with the
  exported `synthesize` returning `Err(unsupported("stub"))`.

Verifiable by: `wasm-tools component wit target/wasm32-wasip1/release/inflect_component.wasm`
prints the world with `speech.synthesize` exported.

### 4.2 — Port the pure-function stages

The stages that have zero external deps (no espeak-ng, no ORT). All
of these are direct ports from `inflect.utils.js` and the pure parts
of `inflect.text.js`:

- `text::symbols::SYMBOL_TO_ID` — the PAD/PUNCT/LETTERS/IPA table.
- `text::normalize::normalize_text()` — the regex pipeline.
- `text::numbers::to_cardinal()` / `to_ordinal()` — n2words
  replacement (§5).
- `audio::rng::randn_f32()` — mulberry32 + Box-Muller. Must produce
  bit-identical output to the JS version for the same seed.
- `audio::fade::edge_fade()`, `boundary_pause_seconds()`.
- `audio::zp::build_zp()` — the noise + exp + variation loop.
- `audio::wav::encode_pcm16()` — optional, only if `synthesize()`
  returns WAV bytes; the current WIT returns raw f32 so this may be
  dropped entirely.
- Split-text logic — `text::normalize::split_text()`.

Each has a Rust `#[cfg(test)] mod tests` with golden vectors captured
from the Node CLI. RNG in particular is bit-comparable.

### 4.3 — Model config parsing

`config::ModelConfig::from_json(bytes)`. Reads the same fields the JS
worker reads: `data.sampling_rate`, `data.add_blank`, `model.inter_channels`.

### 4.4 — Inflect-shim WIT

- Add `wit/inflect-shim.wit` (§7 above).
- Update `wit/world.wit` to import it.
- Regenerate bindings; the component now has a `bindings::internal::inflect::onnx_shim::*`
  namespace to call into.

### 4.5 — Assemble synthesize() with a stub phonemizer

- Import phonemization from the host (option 4.C from §4). Add an
  import to `wit/world.wit`: `import phonemize: func(text: string) -> string;`
  (or promote to an `interface`).
- Wire the pipeline end-to-end in `lib.rs`. `synthesize()` should now
  succeed against a Wasmtime host that supplies both the phonemizer and
  the ONNX shim.

Verifiable by: a `crates/inflect-component-host/` binary (or a
`tests/` integration test using `wasmtime` as a library) that runs the
component against real ONNX models and produces a WAV, MD5-compared
against the baseline.

### 4.6 — Bundle espeak-ng into the component (spike, then commit)

- Spike (~1 day, in a scratch branch): build espeak-ng via `wasi-sdk`,
  link its object file into the Rust component crate, embed the data
  blob. If it works, formalize; if it blocks, park and accept 4.5's
  import shape until Milestone 5's provider work absorbs it.
- On success: delete the `phonemize` import from
  `wit/world.wit`, delete the host shim, ship the espeak-ng bundle
  inside the component.

### 4.7 — Component-side golden-vector tests

- One Rust integration test per pipeline stage with vectors captured
  from the Node CLI. Ensures no regression in ports.
- One end-to-end integration test: run `synthesize()` with the
  standard baseline sentence + seed 7, compare output length and
  (optionally) MD5 against the CPU baseline WAV.

### 4.8 — Update the milestone docs

- Write `docs/milestone-4-completion.md` summarizing what was built,
  actual choices vs. plan, artifact size, remaining warts.
- Update the WIT files' header comments if any deferred decisions
  became concrete.

---

## 9. Testing strategy

Three tiers, in increasing order of what they cover:

1. **Rust unit tests** (`cargo test`). Every ported function has a
   golden vector against the JS reference. Runs on native, no
   Wasm needed. Fast iteration.
2. **Component integration tests** (`wasmtime`-driven). The component
   is built as a `.wasm`, loaded by a host in
   `crates/inflect-component-host/`, and driven through its
   `speech.synthesize` export. Uses real ONNX bytes; needs
   `onnxruntime` on the host side (native, via `ort` crate).
   Compares full-pipeline output to the baseline WAVs from
   `milestone-1-baseline.md`.
3. **Perceptual acceptance.** A human plays the output and confirms
   it sounds like the reference. This is the acceptance test the
   Milestone 3 doc-comment implies. Not automatable in this milestone.

Golden vectors go in `crates/inflect-component/tests/fixtures/`. The
Node CLI (`inference-nodejs/`) is the ground truth for the seeded RNG
and the numeric intermediates; the reference WAVs from
`milestone-1-baseline.md` are the ground truth for end-to-end.

---

## 10. Development loop

Fast inner loop:

```sh
cd crates/inflect-component
cargo test                       # unit tests, milliseconds
cargo component build --release  # produces the .wasm
```

Slower outer loop (needs the host):

```sh
cargo run -p inflect-component-host -- \
    --model ../inflect-tts/inference-nodejs/models/nano \
    --text "A small voice..." \
    --seed 7 --out /tmp/out.wav
md5 /tmp/out.wav                 # compare to baseline
```

The host binary is scaffolded in 4.5 and lives at
`crates/inflect-component-host/`. It's not part of the Milestone 4
deliverable (that's just the component), but it's what makes the
milestone verifiable without a browser.

---

## 11. Decisions (all four questions answered)

Four calls needed to be made before execution could begin. All four
went with the plan's recommendation:

1. **Espeak-ng packaging: import first, spike second.** Sub-task 4.5
   ships the component with phonemization imported from the host
   (violates the strict Milestone 4 acceptance test, but unblocks the
   rest of the pipeline). Sub-task 4.6 then spikes a wasi-sdk
   espeak-ng build. If the spike works, the phonemizer moves inside
   the component and the import is deleted; if it hard-blocks, the
   milestone ships with the import and Milestone 5+ absorbs the
   bundling.
2. **Audio return type: raw f32 PCM samples.** No change to the
   current `wit/speech.wit` from Milestone 3 — `synthesize()`
   returns `{sample-rate, channels, samples: list<f32>}`. Component
   ends at the model's native output; caller wraps in WAV if it
   wants an `<audio>` src. The `audio::wav` module in §3's crate
   tree is not needed and drops out.
3. **Test host inference: native `ort` crate.** The Wasmtime host
   uses the `ort` Rust crate (bindings to onnxruntime), not a Node
   subprocess. Same `libonnxruntime.dylib` the baseline validated;
   pure Rust test loop; no JS in the way. Version-drift risk against
   `onnxruntime-node` 1.27 called out in §12.
4. **Host location: sibling crate in this repo.**
   `crates/inflect-component-host/` alongside
   `crates/inflect-component/`. Introduces a workspace `Cargo.toml`
   at the repo root at the same time. Everything Milestone 4 needs
   sits in one repo.

Anything else surfaces once implementation starts.

---

## 12. Risks and unknowns

Not blockers — things worth watching.

- **wasi-sdk + espeak-ng build.** No one on this project has done
  this before (as far as this plan knows). The spike in 4.6 is where
  we find out if it's a week or a day. Mitigation: 4.5 keeps the
  milestone shippable without it.
- **wit-bindgen ergonomics for the shim's records.** Passing a
  `list<f32>` in *and* getting a `list<f32>` out for every encoder
  and decoder call incurs canonical ABI copies (per Part II §25).
  For Milestone 4 that's acceptable — we're proving the factoring,
  not the performance. Milestone 5 fixes it with a resource-based
  tensor rep.
- **Rust `ort` crate vs. `onnxruntime-node` version drift.** The Node
  side is 1.27; the Rust `ort` crate lags. If model opset-17 is
  supported everywhere we care about, this is a non-issue. Confirm at
  scaffold time.
- **Rust regex vs. JavaScript regex.** `normalizeText` uses
  lookahead/lookbehind features (`(?<=[.!?;:])\s+`). Rust's default
  `regex` crate doesn't support lookaround. Options: `fancy-regex`
  crate (supports lookaround, single dep), or rewrite the affected
  splits to two-pass. Cheap to handle; naming it here so it's not a
  surprise.
- **Cargo-component version churn.** The Component Model spec is
  still moving. Pin versions, accept that a bump may require a small
  refactor.
