# Two-layer platform interface

Status: active (2026-10-12). Supersedes the ad-hoc layering that fell
out of the Mohabi/Sapera SQLite integration ([[mohabi-wasmos-sqlite-
integration]], [[sapera-wasmos-sqlite-integration]]) — the pattern is
now the architectural contract.

## The contract

Every capability WasmOS exposes to a language runtime (JavaScript via
Mohabi, Python via Sapera, future runtimes) is served through **two
distinct layers**:

### Layer 1 — mechanical adapter (generated)

- One per language runtime, generated once from a canonical interface
  description (Web IDL for browser-shaped APIs; WIT for wasmos-native
  services).
- Direct one-to-one mapping of methods, attributes, resources.
- Argument / return marshalling (Python types ↔ WIT values; JS values
  ↔ WIT values).
- Opaque resource handles (numeric IDs, lifetime via explicit drop).
- Generic exception on WIT `result::Err` — the raw error type the
  binding generator emits, no translation.
- No ergonomic sugar. No context managers. No iterator protocols. No
  keyword-argument fluency. No platform-specific naming.
- **Convention names:**
  - JS: `*.runtime-guest.mjs` under a `generated/` dir (what
    `wit-js-bindgen --role runtime-guest` emits today).
  - Python: `_<name>_cap` C extension matching Sapera's existing
    `cpython-ext/_*_cap/` convention. `_wasmos_sqlite_cap`,
    `_wasmos_canvas_cap`, etc.

### Layer 2 — platform-idiomatic surface (hand-authored)

- One per language runtime, per capability.
- Wraps Layer 1; **never bypasses it**.
- Owns ergonomics:
  - Context managers (`with db: …`, `with canvas.path() as p: …`).
  - Pythonic exception hierarchies (`AuthorizationError`,
    `IntegrityError`, …) layered over the generic Layer-1 exception.
  - Iterator protocols (`for row in result_set: …`).
  - Keyword arguments with defaults.
  - Convenience / composite methods (`fetchall`, `executemany`,
    `fill_rect(x, y, w, h)` lowered to multiple Layer-1 calls).
  - Platform naming conventions (snake_case for Python; camelCase or
    the Web IDL spelling for JS).
  - Event-loop integration (asyncio adapters where WIT is async).
- **Convention names:**
  - Python: `wasmos.<capability>` module (`wasmos.sqlite`,
    `wasmos.canvas`). The low-level `_<name>_cap` import is an
    implementation detail, never surfaced to Python developers.
  - JS: `@wasmos/<capability>` or a bare module name per Mohabi's
    publishing convention. Often very thin or absent — see below.

## Why two layers

- **Generator stays stupid-simple.** It never has to understand
  platform idioms; it compiles one Web IDL or WIT into one C or JS
  file and stops. Correctness scales with the number of interface
  definitions, not with the product of (interfaces × ergonomic
  conventions × platform teams).
- **Platform ergonomics evolve independently.** The DB-API 2.0 style
  for `wasmos.sqlite` lives entirely in Layer 2; redesigning it to a
  more async-first shape doesn't touch the generated adapter.
- **New runtimes bootstrap fast.** A new language only has to add
  (a) its own Layer-1 emitter output mode, and (b) hand-written
  Layer-2 wrappers for the capabilities it uses. Rust-side providers
  (which serve the WIT) are language-agnostic and are reused as-is.
- **The authority invariant [[wasmos-authority-invariant]] stays
  intact.** Both layers sit above the capability boundary; neither
  can bypass `AuthorizedHostCall` because they both reach the host
  only through WIT.

## The discipline rules

1. **Layer 2 wraps Layer 1 but never bypasses it.** Every call that
   reaches the host goes through generated Layer-1 code. Layer 2
   never dispatches to a WIT method directly, never crafts WIT value
   structs by hand.
2. **Layer 1 never reaches for platform idioms.** No `with` blocks,
   no properties, no exception subclasses, no snake_case renaming,
   no "convenience" composite methods.
3. **Layer 1 is regeneratable.** Edits made to a generated file are
   lost on the next regeneration; by rule all platform-specific
   polish moves to Layer 2.
4. **Layer 2 is per-platform.** A `wasmos.canvas` in Python and the
   JS equivalent are independently hand-authored. They do not share
   source. Layer 1 is what they share.
5. **The Rust-side provider is written once.** It implements the WIT
   that both Layer 1 adapters generate against. Adding a third
   runtime does not require a new provider.

## When Layer 2 is thin (and when it isn't)

- **JS Layer 2 is often very thin or absent.** Web IDL was designed
  for JS; `canvas.fillRect(x, y, w, h)` in the generated adapter is
  already idiomatic JS. The hand-authored Layer 2 is usually either
  (a) a direct re-export of the generated module, or (b) a trivial
  wrapper that adds JSDoc or type refinements.
- **Python Layer 2 earns its keep.** Web IDL and C-level WIT bindings
  are not Pythonic; properties, context managers, generators, and
  snake_case naming all live here. Expect ~50-200 lines of hand-
  authored Python per capability.
- **Future runtimes vary.** Lua / Fiji / anything with its own
  idioms will have its own Layer 2.

## Interface sources

- **Browser-shaped APIs** (Canvas, DOM, Fetch, …): canonical Web IDL
  from the relevant W3C/WHATWG spec. `wit-js-bindgen` ingests Web
  IDL directly (6B infrastructure).
- **WasmOS-native services** (SQLite, DuckDB, TPM, PKCS#11,
  identity, …): WIT authored in-tree under `wit/deps/wasmos-*/`.
  Web IDL doesn't model streams, typed resources, or capability
  authority; WIT is the authoring surface here.
- **Both** flow through the same two-layer contract. The Layer-1
  generator consumes whichever source applies; Layer 2 doesn't care.

## Emitter contract (Layer 1 generation)

A future `wit-js-bindgen --role cpython-ext` emitter MUST produce,
given a WIT world importing an interface `pkg:ns/iface@ver`:

```
<out>/_<name>_capmodule.c          CPython module file
<out>/gen/<name>_cap_import.c      wit-bindgen-c output
<out>/gen/<name>_cap_import.h      wit-bindgen-c output
<out>/gen/<name>_cap_import_component_type.o   wit-bindgen-c output
<out>/pyforge-pkg.toml             Sapera build descriptor
```

- The CPython module name is `_<name>_cap` (matching Sapera's
  convention).
- Every WIT method becomes a Python callable at module level, named
  by WIT convention (snake_case preserved, resource prefix elided
  — e.g. `[method]context.fill-rect` → `_wasmos_canvas_cap.fill_rect`).
- Resource `own<T>` and `borrow<T>` cross the FFI as Python ints
  (the WIT ABI's underlying i32 handle). Resource lifetime is
  Layer 2's problem.
- WIT `result::Err` raises a generic Python exception named
  `_<name>_cap.Error`.
- No ergonomic sugar.

The emitter LANDED 2026-10-12 as `wit-js-bindgen --role cpython-ext`:
`crates/wit-js-bindgen/src/emit/cpython_ext.rs`. Running it against
the Canvas WIT reproduces the pilot's Layer 1 and the cross-language
acceptance test still passes. Scope coverage:

- **v0.1 (shipped):** primitives (bool, s8-s64, u8-u64, f32-f64,
  string), resource `own<T>` / `borrow<T>` as integer handles,
  static constructors, resource methods, resource drops, void
  return, primitive returns, `own<T>` return.
- **v0.2 (scoped follow-on):** records, lists, variants, `option<T>`,
  `result<T, E>` with Python exception translation,
  `enum`, `flags`. Validation target: regenerate
  `_wasmos_sqlite_capmodule.c` + run the existing 9/9 Sapera tests
  against the generated version.

## Reference instances

- `wasmos.sqlite` (Python) — Layer 2 over `_wasmos_sqlite_cap` Layer
  1. See [[sapera-wasmos-sqlite-integration]].
- The Mohabi SQLite integration shows the JS side: generated
  `sqlite.runtime-guest.mjs` serves as Layer 1 and is used directly
  (no explicit JS Layer 2 — the Web IDL / WIT shape is already
  JS-idiomatic). See [[mohabi-wasmos-sqlite-integration]].
- `wasmos.canvas` (pilot, in flight) — the first instance where both
  JS and Python consume a Web-IDL-defined browser API through this
  two-layer contract against one Rust-side recorder provider.

## Related

- [[wasmos-authority-invariant]] — the invariant both layers preserve.
- [[wasmos-compatibility-vs-ownership]] — Layer 2 owns platform
  compatibility; WasmOS owns the WIT contract + authority; the
  provider owns the implementation.
- [[use-wit-js-bindgen-not-jco]] — Layer 1 for JS always goes through
  `wit-js-bindgen`, never `jco`.
