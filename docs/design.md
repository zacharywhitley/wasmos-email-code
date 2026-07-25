# wit-js-bindgen — design note

Scope, non-goals, and MVP shape for the WIT → JavaScript / TypeScript
bindings generator. Written before any code — the goal is to make the
tool's shape reason-about-able and to make the coupling with
`@tegmentum/wasm-cm` explicit.

- Status: **Draft**.
- Referenced by: [`README.md`](../README.md),
  [`release-cadence.md`](release-cadence.md).

## Two roles: consumer and implementer

Any WIT interface has two possible JS emissions. The `--role` flag
picks which one.

- **`--role=consumer` (default).** JS *calls* a wasm module that
  exports the WIT. Emits `instantiate(module, imports)` returning
  typed exports. Output file stem: `<world>.mjs` + `<world>.d.ts`.

- **`--role=implementer`.** JS *satisfies* a WIT that some wasm module
  imports. Emits `createImportBag(impls, memoryProvider)` returning a
  `WebAssembly.Imports` bag keyed by interface identifier. Output file
  stem: `<world>.impl.mjs` + `<world>.impl.d.ts`.

Same WIT, same canonical-ABI math, opposite direction. The consumer's
`_lift_*` becomes the implementer's argument-lift on the wasm boundary;
the consumer's `_lower_*` becomes the implementer's return-lower. The
per-type marshal helpers are shared verbatim.

**Namespace convention.** In implementer mode, the wasm-side key of
each entry in the emitted bag is the interface identifier
(e.g. `browser:crypto/random`) — the same shape a consumer wasm module
would use for its import declarations. No `#` suffix; that's an
export-side convention.

**Memory boundary.** `createImportBag` takes a `memoryProvider` with
lazy `memory()` and `realloc(oldPtr, oldSize, align, newSize)`
callbacks. Both are invoked at every wasm-import call site, not once
at bag creation — the wasm instance doesn't exist yet when the bag is
built. Standard usage pattern:

```js
const box = { instance: null };
const bag = createImportBag(impls, {
    memory: () => box.instance.exports.memory,
    realloc: (o, os, a, s) => box.instance.exports.cabi_realloc(o, os, a, s),
});
box.instance = (await WebAssembly.instantiate(module, { ...bag })).instance;
```

**Symmetric direction walking.** Implementer mode considers both the
world's imports and its exports as things the JS satisfies. A world
written as `world foo { export bar; }` (the browser-wit "host world"
style — the host provides `bar`) and one written as
`world foo { import bar; }` (the wasm-module-imports-bar style) both
produce the same implementer bindings for `bar`. This keeps the tool
usable from both perspectives without forcing a WIT rewrite.

**Combined invocation.** `--role consumer,implementer` emits both
sides in a single pass — useful for symmetric WITs where the same
code base holds both an in-JS caller and an in-JS host implementation.

**Out of scope for the roles split.** Async funcs return `Promise<T>`
in both roles; the subtask scheduler is caller-supplied either way.
Guest-exported resources in consumer mode remain class-shaped exports;
implementer mode treats every reachable resource as host-shaped
(user-supplied class, handle-table-managed).

## The jco split

jco has historically bundled two concerns into one tool:

- **Operation A — Component Model understanding.** Parse component
  binaries, validate them, extract types, compute canonical-ABI lift
  and lower recipes, manage resources, execute components. Fundamentally
  target-agnostic — a component `.wasm` file is the same object whether
  the eventual host is JS, Python, or a Rust embedder.
- **Operation B — Language binding emission.** Given a WIT world (or
  the WIT recovered from a component), emit host-language glue that
  marshals values across the canonical ABI. This is target-specific —
  every language does it differently.

`wasm-cm` owns Operation A. This tool owns Operation B, for
JavaScript. Other bindgen tools (`wit-rust-bindgen` upstream, various
Go / Python / Ruby generators) own B for their respective languages.

The clean split matters for two reasons that keep showing up in
practice:

1. **Runtime footprint.** Consumers of just the bindings don't want
   the whole CM runtime pulled in. A build-time tool that emits JS
   doesn't need to embed an interpreter.
2. **Reuse across ABIs.** If the tool speaks WIT natively (not
   "component binaries with WIT recovered from them"), it can be
   pointed at any WIT source of truth — a service definition, a
   guest-authored crate, a WASI spec — and produce bindings without
   needing a compiled component in the picture.

## Scope

**In scope:**

- Accept WIT input (files, packages, or an IR handed off from
  wasm-cm's parser).
- Emit TypeScript type definitions for the world's exports and imports.
- Emit JavaScript marshaling code that lifts and lowers values through
  the component-model canonical ABI, matching wasm-cm's implementation
  exactly.
- CLI entry point (`wit-js-bindgen <wit-file> -o <out-dir>`).
- Node-callable library entry point for build tools.
- Long-term: compile the tool itself to wasm so it can run in the
  browser / Workers at request time when needed (parallels wasm-cm's
  own thesis).

**Out of scope:**

- Executing components (that's wasm-cm's job).
- Emitting bindings for languages other than JavaScript / TypeScript.
- Transpiling components (that's jco's / jco-transpile's territory;
  their scope is (Operation A ∪ Operation B), ours is B alone).
- Runtime introspection or reflection over live components.
- Producing anything other than source text — no bundling, no
  minification, no packaging.

## World composition (`include`)

Supported end-to-end. wit-parser resolves `include` statements at
parse time by flattening the included world's imports and exports
into the child world; the emitter walks the composed set and never
sees `include` as its own item kind. Consequences:

- **Basic includes** (`include parent`) merge parent's imports and
  exports into child. Child's own items come first in wit-parser's
  iteration order; included items follow.
- **Renames** (`include parent with { foo as bar }`) apply at flatten
  time. The renamed name propagates through to both the JS surface
  and the wasm-side import/export key. Note the WIT parser rejects
  a trailing `;` after the closing brace — `with { ... }` is
  statement-terminating on its own.
- **Transitive includes** flatten transparently; a grandchild seeing
  A → B → C behaves as if it declared A + B + C's items directly.
- **Cross-package includes** (`include upstream:base/base`) require
  the input to be a WIT package directory with `deps/upstream/` on
  disk; wit-parser can't resolve external packages from a single
  file input.

Fixture coverage: 50–53 (basic / rename / transitive / cross-package).

## Non-goals worth naming

- **Not a jco fork.** jco solves a superset problem with a
  different architecture. wit-js-bindgen aims at a smaller,
  sharper artifact.
- **Not a WIT parser from scratch.** WIT parsing lives in
  `wasm-cm/crates/wasmcm-parser`. This tool consumes what that crate
  produces (or an IR derived from it), never re-parses independently.
- **Not a canonical-ABI implementation.** Canonical-ABI lift and
  lower rules live in `wasm-cm/crates/wasmcm-canonical`. This tool
  emits JS that calls into that logic (at build time) or embeds the
  lift/lower recipes it received from that crate (in the generated
  source).

## Coupling with wasm-cm

The "canonical" in canonical ABI does most of the work here — two
implementations that both correctly follow the spec at the same
version will agree by construction. Structural coupling shortens
the remaining risks (spec-version drift, ambiguities in
under-specified corners) to zero:

**wit-js-bindgen depends on wasm-cm's crates for the canonical-ABI
implementation.** Specifically:

- `wasmcm-parser` — WIT lexing / parsing (if consuming raw WIT text).
- `wasmcm-types` — the WIT type system + associated invariants.
- `wasmcm-canonical` — lift / lower rules, offset math, encoding
  decisions. This is the load-bearing shared truth. Never
  re-implemented here.
- `wasmcm-ir` — the canonical-form representation this tool prefers
  to receive as input.

Divergence is not a coordination problem — it's a shared-code
guarantee. Bug fixed once in `wasmcm-canonical`, both wasm side and
generated JS side benefit; spec version bumped once, both bump
together.

## WIT text input (MVP note)

The MVP uses upstream `wit-parser` (bytecode-alliance/wasm-tools) as
its WIT-text front-end. `wasmcm-parser` decodes component *binaries*
via `wasmparser`; it has no WIT-text parser today. A shared WIT-text
parser in `wasm-cm` — which would let both projects trust the same
source-of-truth for WIT lexing, type identity, and package
resolution — is a follow-up. Until then, the coupling with `wasm-cm`
is agreement on the canonical-ABI spec version and on the emission
conventions listed below (matched to jco for consumer familiarity).

## IR handoff format

Preferred input mode: a `wasmcm-ir::World` value (or serialized form)
already produced by wasm-cm. Advantages:

- Skips redundant parsing.
- Guarantees identical WIT semantics between wasm-cm and this tool
  (same parser, same validation, same type identity).
- Enables the runtime-in-wasm story down the road: a Worker holds a
  wasm-cm instance that has parsed a component's WIT, hands the IR
  to a wasm-compiled wit-js-bindgen instance, receives JS source
  text, evaluates it to link the component's exports to caller JS.

Fallback input mode: raw WIT text or a WIT package directory. Handled
by calling into `wasmcm-parser` directly. Same code path downstream.

The IR format itself is owned by wasm-cm
([ADR-003 — Component IR](https://github.com/tegmentum/wasm-cm/blob/main/docs/decisions/ADR-003-component-ir.md)),
not this tool. Format evolution follows wasm-cm's versioning; this
tool declares a compatible IR range in its `Cargo.toml`.

## JS emission conventions

Load-bearing decisions the tool commits to, subject to revision
before v1.0:

- **Module format:** ES modules. Emit `.mjs` or `.js` (with
  `"type": "module"`) — no CommonJS output.
- **TypeScript:** always emit `.d.ts` alongside JS; the JS is
  callable from plain JavaScript, the `.d.ts` is optional but
  strongly recommended.
- **Async surface:** methods that map to synchronous canonical-ABI
  operations return values directly; methods on `future<T>` or
  `stream<T>` return `Promise<T>` and `AsyncIterable<T>`
  respectively. Async-marked functions (`async func`) always return
  `Promise<T>` on the JS side. The `--async-mode` split from jco is
  not exposed; we pick the correct behavior per WIT signature.

  **`--async-imports` (JSPI opt-in for sync-declared imports).**
  Some sync-declared imports are inherently async on some targets —
  `wasmos:host/http#fetch` on browser / Workers is the canonical
  example: WIT declares it as `func(req: request) -> result<response,
  error>`, but any real implementation returns a `Promise`. The
  `--async-imports` flag names those imports at transpile time:

  ```
  wit-js-bindgen ... --async-imports 'pkg:name/iface[@ver]#fn'
  wit-js-bindgen ... --async-imports 'pkg:name/iface[@ver]'       # every fn
  wit-js-bindgen ... --async-imports 'freestanding-fn'
  ```

  Entries are comma-separated within one flag and the flag may be
  passed multiple times. Matched imports are emitted as
  `new WebAssembly.Suspending(async (...args) => { ... await ... })`
  so a Promise-returning JS impl suspends the calling wasm frame
  (JSPI) instead of being silently mis-lowered. The WIT surface is
  unchanged — this is a JS-side transpile choice, not a WIT edit.

  The emitted module fails loud at load time
  (`WebAssembly.Suspending !== "function"` → thrown Error) on hosts
  without JSPI. No silent fallback: the whole point of the flag is to
  admit an async contract at the boundary, and a sync stub that
  silently drops the Promise would be a footgun.

  Traps to know about:
  - A Suspending-wrapped import only actually suspends when the wasm
    export was invoked through a `WebAssembly.promising` wrapper (the
    JSPI export side) or via an async component-model task. Calling
    the raw wasm export directly with a Suspending import in play
    throws `WebAssembly.SuspendError`. Consumer-role callers who need
    that wrap can reach the underlying instance via the
    `exports._instance` escape hatch (non-enumerable).
  - The Promise the JS impl returns is single-shot; the wasm resumes
    once with the resolved value. Reentrancy across suspension is the
    caller's problem, not the flag's.
  - Suspending inherits ambient async behavior — if the impl throws /
    rejects, the wasm sees a trap on resume, not a silently-swallowed
    error.
- **Future / stream wire:** waitables are i32 handles on the wire;
  the runtime keeps a `_futureTable` / `_streamTable` (freelist-
  backed like resources) that maps handles to Promise / AsyncIterable
  instances. `_liftFuture` / `_lowerFuture` and
  `_liftStream` / `_lowerStream` bridge the boundary. Actually
  running the async wire against a live wasm requires a **subtask
  scheduler** the caller supplies — JSPI in the browser / Node 22+,
  or a shim elsewhere. wit-js-bindgen emits the call sites; it does
  not embed the scheduler.
- **Error-context:** emitted as `class ErrorContext extends Error`
  with a `debugMessage()` accessor per the CM spec. Handle-table
  backed (`_errCtxTable`) like resources.
- **Resource lifetime:** WIT `resource` types become JS classes with
  a `[Symbol.dispose]` method (matching ECMAScript's explicit
  resource management proposal) + a `drop()` fallback for
  environments without dispose semantics.
- **Records:** emitted as plain JS objects with WIT field names in
  camelCase (WIT's kebab-case source, camelCase JS output).
- **Variants:** emitted as `{ tag: "case-name", val?: … }` (matching
  jco's shape — pragmatic, since existing consumers know this
  pattern).
- **Options:** JS `undefined` for `none`, the raw value for `some`.
- **Results:** `{ tag: "ok" | "err", val: … }` (matching jco).
- **Enums:** plain string literal types.
- **Flags:** JS object with boolean fields.
- **Char / string:** JS `string` (assume UTF-16 on the JS side;
  canonical-ABI handles the transcoding to the wasm-side encoding).
- **Numeric widths:** `s8`..`s32` → JS `number`; `u8`..`u32` → JS
  `number`; `s64`/`u64` → JS `bigint`; `f32`/`f64` → JS `number`.

## MVP milestone

The smallest thing that can prove the tool is real:

1. Consume a WIT world with primitive types + records + option +
   result (no resources, no async, no lists).
2. Emit a `<world-name>.js` + `<world-name>.d.ts` pair.
3. Round-trip test: hand-write a wasm-cm component that exports the
   world; use the generated JS to call it; verify values arrive
   correctly on both sides.

Once that passes: extend to lists, variants, enums, flags, then
resources, then async (`future` / `stream`). Each extension gets its
own contract test that survives wasm-cm IR revisions.

## Supported today

Landed post-MVP, tested against snapshot fixtures:

- **Interface-typed imports and exports.** Interface imports appear
  to JS as `imports["pkg:name/iface"] = { fnName: … }`; interface
  exports appear as nested objects `exports["pkg:name/iface"].fnName`.
  Wasm-side namespacing matches the wit-component convention
  (`pkg:name/iface` for imports, `pkg:name/iface#fn` for exports).
- **Inline interfaces** (`import x: interface { … }`) — namespaced
  by the local name `x`.
- **Cross-interface `use`** — `use A.{foo}` in interface B resolves
  transitively; each type gets one canonical lift/lower helper,
  reused from every interface that references it.
- **Multi-interface worlds** — any mix of interface + world-level
  imports and exports; deterministic emission order (interfaces
  sorted by fully-qualified identifier).
- **Resources** (interface-owned). Guest-exported resources become
  JS classes with a real WIT constructor, instance methods (`self`
  handle threaded implicitly), static methods, and `drop()` /
  `[Symbol.dispose]()` that call `[resource-drop]RES`. Host-imported
  resources: user supplies a class in the imports bag; a per-resource
  handle table maps guest-facing i32 handles to JS instances, wired
  through `[constructor]`, `[method]`, `[static]`, and
  `[resource-drop]` wasm imports. `own<T>` and `borrow<T>` share the
  same JS class type — the wire is identical (single i32 handle),
  and MVP does not enforce transfer semantics past the call
  boundary. World-level bare resources are not yet handled (they
  must sit inside an interface).
- **`future<T>` / `stream<T>` / `error-context` — type surface and
  wire scaffolding.** Async-marked functions return `Promise<T>`;
  `future<T>` typedefs map to `Promise<T>`; `stream<T>` to
  `AsyncIterable<T>`; `error-context` to `class ErrorContext extends
  Error`. Handle tables (`_futureTable`, `_streamTable`,
  `_errCtxTable`) sit in the inlined runtime and mediate the i32-
  handle wire in both directions. **What is not embedded:** the
  subtask scheduler (start-subtask / task-wait / cancel dance). The
  caller supplies that runtime — JSPI in the browser and Node 22+, a
  polyfill or a synchronous-Promise-drain shim elsewhere. Fixtures
  40–44 cover future-scalar, stream-bytes, stream-record,
  async-cancel, and error-context type shapes.

## Not decided in this doc

- **CLI structure.** Whether one binary or a small kit; whether it
  exposes wasm-cm's IR dump as a separate command; flag surface for
  emission tweaks (target `browser` vs `node` differences, JSPI
  hints, etc.).
- **Runtime-callable shape.** Whether the tool ships an npm package
  wrapping a wasm build (browser + Workers callable) or stays
  build-time-only initially.
- **Test harness.** What proves emission matches wasm-cm's canonical
  behavior across the WIT type universe — probably contract tests
  hand-authored in both directions, but the exact shape is a
  Milestone-1-planning decision.
- **First integration target.** Whether `wasmos-host-js` moves to
  consuming generated bindings on Day 1 or waits until the MVP
  covers the full WIT surface it currently uses.

## References

- [`wasm-cm`](https://github.com/tegmentum/wasm-cm) — Component
  Model implementation this tool couples with.
- [Component Model canonical ABI spec](https://github.com/WebAssembly/component-model/blob/main/design/mvp/CanonicalABI.md)
  — the source of truth both sides implement.
- [WIT reference](https://component-model.bytecodealliance.org/design/wit.html)
  — the language this tool consumes.
- [jco](https://github.com/bytecodealliance/jco) — upstream
  transpiler; the tool this design responds to and separates from.
