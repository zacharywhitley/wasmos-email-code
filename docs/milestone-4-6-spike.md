# Milestone 4.6 — espeak-ng bundling spike (Option 4.A)

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Scope: [`docs/milestone-4-plan.md`](milestone-4-plan.md) §4.A and
[`docs/milestone-7-completion.md`](milestone-7-completion.md) §7's
deferred follow-up. The M7.3 `phonemizer-provider-piper` shipped a
hardcoded phrase-table stopgap; this spike replaces it with a real
espeak-ng-in-wasm build.

**Outcome: success.** Option 4.A (wasi-sdk build) works. The composed
Inflect artifact now phonemizes arbitrary English input via bundled
espeak-ng, and the M7 e2e path still produces bit-exact audio
(MD5 `65c75c8498be18675f140118953cb406`) against the M5 baseline.

## 1. Toolchain

- **wasi-sdk 33.0+m** (`~/.local/wasi-sdk`, clang 22.1.0-wasi-sdk, wasi-libc
  161b3195fc25). Already installed on the target machine; not fetched
  during this spike. `~/.local/wasi-sdk/share/cmake/wasi-sdk-p1.cmake`
  is the CMake toolchain file.
- **espeak-ng git commit `84a37de`** (2026, master at spike time).
  Cloned to `~/git/espeak-ng`, not vendored inside the cognition repo.
- **cargo-component 0.21.1**, **wac 0.10.1**, **wasm-tools 1.252.0**,
  **wasmtime 46.0.1**, **rustc 1.97.1**. No version bumps needed.

## 2. What Option 4.A cost

The plan estimated "1–3 days of build fiddling". Actual: ~1 focused
half-day. The path from empty scratch to the composed component
producing bit-exact output was:

1. `cmake … make espeak-ng` for wasi-sdk cross-compile. One patch
   required (see §3 below). Result: `libespeak-ng.a` (520 KB) +
   `libucd.a` (196 KB).
2. Rust FFI stub against `espeak_Initialize`,
   `espeak_SetVoiceByName`, `espeak_TextToPhonemesWithTerminator`,
   `espeak_Terminate` (four functions, `src/espeak.rs`).
3. `build.rs` — link the two `.a` files as
   `cargo:rustc-link-lib=static=…` on wasm32 targets, and stream the
   `vendor/espeak-ng-data/` tree into an `include_bytes!` blob under
   `$OUT_DIR/embedded_data.rs`.
4. WASI data-blob write: on first `phonemize()` call, extract the
   embedded tree to `/espeak-ng-data/` on the preopened filesystem,
   then call `espeak_Initialize("/", DONT_EXIT)`.
5. Piper-parity clause-terminator handling: match
   `piper-phonemize/src/phonemize.cpp` lines 41–130 (mask terminator
   with `0x000F_FFFF`, compare against `CLAUSE_PERIOD`/`_QUESTION`/…
   verbatim, join sentences with single spaces).
6. Embedder: add a `preopened_dir` in `WasiCtxBuilder` on the M7.5
   embedder so the phonemizer has somewhere to write the espeak-ng-data
   tree. Per-instance host tempdir; ~1.3 MB of first-call extraction
   overhead (idempotent thereafter).

## 3. Blockers, workarounds, footnotes

**One patch to espeak-ng's compat shim.**
`src/include/compat/wctype.h` unconditionally remaps `iswXXX(wint_t)` to
`ucd_isXXX(uint32_t codepoint_t)`, which conflicts with wasi-libc's own
`iswXXX` declarations. The existing guard for Emscripten needed to be
extended:

```diff
-#ifndef __EMSCRIPTEN__
+#if !defined(__EMSCRIPTEN__) && !defined(__wasi__)
 #include <ucd/ucd.h>
```

Upstream candidate. Not blocking (spike keeps it as a local patch
applied to the `~/git/espeak-ng` clone; the resulting `.a` is what
we ship).

**One libc stub required.** wasi-libc doesn't provide `tmpnam` (it's
deprecated). `src/libespeak-ng/soundicon.c` references it, but only from
`SetSoundIcon` / `LoadSoundFile2` — dead code on the phonemize path.
Provided as a `vendor/stubs.c` that returns NULL, compiled via `cc-rs`
at wasm32-wasip1 and linked alongside `libespeak-ng.a`. If soundicon
code is ever reached at runtime on the wasm side it will fail cleanly
rather than link-error at build time.

**Data-blob strategy.** Chose "embed via `include_bytes!` + extract to
WASI on first call" over the alternatives (rewrite espeak-ng's `fopen`
calls to hit a memory blob; ship data alongside the wasm). Extraction
is idempotent — the phondata sentinel check short-circuits repeat
calls in the same process. `WasiCtxBuilder::preopened_dir(scratch,
"/", DirPerms::all(), FilePerms::all())` on the M7.5 embedder is
sufficient; no wasmtime hackery. Cold write cost is one-off per
tempdir lifetime.

**Cross-compilation intonations.** Espeak-ng's CMake tries to run its
own `espeak-ng` binary during the build to compile intonation tables.
On a wasi-sdk cross-build that binary doesn't exist. Disabled via
`-DCOMPILE_INTONATIONS=OFF`; the pre-built intonations file from a
sibling native build under `~/git/espeak-ng/build-native/` is what
we ship in `vendor/espeak-ng-data/`.

**Async/sonic/klatt/mbrola/speechplayer/tests OFF.** All disabled at
CMake config time; none are relevant to phonemize-only usage.

**No wasi-sdk missing-features problems.** The build compiled with a
single Rust warning (unused `espeak_Terminate` FFI decl — kept for
completeness; annotated `#[allow(dead_code)]`).

## 4. Verification

### Piper-phonemize parity check

9 fixture inputs. 8/9 byte-for-byte matches. The one divergence:

| Input             | Our output              | Piper output            |
|-------------------|-------------------------|-------------------------|
| "One two three four five." | `wˈʌn tˈuː θɹˈiː fˈɔːɹ fˈaɪv.` | `wˈʌn tˈuː θɹˈiː fˈoːɹ fˈaɪv.` |

Vowel difference in "four" (`ɔ` vs `o`). Attributable to dictionary
drift between our espeak-ng commit (84a37de, 2026 master) and the
older revision piper-phonemize v1.4.7 was built against. Not
reproducible from our end; upstream espeak-ng owns the dictionary.
No effect on the M7 baseline sentence (which contains no such word).

Reproduce (from the cognition repo root):

```sh
cargo run --example test_phon --release -p inflect-component-wasmos-host -- \
    "A small voice can still have something meaningful to say."
# → ɐ smˈɔːl vˈɔɪs kæn stˈɪl hæv sˈʌmθɪŋ mˈiːnɪŋfəl tə sˈeɪ.
```

vs. piper reference:

```sh
cd /Users/zacharywhitley/git/inflect-tts/inference-nodejs
node /Users/zacharywhitley/git/cognition/crates/inflect-component-host/scripts/phonemize.js \
    "A small voice can still have something meaningful to say."
# → ɐ smˈɔːl vˈɔɪs kæn stˈɪl hæv sˈʌmθɪŋ mˈiːnɪŋfəl tə sˈeɪ.
```

Byte-for-byte identical.

### Downstream MD5

```
cargo test -p inflect-component-wasmos-host --release --tests
```

`synthesize_matches_m5_baseline_via_wasmos_composition` still passes
with MD5 `65c75c8498be18675f140118953cb406` — bit-exact match to M5
and to the M7 hardcoded-table baseline. Because our phonemizer's
output on the baseline sentence is the same 62-byte IPA string piper
produces, the entire downstream pipeline (tokenization → ORT encoder
→ z_p → ORT decoder → WAV encoding) is byte-identical to M5.

### Artifact size

| Artifact                                     | M7.3 (stopgap) | M4.6 (real)  |
|----------------------------------------------|---------------:|-------------:|
| `phonemizer_provider_piper.wasm`             |         79 KB |     1.4 MB   |
| `inflect.composed.wasm`   (full wac plug)    |        1.5 MB |     2.9 MB   |
| `inflect.partial.wasm`    (phonemizer only)  |        1.4 MB |     2.7 MB   |

Delta of +1.4 MB on the phonemizer component: ~700 KB of espeak-ng +
ucd `.a` code, ~1.3 MB of espeak-ng-data (English-only slice —
phondata, phontab, phonindex, intonations, en_dict, lang/gmw/en*,
voices/!v/*). Some of the voices/!v tree is probably prunable
further; not chased.

The `wasmos-provider-manifest` custom section is still present at
611 bytes and still parses correctly with `wasm-tools objdump`.

### WIT surface

`wasm-tools component wit` on the built component still shows
`world phonemizer-provider` exporting `tegmentum:inflect/phonemizer`.
The only new imports on the wasm side are the `wasi:filesystem/*` and
`wasi:cli/*` capabilities the extracted-blob write needs.

## 5. What was kept out of scope

- **Deleting the `phonemize` import in `wit/world.wit`** and the
  corresponding subprocess-based host shim in
  `crates/inflect-component-host/src/host/phonemizer.rs`. The M5 host
  (vanilla wasmtime driver) still consumes the un-composed
  `inflect_component.wasm` and satisfies the phonemizer import via the
  Node subprocess. Removing that path is a larger refactor — either
  the M5 host needs to load the new provider component as a nested
  wasm, or `inflect-component` itself has to bundle espeak-ng too. Both
  are natural follow-ups; neither is required for Option 4.A to be
  "done" in the sense the plan asked.
- **Browser path.** `web/src/host/phonemizer.js` still uses the
  `phonemizer` npm package. Migrating that to the same
  provider-component pattern is Milestone 6 territory.
- **Vendoring espeak-ng source into the cognition repo.** The `.a`
  files (~700 KB) and the English data slice (~1.3 MB) are committed
  under `crates/phonemizer-provider-piper/vendor/`. A future
  clean-up could switch to a source-build via cc-rs / cmake-rs and
  drop the pre-built `.a`s; not chased in this spike.
- **Prune voices/!v further.** ~416 KB of voice variants that en-us
  doesn't strictly need but does enumerate at init. Save 300 KB at
  the cost of some fragility (removing files espeak-ng reads via
  `readdir`).

## 6. Where the changes live

Nine files touched:

| File                                                     | Change |
|----------------------------------------------------------|--------|
| `crates/phonemizer-provider-piper/src/lib.rs`            | Replaced phrase table with FFI-driven `phonemize` |
| `crates/phonemizer-provider-piper/src/espeak.rs` (new)   | Rust FFI over espeak-ng, clause-terminator mapping |
| `crates/phonemizer-provider-piper/build.rs` (new)        | Static-link `.a` on wasm; generate embedded_data.rs |
| `crates/phonemizer-provider-piper/Cargo.toml`            | `[build-dependencies] cc` |
| `crates/phonemizer-provider-piper/vendor/lib/*.a` (new)  | Pre-built espeak-ng + ucd for wasm32-wasip1 |
| `crates/phonemizer-provider-piper/vendor/include/**`     | espeak-ng public headers (for future bindgen) |
| `crates/phonemizer-provider-piper/vendor/stubs.c` (new)  | `tmpnam` stub |
| `crates/phonemizer-provider-piper/vendor/espeak-ng-data/**` | English data slice |
| `crates/phonemizer-provider-piper/README.md`             | Rewritten for the M4.6 shape |
| `crates/inflect-component-wasmos-host/src/host/mod.rs`   | Preopen a scratch dir at `/` for phonemizer FS |
| `crates/inflect-component-wasmos-host/Cargo.toml`        | `tempfile` moved from dev-deps to deps |
| `crates/inflect-component-wasmos-host/examples/test_phon.rs` (new) | Standalone CLI for piper-parity diffing |
| `docs/milestone-4-6-spike.md` (this file)                | Spike outcome doc |

## 7. Where next

If we care about making the composed component truly self-contained
(no host preopen required), the cleanest path is:

- Replace the `include_bytes!` + extract-to-FS approach with a
  patched espeak-ng that reads data from a `void*` blob directly.
  Espeak-ng has ~10 `fopen(_, "rb")` sites for data files; wrapping
  those in a shim that dispatches to an in-memory blob is a bounded
  fix. Removes the WASI-filesystem-preopen requirement on the
  embedder — the phonemizer becomes a pure computation.

Otherwise, the useful follow-ups are on the "consolidate the M4.6
gains" axis:

- Delete `crates/inflect-component-host/scripts/phonemize.js` and the
  Node-subprocess phonemizer host, switching the M5 vanilla-wasmtime
  driver to load `phonemizer-provider-piper.wasm` as a nested
  component (or compose it into the vanilla path too).
- Move `phonemizer` out of `wit/world.wit` entirely and into a
  provider-only WIT if we're sure no non-provider path will ever
  satisfy it.
- Wire the same espeak-ng bundle into the browser path so the
  `phonemizer` npm package can go too.
- Prune voices/!v further, or gzip-then-embed the data blob to
  shave ~600 KB.
- Migrate the pre-built `.a`s to a source build in `build.rs`.
