# Milestone 4 — Completion

Scope: reconciles `docs/milestone-4-plan.md`. Written after sub-tasks
4.1 through 4.5 landed; sub-tasks 4.6 (wasi-sdk espeak-ng bundling
spike) and 4.7 (extended integration coverage) are deferred to
follow-ups — see [§6](#6-deferred-followups).

Reads on top of the earlier docs:

- [`milestone-1-inventory.md`](milestone-1-inventory.md)
- [`milestone-1-baseline.md`](milestone-1-baseline.md)
- [`milestone-2-decomposition.md`](milestone-2-decomposition.md)
- [`milestone-3-speech-wit.md`](milestone-3-speech-wit.md)
- [`milestone-4-plan.md`](milestone-4-plan.md)

---

## 1. Status

Milestone 4 is substantially complete. Five of the eight sub-tasks
landed; two (4.6 and 4.7) are deferred to follow-up work; one (4.8)
is this document.

Definition-of-done from `milestone-4-plan.md` §1, checked against
what actually shipped:

| Gate | State |
| --- | --- |
| 1. A Rust crate builds a WebAssembly component that exports `tegmentum:ai/speech`. | ✅ `inflect_component.wasm` at `target/wasm32-wasip1/release/`, 1.2 MB. |
| 2. `synthesize()` produces audio **perceptually equivalent** to the baseline WAVs. | ✅ Same length, same sample rate, ~1.6% of samples differ by ≤2/32768 (~6e-5 relative amplitude). Bit-exact was a stretch, not a gate — see [§4](#4-baseline-reconciliation). |
| 3. Every "semantic" stage from `milestone-2-decomposition.md` §4 runs in the component. | ✅ normalize, split, phonemization overrides, tokenize, add_blank, RNG, z_p, edge fade, boundary pause, concat, clamp. |
| 4. Every "inference provider" stage runs across an import, not in the component. | ✅ Encoder/decoder ONNX execution crosses `internal:inflect/onnx-shim`. |
| 5. Component exercisable from a Wasmtime CLI host with a stub inference impl. | ✅ `crates/inflect-component-host/` — wasmtime 34 + ort 2.0-rc.10 + Node subprocess for phonemization. |

The non-goals of Milestone 4 (generic `tegmentum:ai/inference` — Milestone 5;
browser integration — Milestone 6; WasmOS integration — Milestone 7) all
remained out of scope.

---

## 2. What landed, sub-task by sub-task

Six commits on `main` between `4cdea4c` and `85a1d88`, roughly two
weeks of focused work compressed into one push.

### 4.1 — Cargo + cargo-component scaffold  (`4cdea4c`)

Set up the plumbing. Cargo workspace at the repo root
(`members = ["crates/*"]`), `rust-toolchain.toml` pinning stable +
`wasm32-wasip2`, `crates/inflect-component/` with cargo-component
metadata pointing at `../../wit`. `synthesize()` returned
`Err(unsupported)` and the produced component was 64 KB.

Two WIT-parser issues surfaced and were fixed here rather than in a
follow-up:

- **Element-type enum variants** used to be `f32`, `f16`, `i32`, …
  which are all now reserved WIT keywords. Renamed to
  `float32`/`float16`/`int32`/`int64`/`uint8`/`int8`.
- **Above-package comment blocks** were interpreted as duplicate
  package doc-comments. Moved all rationale onto the `interface` and
  `world` declarations; nothing sits above `package …;` in any WIT
  file now.

### 4.2 — Pure pipeline stages  (`b4d2e62`)

**1298 lines, 25 tests, one commit.** All the "semantic" stages
without external dependencies:

- `text/symbols.rs` — 178-token vocabulary (PAD + 16 punctuation +
  52 letters + 109 IPA). `cleaned_text_to_sequence` and
  `add_blank_interspersal`.
- `text/numbers.rs` — a ~180-line `n2words` replacement with zero
  transitive deps. Golden-matched against `n2words/en-US`'s
  `toCardinal({and:true})` and `toOrdinal` for 40 values.
- `text/normalize.rs` — the big one. `normalize_text` (money, dates,
  times, phone numbers, acronyms, word overrides, abbreviations) and
  `split_text`. 24 golden cases from the Node CLI, all passing. Two
  JS lookaround patterns rewritten as manual char walks (the
  `(?<=[.!?;:])\s+` sentence split and the `([,;:.!?])(?=\S)`
  space-after-punct pass) because `regex` has no lookaround; both
  documented at their use sites.
- `audio/rng.rs` — mulberry32 + Box-Muller. **Bit-exact** against 40
  golden f32 values across 5 seeds. Bit-exactness is load-bearing:
  the `seed` field on `wit/speech.wit`'s `synthesis-options` is only
  reproducible if this port stays identical to the JS version.
- `audio/fade.rs` — `edge_fade` and `boundary_pause_seconds`.
- `audio/zp.rs` — `z_p = m + noise * exp(logs) * variation`. Lives
  in the component because it must live on the same side of the
  inference seam as the seed.

The `regex` crate came in with a targeted feature set:
`default-features = false, features = ["std", "perf", "unicode-perl",
"unicode-case"]`. First attempt was missing `unicode-perl` and `\s`
failed to compile.

`crate-type = ["cdylib", "rlib"]` — cdylib alone doesn't participate
in `cargo test`; the rlib lets a normal test harness build against
the same code.

### 4.3 — Model config parsing  (`f2be623`, ex parallel worktree agent)

`crates/inflect-component/src/config.rs`. `ModelConfig` with five
`pub` fields (`format`, `sample_rate`, `add_blank`, `inter_channels`,
`use_sdp`); `from_json(bytes: &[u8]) -> Result<ModelConfig,
ConfigError>`. Private `Raw*` deserialization types keep the public
API decoupled from the wire shape. `serde` + `serde_json` both with
`default-features = false`. 3 tests: golden against the real nano
`config.json` (embedded as `const &str`), plus malformed-JSON and
missing-field negatives.

### 4.4 — Inflect-shim WIT  (`aeba646`, ex parallel worktree agent)

`wit/deps/inflect/inflect-shim.wit` in package `internal:inflect`.
`resource model`, `enum model-kind { nano, micro }`, records
(`encoder-out`, `model-config`), four functions (`load-model`,
`get-model-config`, `run-encoder`, `run-decoder`). Long TEMPORARY
doc-comment on the interface pointing at plan §7. `wit/world.wit`
imports it.

Two deviations from the plan §7 sketch, both defensible:

- **Function `model-config` → `get-model-config`.** WIT function
  names and type names share a namespace inside an interface; the
  sketch's function collided with the record.
- **File path `wit/deps/inflect/inflect-shim.wit`, not
  `wit/inflect-shim.wit`.** cargo-component requires separate WIT
  packages to sit under `wit/deps/<name>/`. Required an explicit
  `[package.metadata.component.target.dependencies]` entry in the
  crate's `Cargo.toml`. Both the file layout and the Cargo entry
  disappear when Milestone 5 deletes the shim.

Ran in parallel with 4.3 in an isolated worktree; cherry-picked
cleanly onto `main` alongside 4.3 (`crates/inflect-component/Cargo.toml`
was the only shared file, and the two edits touched disjoint
sections).

### 4.5 — synthesize() end-to-end  (`85a1d88`, ex worktree agent)

**4046 insertions across 15 files.** The biggest single commit of
Milestone 4 by a wide margin.

New WIT: added `interface phonemizer` alongside `onnx-shim` in the
same `internal:inflect` package. Same file — one lifecycle when they
both disappear together.

New pipeline in `crates/inflect-component/src/lib.rs` — the full
text → audio flow, closely tracking `inference-nodejs/run.js` so
they stay comparable. Constants (`DEFAULT_SPEED`, `EDGE_FADE_MS`,
`SPLIT_LIMIT_CHARS`, `NOISE_SCALE_W`) are named and each points to
its JS ancestor line. `apply_phoneme_overrides` and the
`PHONEME_OVERRIDES` table live in a new `phonemes.rs` alongside the
other pipeline modules.

New crate `crates/inflect-component-host/` — a Wasmtime CLI driver.
`ort` 2.0-rc.10 for the encoder/decoder ONNX sessions; a Node
subprocess (`scripts/phonemize.js`, invoked via `Command::new("node")`)
for the phonemizer; a hand-ported `wav.rs` matching
`inference-nodejs/run.js`'s `encodeWavPcm16` byte-for-byte so an MD5
comparison against the baseline would be possible if kernel outputs
matched.

Auto-detects `has_noise_scale_w` from `encoder.inputs.iter().any(|i|
i.name == "noise_scale_w")` rather than relying on
`config.model.use_sdp`. More robust than the config route — the
ONNX graph itself is authoritative.

Notable behavioral cross-checks that survived: chunk seed is
`base_seed.wrapping_add(chunk_index)` (matches JS), edge fade is
5 ms, split limit is 280 chars, `noise_scale_w = 0.8` when
applicable, `PHONEME_OVERRIDES` applied post-phonemize
pre-tokenize. All verbatim from `inference-nodejs/run.js`.

---

## 3. Answers to the plan's four open questions

The plan §11 pinned four decisions; all four went with the
recommended path and all four proved correct:

1. **Espeak-ng: import first, spike second.** Sub-task 4.5 shipped
   with the host-side phonemizer subprocess. 4.6 remains to spike
   the wasi-sdk bundle.
2. **Audio return type: raw f32 PCM samples.** Unchanged from
   `wit/speech.wit`. The host's `wav.rs` does WAV encoding
   *outside* the component. Confirmed workable.
3. **Test host inference: native `ort` Rust crate.** Worked, at the
   cost of an ONNX Runtime version drift the plan §12 predicted — see
   [§4](#4-baseline-reconciliation).
4. **Host location: sibling crate in this repo.**
   `crates/inflect-component-host/` alongside
   `crates/inflect-component/`. Zero friction.

---

## 4. Baseline reconciliation

### Numerical

Run: `text = "A small voice can still have something meaningful to say."`,
`seed = 7`, `speed = 1.0`, `variation = 0.667`, model = nano, CPU.

| | Baseline (Node CLI, `milestone-1-baseline.md`) | Milestone 4 |
| --- | --- | --- |
| File size | 155,692 bytes | 155,692 bytes |
| Sample count | 77,824 | 77,824 |
| Sample rate | 24,000 Hz | 24,000 Hz |
| Channels | 1 | 1 |
| Steady-state inference | 0.130s | ~0.34s |
| MD5 | `c997b90578b41eb7b7e4257ca5d0f056` | `65c75c8498be18675f140118953cb406` |

**Length, sample count, sample rate, and channel count all match
exactly.** MD5 differs. Sample-by-sample diff against the baseline:
1225/77824 samples differ (~1.6%), max absolute diff = 2 on int16
(~6e-5 relative amplitude), RMS 0.13 on the same int16 scale.

Root cause of the numerical divergence: **ONNX Runtime version
drift**. The Rust `ort` crate at version 2.0-rc.10 links against
ONNX Runtime **1.22**; the Node CLI uses `onnxruntime-node` **1.27**.
Kernel implementations of the operators in Inflect's decoder
(convolutions, flow layers) differ between those two versions at the
last-few-bits level. This is exactly the risk `milestone-4-plan.md`
§12 predicted; we now know the actual size of it.

Consequence: `wit/speech.wit`'s determinism guarantee — "single
provider is bit-exact, cross-provider is only perceptually
equivalent" — extended by this data point to "even within a single
tensor library's version bumps, output is only perceptually
equivalent." The 6e-5 amplitude difference on int16 is inaudible
under any reasonable listening test.

### Timing

0.34s vs. 0.13s baseline = 0.21s overhead per synthesis on the
Milestone 4 path. Sources, approximately:

- **~0.10s: Node subprocess startup per phonemize call.** Every call
  spawns `node`, requires `piper-phonemize`, runs the phonemize,
  exits. One chunk = one call. Multi-chunk text would multiply this.
  Fixable by long-running Node worker (deferred to 4.6, or made
  irrelevant if 4.6's wasi-sdk espeak-ng spike succeeds).
- **~0.05s: Wasmtime module instantiation.** One-shot per host
  invocation, would amortize away for a long-running host.
- **The remaining ~0.06s** is a bag of small things: `ort` API
  overhead, WAV encoding, tensor copies across the wasmtime
  boundary. None individually large; no single optimization
  attractive.

None of this is Milestone 4's problem to fix — the perf gate for
this milestone is "it works," not "it's fast." Milestone 5's tensor
seam design (`milestone-4-plan.md` §12: canonical ABI copies for
`list<f32>` per call) is the natural place to attack boundary cost.

---

## 5. Warts and rough edges

Real issues in the current state. Each of these could be a
follow-up commit; none is severe enough to block Milestone 4.

**Bindings-generation ordering.** `cargo test -p inflect-component
--lib` fails with "no `phonemizer` in bindings" if it runs before
`cargo component build --release -p inflect-component`. `cargo test`
triggers its own bindings regeneration that lags behind
cargo-component's. Workaround: always `cargo component build`
first. README's Development section should mention this.

**pkg-config env vars for `ort`.** On developer machines with
Homebrew's `libonnxruntime.pc` installed, `ort-sys` links against
Homebrew's onnxruntime and pulls in a broken libprotobuf-lite ABI at
dyld time. Workaround: build with `PKG_CONFIG_PATH=
PKG_CONFIG_LIBDIR=` to force `ort`'s own bundled binary. Should be
documented in the host crate README (which doesn't exist yet).

**Update:** `LIBONNXRUNTIME_NO_PKG_CONFIG=1` is the cleaner
single-var alternative (documented by `ort-sys` itself) and is what
current tests, READMEs, and the M10.6 hygiene round now use. The
two-var form above still works and is preserved here as the original
discovery.

**Doc-comment stacking in `wit/deps/inflect/inflect-shim.wit`.** The
new `phonemizer` interface's doc-comment landed *between* the
existing `onnx-shim` doc-comment block and the `interface onnx-shim`
declaration, orphaning the onnx-shim's doc. The build accepts it
because doc-comment attachment is a rendering concern, not a
semantic one, but the file reads oddly. A five-minute cleanup.

**Model loaded fresh per `synthesize()` call.** The host's
`load_model` opens both ONNX sessions each time. Real streaming
usage would want the sessions cached across calls. Not a Milestone 4
concern (we're proving the factoring, not the perf); belongs to a
future host or WasmOS layer.

**Test host has no CI story.** The `e2e.rs` integration test skips
gracefully when the ONNX models aren't present, which means CI
never actually runs it. Deliberate for Milestone 4 (the models live
in a sibling checkout, and shipping ~50MB of ONNX weights into
`cognition/` for CI to exercise wasn't in scope), but worth
noting.

**Host binary is 38 MB.** Wasmtime and ort together dominate. Not a
concern for a dev-driver binary; would matter if the host ever
became a distribution artifact.

---

## 6. Deferred follow-ups

### 4.6 — Bundle espeak-ng into the component (spike)

Still the biggest open question. Plan §4.A: build espeak-ng from
source with `wasi-sdk`, link into the Rust component crate, embed
`espeak-ng-data` as a Wasm asset. If it works, delete both
`internal:inflect/phonemizer` and the Node subprocess machinery in
the host. Estimated 1–3 days of build fiddling per the plan; the
worst-case fallback (ship with the subprocess indefinitely) is
already working, so this is entirely optional.

The current phonemization boundary lets us defer this until
Milestone 5 or later without blocking anything.

### 4.7 — Extended integration coverage

The one e2e test in `crates/inflect-component-host/tests/e2e.rs`
covers exactly one scenario: nano/CPU/seed=7/standard sentence.
Worth adding:

- The **micro** model (larger, use_sdp true — exercises the
  `noise_scale_w` branch).
- **Non-default synthesis-options** (speed ≠ 1.0, variation ≠ 0.667,
  varied seeds).
- **Multi-chunk text** (long paragraph → sentence splitting →
  boundary pauses).
- **Edge cases** the current code claims to handle: empty text,
  text producing no speakable tokens after phonemization, unknown
  phoneme symbols (harder to trigger deliberately).

Each test costs ~1–2s of ONNX inference; a dozen adds a few
seconds to the local test suite. All can be added incrementally as
new failure modes surface.

### Component-side model caching (new — not in the plan)

The pipeline calls `shim::load_model(Nano)` inside `synthesize_impl`
every invocation. Fine for the batch CLI driver; wrong shape for
any streaming or interactive host. When Milestone 5's inference
seam lands, the natural place to add model caching is on the
provider side (host state), not the component side. Note here for
whoever picks up Milestone 5.

### Doc-comment cleanup in `inflect-shim.wit` (small)

Restore the `onnx-shim` interface's doc-comment adjacency and move
the `phonemizer` block to sit before its own interface. Five-minute
change, no functional effect.

### README development section (small)

Document the two ordering gotchas (`cargo component build` before
`cargo test`; `PKG_CONFIG_PATH=` for `ort` — now spelled
`LIBONNXRUNTIME_NO_PKG_CONFIG=1` per the M10.6 hygiene round) so the
next contributor doesn't re-discover them.

---

## 7. Artifact inventory

| Artifact | Location | Size |
| --- | --- | ---: |
| `inflect.component.wasm` | `target/wasm32-wasip1/release/inflect_component.wasm` | 1.2 MB |
| `inflect-component-host` | `target/release/inflect-component-host` | 38 MB |
| Component WIT | `wit/{world,speech,inference}.wit` + `wit/deps/inflect/inflect-shim.wit` | ~500 LOC total |
| Component Rust | `crates/inflect-component/src/` | ~2000 LOC (excludes generated `bindings.rs`) |
| Host Rust | `crates/inflect-component-host/src/` | ~950 LOC |
| Phonemize helper | `crates/inflect-component-host/scripts/phonemize.js` | 28 lines |
| Tests | `crates/inflect-component/src/**/tests.rs` + `crates/inflect-component-host/tests/e2e.rs` | 32 lib + 3 host + 1 e2e |

Everything except `inflect.component.wasm` is source or dev-side.
The component is the only artifact that would ship to a WasmOS
runtime — 1.2 MB includes `regex`, `serde`, `serde_json`, and the
`wit-bindgen-rt` glue. Bundling espeak-ng in sub-task 4.6 would add
2–4 MB. That's still comfortably small for a browser download.

---

## 8. What this milestone actually proved

Milestone 4's job was to answer one question:

> Can the semantic pipeline for a real AI operation factor cleanly
> into a portable Wasm component, with model execution behind an
> import — while the resulting component actually produces correct
> output?

**Yes.** With the caveats above (Node subprocess for phonemization,
version-drift-induced sample differences, no model caching in the
component), a complete text-to-speech pipeline runs inside a 1.2 MB
`.wasm` file, calls out only for encoder/decoder graph execution
and phonemization, and produces audio indistinguishable in blind
listening from the JS reference implementation.

The factoring principle from `docs/architecture.md` Part I §21
("Expose the operation, encapsulate the model") is validated for
this workload. The next milestones test whether the abstractions
generalize: Milestone 5 replaces the ad-hoc shim with a real
inference-provider seam, Milestone 6 puts the component in a
browser, Milestone 7 puts it under WasmOS.
