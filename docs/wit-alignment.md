# WIT alignment: `wasmcm:host`, `wasip2:host`, `wasmos:runtime`

**Status:** Design proposal. No WIT edits yet — this document is the
plan a follow-up fork executes mechanically.

## 1. Executive summary

Three WIT families across three repos describe boundaries between
guest wasm and its host. Their vantage points differ, so overlap is
partial — perhaps 30–40% of concepts recur — but the recurring
concepts drift on names, error shapes, and payload discipline. Left
alone, the drift compounds: `wit-js-bindgen`, `wasmcm-host-shim`, the
Endive Java shim, and the browser adapter each end up re-encoding the
"same" ideas in slightly different vocabularies, and tool authors
learn a different dialect per boundary.

Alignment scope is deliberately **naming, error taxonomy, keyword
hygiene, and packaging discipline** — not conceptual unification. The
three interfaces stay separate; each still owns its own resources and
verbs. What they share becomes shared *by construction* via a new
`tegmentum:common@0.1.0` package supplying an error vocabulary,
handle-style guidance, and a small set of primitive record shapes.

The three WITs are best modeled as **complementary layers of a
three-tier stack**: `wasmcm:host/core-engine` is the machine layer
(what a Component Model runtime needs from any wasm engine),
`wasip2:host/primitives` is the platform layer (what WASI-in-wasm
needs from any host OS shim), and `wasmos:runtime` is the product
layer (what a control plane needs to orchestrate components across
backends). They don't overlap in what they *do*; they overlap in the
grammar they use to express it.

## 2. Family-by-family shape survey

### 2.1 `wasmcm:host@0.1.0`

- **File:** `wasm-cm/wit/core-engine.wit` (279 lines, 1 interface,
  ~35 exported funcs + 8 records/variants + 6 resources).
- **Vantage:** guest CM runtime calls this to drive a wasm engine.
- **Resources:** `module`, `instance`, `func`, `memory`, `table`,
  `global`, plus a special `guest-dispatch` for the callback protocol
  (line 163).
- **Error variant:** `variant error` (line 111) with wasm-idiomatic
  categories: `malformed`, `invalid`, `unlinkable`, `uninstantiable`,
  `compile`, `trap(trap-code)`, `unsupported-feature`, `invalid-handle`,
  `io(string)`. Nested `variant trap-code` (line 96) enumerates 11
  wasm trap categories with `other(string)` escape.
- **Naming conventions:**
  - Verbs: kebab-case (`memory-read-u32`, `instance-export-func`).
  - Type identifiers escape reserved keywords with `%` (`%i32`, `%i64`,
    `%f32`, `%f64`, `%v128` — line 36; `%module: string` — line 148).
  - Variant *arms* named after wasm value types (`funcref`, `externref`)
    without escape (not reserved as variant arms).
- **Common shapes:**
  - Handles ARE resources (opaque, borrow<> for shared use).
  - Byte streams surface as bulk `list<u8>` reads/writes plus typed
    scalar reads/writes (u8/u16/u32/u64/f32/f64) for hot canonical-ABI
    paths — asymmetric surface on purpose.
  - Every fallible op returns `result<T, error>`. No throwing.
  - Imports are indirect via `guest-dispatch` + `callback-id: u64` —
    no per-import host code.

### 2.2 `wasip2:host@0.1.0`

- **File:** `wasi-p2-rs/wit/host-primitives.wit` (170 lines, 1
  interface, ~15 funcs + 3 records/variants).
- **Vantage:** WASI-in-wasm (the `wasi-p2-*` Rust crates) calls this
  to reach the host OS. Deliberately *WASI-agnostic* — the host
  implementing it has no knowledge of `wasi:filesystem`, `wasi:cli`,
  etc.
- **Resources:** none. Every handle is a raw `u32` (file descriptors
  on line 138+, preopens 162).
- **Error variant:** `variant host-error` (line 33) — 5 arms:
  `not-found`, `permission-denied`, `invalid-argument`,
  `io(string)`, `other(string)`. Flat, opaque, capability-shaped.
- **Naming conventions:**
  - Verbs: kebab-case (`stream-stdin-read`, `fs-preopen-name`).
  - Deliberately avoids reserved-keyword traps — parameter renamed to
    `open-flags` not `flags` (line 133 with explanatory comment).
  - `fs-*` prefix for filesystem, `stream-*` for byte streams,
    `clock-*` for clocks — grouping by subsystem.
- **Common shapes:**
  - Handles = opaque `u32`.
  - Byte streams = `list<u8>` for reads (empty = EOF), writes return
    accepted count so caller retries.
  - Indexed accessors over lists — `args-count()` + `args-get(index)`
    instead of `args-list() -> list<string>` — to avoid the
    canonical-ABI cost of a whole-list round-trip per invocation
    (line 52 rationale).
  - Fallible ops return `result<T, host-error>`. Infallible ops
    (clocks, counts) never fail — no wrap.
  - `proc-exit` diverges (does not return).

### 2.3 `wasmos:runtime@0.1.0`

- **Files:** `wasmos/wit/deps/wasmos-runtime/{types,control,info,run}.wit`
  (~250 lines across 4 files, 4 interfaces).
- **Vantage:** portable control-plane component drives a wasm runtime
  backend (wasmtime, WAMR, WasmEdge, browser worker, JVM). Consumers
  of this interface see the same shape across every backend.
- **Resources:** `runtime` (control.wit:29), `component`
  (control.wit:38), `instance` (control.wit:48). All in interface
  `control`; interface `run` is one-shot with no resources.
- **Error shape:** NOT a variant. Uses `record error { message: string,
  kind: error-kind }` (types.wit:56) with a sibling
  `enum error-kind` (types.wit:63) — 6 arms: `not-found`,
  `already-exists`, `permission-denied`, `resource-exhausted`,
  `invalid-argument`, `internal`. Message + kind is intentional so
  every failure carries a diagnostic string plus a classified reason.
- **Naming conventions:**
  - Verbs: kebab-case (`from-bytes`, `export-names`, `from-component`,
    `invoke`, `get-info`, `supports`, `exec`).
  - Value variant arms use `v-` prefix (`v-i32`, `v-string`,
    `v-bytes`, `v-null` — types.wit:20) to sidestep both reserved-word
    conflicts and the collision-with-`wasmcm:host/core-engine.value`
    arm names.
  - `resource-limits` record — the noun form of `resource-limits:*`
    features in `info.supports` docstring.
- **Common shapes:**
  - Handles ARE resources with constructors and static factory funcs.
  - `value` is product-level (permits `v-string`, `v-bytes`) — much
    richer than `wasmcm:host/core-engine.value` (which is core-wasm
    scalar only).
  - `capability { name, scope }` is a portable label — backend maps to
    its own primitive.
  - `resource-limits { max-memory-bytes, cycle-budget }` — optional
    fields with `none` meaning uncapped.
  - Feature discovery via `info.supports(name: string) -> bool` with a
    documented naming convention in the `info` interface docstring.

## 3. Concept overlap matrix

| Concept | `wasmcm:host/core-engine` | `wasip2:host/primitives` | `wasmos:runtime` |
|---|---|---|---|
| Package version | `@0.1.0` | `@0.1.0` | `@0.1.0` |
| Compiled module handle | `resource module` | N/A | `resource component` (higher-level) |
| Instance handle | `resource instance` (core wasm) | N/A | `resource instance` (component) |
| Memory handle | `resource memory` | N/A | N/A |
| Descriptor handle | N/A | opaque `u32` (`fs-open` etc.) | N/A |
| Runtime handle | N/A | N/A | `resource runtime` |
| Error taxonomy | `variant error { malformed, invalid, ..., trap(trap-code), invalid-handle, io(string), ... }` (9 arms) | `variant host-error { not-found, permission-denied, invalid-argument, io(string), other(string) }` (5 arms) | `record error { message; kind: error-kind }` + `enum error-kind { not-found, already-exists, permission-denied, resource-exhausted, invalid-argument, internal }` (6 arms) |
| Fallible-op signal | `result<T, error>` | `result<T, host-error>` | `result<T, error>` |
| Fatal termination | `variant trap-code { unreachable, ... }` | `proc-exit: func(status: u32)` (diverges) | N/A (surfaces via `error.kind = internal`) |
| Value type (data on the wire) | `variant value { %i32(s32), ..., funcref, externref }` (core-wasm scalar) | N/A (op signatures use primitive types directly) | `variant value { v-i32(s32), v-i64, v-f32, v-f64, v-string, v-bytes, v-null }` (product level) |
| Byte-stream read | `memory-read: func(memory, offset, length) -> result<list<u8>, error>` | `stream-stdin-read: func(max-len) -> result<list<u8>, host-error>` (empty = EOF) | N/A |
| Byte-stream write | `memory-write: func(memory, offset, bytes) -> result<_, error>` | `stream-stdout-write: func(bytes) -> result<u32, host-error>` (count accepted) | N/A |
| Args / env | N/A | `args-count`/`args-get`/`env-count`/`env-get-at`/`env-lookup` | passed as `list<value>` to `invoke` / `exec` |
| Capability grant | N/A (no capability model at this layer) | Implicit — the host implementer decides what to expose | Explicit — `record capability { name; scope }` + `list<capability>` at instantiate / exec |
| Feature advertisement | `engine-capabilities: func() -> engine-capabilities` (fixed record, 11 booleans) | N/A | `info.supports(feature: string) -> bool` + `get-info() -> runtime-info { name, version, features: list<string> }` (extensible strings) |
| Handle release | Implicit (WIT `resource` drop) | Explicit `fs-close: func(fd) -> result<_, host-error>` | Implicit (WIT `resource` drop) |
| Reserved-keyword escape | `%i32`, `%module` at field-name positions | Avoided by rename (`open-flags` not `flags`) | Avoided by rename (`v-i32` not `%i32`) |

Rows where the cell is genuinely N/A across ≥2 columns are
non-overlap and out of scope for alignment. Rows where 2 or 3 columns
disagree on shape ARE the alignment surface.

## 4. Concrete alignment proposals

### Proposal 1 — Introduce `tegmentum:common@0.1.0` for shared error vocabulary

**Problem.** Three different error shapes today:

- `wasmcm:host/core-engine.error` — 9 wasm-idiomatic arms (variant).
- `wasip2:host/primitives.host-error` — 5 capability-shaped arms
  (variant).
- `wasmos:runtime.error` — record with `message: string` + `kind:
  error-kind`, kind being a 6-arm enum.

The union of arms across all three families is 15+ named categories.
Consumers writing tools that call across boundaries (e.g. a JS shim
that surfaces both a memory-read error and a filesystem error) have
to write three translation tables.

**Proposal.** Extract a small shared vocabulary in a new
`tegmentum:common@0.1.0` package (see §5). Each existing interface
imports (via `use`) the shared error-kind enum and keeps its own
variant for the domain-specific categories. Concretely:

```wit
package tegmentum:common@0.1.0;

interface errors {
    /// Cross-cutting error category. Every failure a tegmentum
    /// interface returns SHOULD map to one of these; domain-specific
    /// detail lives in the calling interface's own variant arms.
    enum error-category {
        not-found,
        already-exists,
        permission-denied,
        invalid-argument,
        resource-exhausted,
        io,
        unsupported,
        internal,
    }

    /// Recommended shape for a diagnostic error: category + free-form
    /// message. Interfaces MAY use this directly, or embed
    /// `error-category` in a richer variant.
    record error {
        category: error-category,
        message: string,
    }
}
```

Each existing interface then chooses one of:

- **Direct use** (recommended for wasmos:runtime): `use errors.{error}`.
  Drop the local `error` record and `error-kind` enum.
- **Category embedding** (recommended for wasip2 and wasmcm):
  keep the variant, but every arm's tag maps 1:1 to an
  `error-category`. This keeps the domain vocabulary AND the shared
  category.

**Impact per repo.**

- **wasmos** — `wit/deps/wasmos-runtime/types.wit`: remove the
  `error`/`error-kind` definitions (lines 56–77), add
  `use tegmentum:common/errors.{error}` at package top, update
  consumers. Add `tegmentum:common` as a WIT dep.
- **wasi-p2-rs** — `wit/host-primitives.wit`: keep `variant host-error`
  but rename its arms to match `error-category` names 1:1
  (already close: `not-found`, `permission-denied`, `invalid-argument`,
  `io(string)`, `other(string)` → `internal(string)`). Add
  `tegmentum:common` as a WIT dep. Document mapping in the variant
  docstring.
- **wasm-cm** — `wit/core-engine.wit`: no arm renames (wasm-idiomatic
  categories are load-bearing). Add a docstring table mapping each
  arm to its `error-category`. Add `tegmentum:common` as a WIT dep
  for the cross-reference.

**Risk.** Low. `error-category` is new and additive. wasi-p2's
`other(string) → internal(string)` is a wire-shape rename (variant arm)
but the variant is already gated by `host-error` prefix — no cross-
repo callers today.

**Priority.** High. This is the single biggest alignment win because
every downstream JS/Java/Rust shim currently writes its own
translation table.

---

### Proposal 2 — Reserve `func` in variant arms via `%func` escape or rename

**Problem.** `wit-js-bindgen` fails on core-engine.wit with `expected
identifier or string, found keyword 'func'`. Cause: two variant
declarations use `func` as an arm name:

- `variant external-type { func(func-type), memory(memory-type), ... }`
  — core-engine.wit line 82.
- `variant extern-binding { func(func-binding), memory(borrow<memory>),
  ... }` — line 141.

Some WIT parsers accept `func` as an arm name because it's not a
reserved *variant arm* keyword, but wit-parser 0.254 (which
`wit-js-bindgen` uses) rejects it, presumably erring on the strict
side. Regardless of who's right about the spec, breaking `wit-js-bindgen`
is a real cost.

**Proposal.** Rename both `func` arms to `function`. It reads more
clearly against `memory`/`table`/`global` siblings anyway (`extern-type`
is a discriminated union of *extern kinds*; `function` is the natural
noun form).

Alternative if the rename is unacceptable: escape as `%func`. WIT
allows this and it preserves the arm identifier at the wire level.
The rename is preferred because escaped names read as a permanent
scar.

**Impact per repo.**

- **wasm-cm** — `wit/core-engine.wit`: rename 2 variant arms
  (`external-type.func → function` line 82; `extern-binding.func →
  function` line 141). Downstream Rust bindings (`crates/wasmcm-host-api/`)
  regenerate. wasmcm-host-shim JS regenerates.

**Risk.** Rename touches the runtime-guest ABI IF the arm tag is
encoded positionally (variant discriminant by declaration order, not
by name). Variant arms *are* discriminated positionally by wit-parser
convention, so this is a name-only change — no wire drift.
Regenerate + rebuild.

**Priority.** High. Blocks `wit-js-bindgen` on core-engine.wit today.

---

### Proposal 3 — Sweep reserved-keyword field-name escapes

**Problem.** `wit-parser` reserves a large set of keywords at field-
name positions (module, interface, world, package, resource, record,
variant, enum, flags, func, type, use, import, export, include,
option, result, list, tuple, string, bool, char, s8..s64, u8..u64,
f32, f64). core-engine.wit uses `%module: string` (line 148) and
`%i32`/`%i64`/`%f32`/`%f64`/`%v128` (lines 36–40, 48–52) to escape.
wasip2 dodges via rename (`open-flags`). wasmos uses `v-` prefix.
Different escape strategies across repos.

**Proposal.** Standard: **prefer rename over escape**. `%` escapes
survive across every generated language's naming convention and are
visually noisy in generated bindings. wasip2's `open-flags` and
wasmos's `v-i32` are model citizens.

Concrete renames to apply now (already-shipping WIT stays with `%`
escape until wire-shape stability allows the rename):

- `wasmcm:host/core-engine`: leave `%i32`/`%i64`/`%f32`/`%f64`/`%v128`
  as-is (matches wasm spec — pain of renaming outweighs consistency
  gain). Also leave `%module: string` (idiomatic).
- Future WITs: use rename by default; use `%` only when the escaped
  identifier is meaningfully more readable than any rename.

**Impact per repo.** Documentation only for this iteration —
`docs/wit-conventions.md` in each repo captures the rule. Actual
renames are Proposal 2 (`func → function`) and none other.

**Risk.** None (doc-only).

**Priority.** Medium.

---

### Proposal 4 — Handle-model divergence: leave alone, document rationale

**Problem.** wasm-cm and wasmos use WIT `resource`; wasip2 uses raw
`u32`. Genuine wire-shape difference, not a naming issue.

**Proposal.** **Do not unify.** wasip2's u32 handles predate
resources' broad availability and are load-bearing for its "bare-core
imports" mode (the runtime-guest binds against `wasip2_host.<name>`
extern "C" imports, not CM-shaped imports). Migrating to `resource`
would break the bare-core boundary — the exact opposite of what
wasi-p2-rs's Endive-first design permits.

Instead, add a docstring at the top of `host-primitives.wit` noting:
"Handles are opaque `u32` (not WIT `resource`) because this interface
is consumed by bare-core wasm bindings that predate the Component
Model resource support in Endive. When Endive gains resource support,
consider migration to `resource`; until then, `u32` is the wire."

**Impact per repo.**

- **wasi-p2-rs** — `wit/host-primitives.wit`: add doc paragraph.

**Risk.** None.

**Priority.** Low. Documentation only, but the RATIONALE avoids
future churn on this exact question.

---

### Proposal 5 — Align `value` naming: `v-` prefix on all product-level value variants

**Problem.** Two `value` types exist with different scope:

- `wasmcm:host/core-engine.value` — core-wasm scalar values (i32,
  i64, f32, f64, v128, funcref, externref). Arms use `%`-escaped wasm
  names (`%i32`, `%i64`, etc.).
- `wasmos:runtime/types.value` — product-level values (i32, i64, f32,
  f64, string, bytes, null). Arms use `v-` prefix (`v-i32`, `v-i64`,
  etc.).

Same word, different concept. Anyone reading `value` in generated
bindings has to context-switch on which package they're in.

**Proposal.** Rename `wasmcm:host/core-engine.value` to
`core-value` and its type-tag variant `val-type` to `core-val-type`.
This makes the naming context-explicit and eliminates the shadowing.

Alternative: rename `wasmos:runtime.value` to `product-value`. Less
disruptive to wasm-cm (fewer generated symbols to regenerate) but
`value` is the natural top-level noun for a product-level API — the
rename cost lands on the less-common concept.

Recommendation: prefer the wasm-cm-side rename. `core-value` /
`core-val-type` reads naturally in a context describing wasm-engine
primitives.

**Impact per repo.**

- **wasm-cm** — `wit/core-engine.wit`: rename `variant value →
  core-value` (line 47), `variant val-type → core-val-type` (line
  35). Update all references (~10 sites in the file).
  `crates/wasmcm-host-api/` regenerates. `hosts/js/` regenerates
  JSDoc.
- **wasmos** — no change.
- **wasi-p2-rs** — no change.

**Risk.** wire-shape unchanged (variant arms and discriminants
unchanged, only the type name). Regenerate.

**Priority.** Medium. Not blocking anything today; pays off the first
time a JS or Rust caller reaches into two of these interfaces in the
same module.

---

### Proposal 6 — Standardize byte-stream shape

**Problem.** wasm-cm and wasip2 both do byte streams but with
different conventions:

- `wasmcm:host/core-engine.memory-read: func(memory, offset, length)
  -> result<list<u8>, error>` — offset + length, error on
  out-of-bounds.
- `wasip2:host/primitives.stream-stdin-read: func(max-len: u32) ->
  result<list<u8>, host-error>` — max-len only (position is
  implicit), returns empty list for EOF, no explicit EOF flag.
- Write side is similar: `memory-write` returns `result<_, _>` (all
  or nothing); `stream-stdout-write` returns `result<u32, _>` (count
  accepted, caller retries the tail).

**Proposal.** These are genuinely different: `memory-read` addresses
a bounded resource (guest memory), `stdin-read` addresses an unbounded
stream. The all-or-nothing vs partial-write distinction is correct
for each domain. Do NOT unify wire signatures.

DO align documentation: every byte-stream verb in every WIT includes
a docstring line stating EOF/backpressure semantics explicitly. Today
`memory-read` doesn't state its position semantics; `stream-*-write`
doesn't state whether the returned count can equal 0 without error.

**Impact per repo.**

- Documentation-only across all three WITs.

**Risk.** None.

**Priority.** Low.

---

### Proposal 7 — Version-pin `tegmentum:common` consistently

**Problem.** All three families ship at `@0.1.0`. If `tegmentum:common`
lands, every consumer pins it at `@0.1.0` — but the "how do minor bumps
propagate" question is unanswered.

**Proposal.** Adopt the rule: **`tegmentum:common@0.1.x` is
head-tracked pre-1.0** — every consumer pins to the specific patch
in a `wit/deps/tegmentum-common/` git submodule or vendored copy. Post
1.0, semver-caret pin (`^1`). Follows the same head-tracking policy
`wit-js-bindgen`'s `docs/release-cadence.md` established for wasm-cm.

**Impact per repo.** Documentation — add a note in each repo's
`wit/README.md` (or top-level doc) referring to the release-cadence
policy. `tegmentum:common` gets its own release-cadence.md when
created.

**Risk.** None.

**Priority.** Medium. Prevents version drift before it starts.

---

### Proposal 8 — Introduce `wasmos:runtime/types.value` shared with the future `webassembly-wit` API layer

**Problem.** The user's ecosystem plan includes a top-level
`@tegmentum/wasmjs` package with a three-layer API: WebAssembly-mirror,
one-line launch, fluent builder. That package will need a JS-shaped
`value` type at its API surface — passing args to a component export,
receiving results. Today `wasmos:runtime.value` is the closest existing
shape.

**Proposal.** Freeze `wasmos:runtime/types.value` as the canonical
product-level value shape. When `@tegmentum/wasmjs` lands, its type
definitions for arg/result values `use wasmos:runtime/types.{value}`
directly. Do not invent a new API-layer value type.

**Impact per repo.**

- **wasmos** — no change.
- **future wasmjs** — imports from wasmos:runtime.

**Risk.** Couples the new API to wasmos:runtime as a WIT dep. That's
correct: the API is fundamentally a client of wasmos:runtime.

**Priority.** Medium (activates when wasmjs work starts).

## 5. Shared-types WIT proposal

Introduce **`tegmentum:common@0.1.0`** as a new small WIT package.
Home repo: **`tegmentum/browser-wit`** — it already has the "collection
of small WIT files" shape and browser-wit is uncoupled enough from
any single consumer that owning shared types there doesn't create a
weird dependency (browser-wit is a leaf in the graph today).

Alternative home: a new repo `tegmentum/common-wit`. Cleaner
separation but adds a repo. **Recommend browser-wit** for now; split
later if browser-wit outgrows the shared-types tenant.

Package contents (initial):

```wit
package tegmentum:common@0.1.0;

/// Shared error taxonomy. Every tegmentum interface's failure surface
/// SHOULD map to one of these categories, either by using this record
/// directly or by tagging the interface's own error variant.
interface errors {
    enum error-category {
        not-found,
        already-exists,
        permission-denied,
        invalid-argument,
        resource-exhausted,
        io,
        unsupported,
        internal,
    }

    record error {
        category: error-category,
        message: string,
    }
}

/// A guideline for opaque handles. Not a type — this interface exists
/// so consumers can `use` a docstring anchor. Empty on purpose.
interface handles {
    /// See docstring on this interface for the tegmentum handle
    /// convention: prefer WIT `resource` for handles crossing a
    /// component-shaped boundary; use raw `u32` only when the
    /// consumer is a bare-core wasm module that cannot bind
    /// resource-typed imports.
}
```

Future additions (as pain surfaces, not preemptively):

- Timestamps (currently every interface reinvents `record datetime`).
- Capability records (currently only wasmos:runtime has `capability`;
  browser-wit interfaces implicitly pass their own).
- Byte-stream conventions (docstring anchor for EOF / backpressure
  discipline).

## 6. Reserved-keyword issue

Confirmed and inventoried:

### 6.1 Broken today (wit-parser 0.254 rejects)

- `wasm-cm/wit/core-engine.wit:82` — `variant external-type { func(func-type), ... }`
- `wasm-cm/wit/core-engine.wit:141` — `variant extern-binding { func(func-binding), ... }`

**Fix:** rename arm `func → function` in both (see Proposal 2). No
wire drift.

### 6.2 Working via explicit escape

- `wasm-cm/wit/core-engine.wit:36–40` — `%i32`/`%i64`/`%f32`/`%f64`/`%v128`
  as variant arm names for `val-type`. Also lines 48–52 for `value`.
  **Keep** (matches wasm spec).
- `wasm-cm/wit/core-engine.wit:148` — `%module: string` field name in
  `record import-key`. **Keep** (only meaningful name for the concept).

### 6.3 Working via rename (model citizens)

- `wasi-p2-rs/wit/host-primitives.wit:135` — `open-flags: u32` param
  (not `flags`). Explanatory comment.
- `wasmos/wit/deps/wasmos-runtime/types.wit:20` — `v-i32`/`v-i64`/etc.
  variant arms (not `%i32` etc.).

### 6.4 Not-yet-encountered but worth watching

Fields/arms named `type` (very common temptation), `module`,
`interface`, `world`, `include`, `use`, `resource`, `record`,
`variant`. None appear in the three families reviewed; note in the
alignment convention docs to prefer rename.

## 7. Sequenced delta plan

Numbered atomic edits. Each is small enough that a follow-up fork
executes without re-designing.

### Phase A — unblock tooling (do first)

1. **[wasm-cm] rename `func` variant arms.** Edit
   `wit/core-engine.wit` line 82: `func(func-type)` → `function(func-type)`.
   Line 141: `func(func-binding)` → `function(func-binding)`.
   Search-and-replace any other `.func` references in the same file.
2. **[wasm-cm] regenerate Rust bindings** downstream of the WIT:
   `cargo build -p wasmcm-host-api` (or whichever crate owns the
   generated code). Fix any compile errors from the rename.
3. **[wasm-cm/hosts/js] regenerate JSDoc.** In
   `hosts/js/src/shim.mjs`, update any `extern-binding` / `external-type`
   type references from `func:` to `function:`. Run `node --test` to
   verify.
4. **[wit-js-bindgen] verify** — pointing `wit-js-bindgen` at
   `wasm-cm/wit/core-engine.wit` should now emit without error.

### Phase B — create `tegmentum:common`

5. **[browser-wit] scaffold `tegmentum:common`.** Create
   `browser-wit/common.wit` (or `browser-wit/deps/common/common.wit`)
   matching the package sketched in §5. Package declaration
   `package tegmentum:common@0.1.0;`. Include `interface errors` with
   the `error-category` enum and `error` record.
6. **[browser-wit] update README ecosystem table** to note the new
   `tegmentum:common` package as a tenant.

### Phase C — adopt in wasmos:runtime

7. **[wasmos] add tegmentum:common as a WIT dep.** Vendor
   `wit/deps/tegmentum-common/common.wit` (copy from browser-wit).
8. **[wasmos] edit `wit/deps/wasmos-runtime/types.wit`.** Remove the
   `record error` (lines 56–59) and `enum error-kind` (lines 63–77).
   Add `use tegmentum:common/errors.{error};` at the top of the
   `types` interface OR at package scope. Keep the same `error` symbol
   name at the WIT surface — the record now comes from
   `tegmentum:common` instead of local.
9. **[wasmos] verify downstream consumers still parse.** Every
   `wit/deps/wasmos-runtime/*.wit` that does `use types.{error}` still
   resolves.

### Phase D — adopt in wasi-p2-rs

10. **[wasi-p2-rs] add tegmentum:common as a WIT dep** in
    `wit/deps/tegmentum-common/common.wit`.
11. **[wasi-p2-rs] edit `wit/host-primitives.wit`.** Rename variant
    arm `other(string) → internal(string)` on line 45 to align with
    `error-category::internal`. Rename docstring on the variant to
    explicitly enumerate the arm → `error-category` mapping.
12. **[wasi-p2-rs] update every impl** (`adapters/browser/src/errors.mjs`,
    `adapters/endive/src/main/java/.../HostErrorCode.java`) to use the
    renamed arm. The wire-shape rename is small — 5 arms → 5 arms —
    but every impl walks the variant tag by name at least once.
13. **[wasi-p2-rs] docstring the u32 handle rationale** (Proposal 4)
    at the top of `wit/host-primitives.wit`.

### Phase E — adopt in wasm-cm

14. **[wasm-cm] add tegmentum:common as a WIT dep** in
    `wit/deps/tegmentum-common/common.wit`.
15. **[wasm-cm] edit `wit/core-engine.wit`.** Do NOT rename any arm of
    `variant error` — wasm-idiomatic categories stay. Add a docstring
    on `variant error` mapping each arm to an
    `error-category`:
    - `malformed`, `invalid`, `unlinkable`, `uninstantiable`, `compile`
      → `invalid-argument`
    - `trap(trap-code)` → `internal` (or a new `error-category::trap`;
      TBD in a follow-up)
    - `unsupported-feature` → `unsupported`
    - `invalid-handle` → `not-found`
    - `io(string)` → `io`
16. **[wasm-cm] rename `value → core-value` and `val-type → core-val-type`**
    per Proposal 5. Update all references in the same file. Regenerate
    downstream Rust + JSDoc.

### Phase F — documentation

17. **[browser-wit] add `docs/wit-conventions.md`** distilling the
    convention rules: prefer rename over escape; use tegmentum:common
    error taxonomy; kebab-case verbs; document EOF/backpressure
    explicitly for byte streams.
18. **[wasm-cm, wasi-p2-rs, wasmos] top-level README** each adds a
    one-line pointer to browser-wit's `docs/wit-conventions.md`.

### Phase G — verify + version

19. **[all] run every downstream test suite** — wasmcm-transpile,
    wasmcm-host-shim, adapters/browser, adapters/endive, wasmos:runtime
    consumers. Expect: no wire-shape regressions from name-only
    renames; explicit updates where variant arms were renamed (Phase
    D step 11).
20. **[tegmentum:common] tag `@0.1.0`** once the consumer trio
    (wasmos, wasi-p2-rs, wasm-cm) has all landed adoption commits.

## 8. Deliberately out of scope

Named things NOT tackled in this alignment, to avoid scope creep:

- **Content additions to any interface.** No new ops, no new
  primitives. Alignment is grammar-and-taxonomy only.
- **Wire-shape unification of value types.** `core-engine.value`
  (wasm scalar) and `wasmos:runtime.value` (product-level) stay
  distinct concepts. Renaming one avoids confusion (Proposal 5); the
  types remain separate.
- **Unifying `wasmos:runtime` with the top-level wasmtime-shaped
  `wit/*.wit`** in this repo. The top-level tree is `host:wasmtime@0.10.0`
  — an existing external-shape mirror of the wasmtime C API. Separate
  concern, own versioning cadence, out of scope.
- **Migrating `wasip2:host/primitives` from u32 handles to WIT
  `resource`s.** Wire-shape change, breaks bare-core Endive binding.
  Documented (Proposal 4) but deferred.
- **Reconciling `wasmos:runtime`'s `capability { name, scope }` with
  browser-wit's per-package capability granularity.** Different levels
  of abstraction: wasmos is a portable label; browser-wit is a set of
  packages the host implements. These compose (a wasmos cap named
  `"browser:crypto"` maps to browser-wit's crypto interface) rather
  than needing WIT-level unification.
- **A shared `datetime` record.** Currently only wasi-p2-rs's
  `wasip2:host/primitives.clock-*-now-ns` uses nanoseconds and
  browser-wit's `browser:time/wall` uses `{seconds, nanoseconds}`.
  Real pain has not surfaced; add to `tegmentum:common` if a third
  consumer wants it.
- **Async surface (`future<T>`, `stream<T>`) at any of these
  boundaries.** wasm-cm's core-engine is sync-only by design;
  wasip2:host is sync-only; wasmos:runtime is sync-only. Async lives
  at higher layers (application WIT). Alignment doesn't touch it.
- **Splitting `wasmos:runtime` into finer-grained interfaces.** The
  current 4-file split (types, control, info, run) is deliberate;
  don't shuffle.

---

*End of document. Next fork applies Phases A → G in sequence.*
