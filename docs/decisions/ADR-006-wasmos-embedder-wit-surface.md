# ADR-006 — `wasmos:host/embedder` WIT Surface

- Status: **Proposed** (architectural framework) — **JVM lane
  proof-of-shape landed 2026-07-23 with webassembly4j-bindgen 2.0;
  world-level resource hoist reverted 2026-07-24 after Rust and Node
  lanes independently discovered it broke consumer-role bindgen**
- Date: 2026-07-23 (revised 2026-07-24)
- Depends on: [ADR-001](ADR-001-portable-component-runtime.md),
  [ADR-002](ADR-002-core-engine-boundary.md),
  [ADR-003](ADR-003-component-ir.md)
- Related: [ADR-005](ADR-005-webassembly4j-spi.md) (becomes an
  implementation of this ADR for the JVM embedder), the two
  architectural pillars ("wasmos is CM-defined everywhere" +
  "fold host work into guest Wasm"), and the tiny-native-surface
  directive that operationalizes them.

## Context

Wasmos rests on two architectural pillars:

1. **CM-defined everywhere.** The runtime, framework, and host-side
   interactions are all expressed through the Component Model.
   Hand-written host APIs are architectural drift.
2. **Fold work into guest Wasm.** Anything portable ships as guest
   Wasm; the host shrinks to Wasm engine + OS syscalls + transport
   ABI.

Their operational consequence: **the native surface each embedder
writes by hand is a single tiny `start` command. Everything else is
a WIT world, from which per-language bindings are generated.**

The current tree does not embody this yet. The evidence:

- **`~/git/wasm-cm/adapters/endive/`** — ~3,208 hand-written Java
  lines that reimplement, per embedder, the entire surface for
  loading components, registering host providers, dispatching host
  callbacks, and introspecting WIT worlds. `WasmcmRuntimeGuestLoader`
  alone is 718 lines and grew ~200 more with each wall (registered
  provider ABI, imported-instantiation ABI, callback dispatcher).
- **`~/git/wasi-p2-rs/adapters/endive/`** — 916 more hand-written
  lines of the same shape for its capability provider.
- **`~/git/webassembly4j/endive4j-provider`** — a *different*
  hand-written adapter to the same Endive engine, at a lower level.
- **The three walls (`wasmcm_register_host_provider`,
  `wasmcm_instantiate_with_imports_v2`, `wasmcm_host_call`)** are
  transport-layer extern imports growing by hand every round.

Adding a new embedder (Node, browser, Python, embedded MCU) requires
reimplementing this whole surface from scratch — either as Endive-
equivalent hand-written glue or, per ADR-005's proposal, as
per-engine SPI providers. Either way, every embedder is a
multi-thousand-line undertaking that has to be re-audited every
time the runtime evolves.

ADR-005 addressed the Java side by adopting webassembly4j's SPI +
bindgen. It solved a real problem but framed it as "the Java case."
The pillars make explicit that this is the general shape, not the
JVM-specific one.

## Decision

**Define a single `wasmos:host/embedder@0.1.0` WIT world exported by
`wasmcm_runtime_guest.wasm`. The native surface for each embedder
reduces to one `wasmos_start(module_bytes, module_len) -> handle`
call plus per-language bindings generated from that WIT world.**

The world has two halves:

### `embedder-api` (host → guest; guest exports)

Everything the host embedder does to the runtime: load components,
register providers, instantiate, invoke exports, introspect, verify.

```wit
package wasmos:host@0.1.0;

interface embedder-api {
  record error {
    code: error-code,
    message: string,
  }

  enum error-code {
    invalid-component,
    unsatisfied-import,
    missing-export,
    host-callback-failed,
    trap,
    wit-mismatch,
    ...
  }

  resource host-provider {
    /// Register a host-implemented WIT interface. The runtime
    /// stores the (interface-name, num-funcs) tuple and returns
    /// an opaque handle used to satisfy component imports.
    constructor(interface-name: string, num-funcs: u32);
  }

  resource runtime-instance {
    /// Load and validate a Component Model binary against the
    /// provided import map. Import map is a name → provider
    /// association; providers must have been created via
    /// host-provider constructor first.
    instantiate: static func(
      component-bytes: list<u8>,
      imports: list<tuple<string, borrow<host-provider>>>,
    ) -> result<runtime-instance, error>;

    /// Invoke an exported function by name. args and returned
    /// bytes are Canonical-ABI lift/lower payloads for the
    /// declared func-type; a companion bindgen call-site does
    /// the typed encoding.
    call-export: func(name: string, args: list<u8>)
      -> result<list<u8>, error>;

    /// Dump the world's WIT surface as JSON, per the format
    /// wasmcm-cli inspect --wit --format=json currently emits.
    introspect: func() -> string;

    /// Verify against an expected WIT source. Empty result on
    /// structural match (subtype rules per wasmcm-cli
    /// validate --against).
    verify-world: func(expected-wit: string) -> result<_, error>;
  }
}
```

### `embedder-callbacks` (guest → host; host implements, guest imports)

Everything the guest calls back into the host for: dispatching a
registered provider's function, plus OS-syscall-shaped primitives
the runtime guest itself needs from the embedder.

```wit
package wasmos:host@0.1.0;

interface embedder-callbacks {
  /// Called when a running component invokes a function on a
  /// host-provided import. The embedder routes to whichever
  /// language-level implementation was registered for
  /// (provider-handle, func-idx).
  host-call: func(
    provider-handle: u32,
    func-idx: u32,
    args: list<u8>,
  ) -> result<list<u8>, string>;

  /// Monotonic clock, filesystem, random — the small set of
  /// primitives the runtime guest itself needs. Distinct from
  /// wasi:clocks / wasi:filesystem which run at the wasi-p2
  /// component layer.
  now-monotonic-ns: func() -> u64;
  read-random: func(len: u32) -> list<u8>;
  ...
}

world embedder {
  export embedder-api;
  import embedder-callbacks;
}
```

### Native surface per embedder

Each embedder writes one function:

```c
/// Instantiate wasmcm_runtime_guest.wasm on this embedder's engine
/// with `callbacks` supplying embedder-callbacks. Returns a handle
/// to the exported embedder-api resource-factory.
handle wasmos_start(
  const uint8_t* module_bytes,
  size_t         module_len,
  callbacks_t*   callbacks,
);
```

Everything else — resource construction, method dispatch, error
lifting, WIT-typed function calls — is generated by
per-language bindgen consuming the `wasmos:host/embedder` WIT.

### Per-embedder bindgen tools

- **Rust CLI** — `wasmos-embedder-rs` (analogous to `wit-bindgen`,
  targeting embedder consumers rather than guest authors).
- **JVM** — `webassembly4j-bindgen` per [ADR-005](ADR-005-webassembly4j-spi.md).
- **Node / browser** — `wit-js-bindgen` (already exists at
  `~/git/wit-js-bindgen/`; may need embedder-role output).
- **Python, embedded, others** — deferred; the WIT shape is stable
  so adding one is a bindgen tool, not a re-audit.

## Rationale

**The pillars force this.** Under "CM everywhere + fold into
guest," the accretion of hand-written externs and per-embedder
loader classes is exactly the drift the pillars call out. Defining
one WIT world makes drift structurally impossible: any new
capability lands as a WIT function or resource method, and
bindgen forces its per-language surface to exist.

**Adding an embedder becomes bounded work.** Today: multi-thousand
lines of embedder-specific glue, per-embedder architectural
decisions, ongoing maintenance to track runtime changes.
Under this ADR: one `wasmos_start` implementation (~50–100 lines
per language, mostly engine plumbing), plus running bindgen.
Estimation for a new embedder collapses from "months" to "days."

**The current walls are correct as transport but wrong as public
API.** `wasmcm_register_host_provider` / `wasmcm_instantiate_with_imports_v2`
/ `wasmcm_host_call` should become private plumbing that a
generated Rust/Java/JS surface abstracts over. Under this ADR they
persist inside the runtime guest as the bytes-level implementation
of the WIT resources — they just don't leak up to the embedder API
surface.

**ADR-005 retroactively fits.** webassembly4j-bindgen becomes the
JVM bindgen for the world defined here. The `endive4j-provider` is
the JVM-side implementation of `embedder-callbacks`. ADR-005's
resource-caveat (bindgen's own/borrow lifecycle is skeletal) becomes
a specific to-do against a general framework, not a JVM-only issue.

**Alternatives considered:**

- **Per-embedder ADRs.** ADR-005 for Java, ADR-007 for Node,
  ADR-008 for Rust CLI, etc. Rejected: each ADR would rederive the
  same shape from scratch and drift on the details. One
  framework-level ADR + N thin "here's the language mapping" notes
  is cheaper to maintain.
- **Native SPI per language, no WIT.** e.g., a Java `Embedder`
  interface, a Rust `Embedder` trait, a JS `Embedder` protocol —
  each language defines the surface in its own idiom, and a Rust
  layer glues them all to the runtime guest. Rejected: this is the
  pillar-1 anti-pattern. It violates "CM-defined everywhere" and
  forces every runtime change to touch N language-specific
  definitions.
- **Fold everything into the guest, including embedder callbacks.**
  i.e., no `embedder-callbacks` import at all — the runtime guest
  is self-contained. Rejected: the guest still needs the host for
  raw syscalls (clock, random, filesystem) and for calling into
  host-implemented WIT interfaces. Those are the two pillars'
  legitimate host-side residue. The embedder-callbacks interface
  captures them explicitly.

## Consequences

**Positive:**

- Adding an embedder is a bindgen invocation, not a project.
- ADR-005's Java migration becomes the first proof-of-shape;
  subsequent embedders follow the same pattern.
- The `wasmcm-cli` tools (inspect/validate/wit/subtype) can move
  into `wasmcm-tools.component.wasm` and expose the same WIT world,
  making them available to every embedder without per-language
  CLI reimplementation.
- Any runtime capability change touches ONE surface (the WIT
  world), and bindgen propagates it to every embedder.

**Negative:**

- The `wasmos:host/embedder` WIT design must be gotten right early
  — a breaking change ripples through every embedder's bindgen
  output. Mitigation: version the WIT (`@0.1.0` → `@0.2.0`) and
  let embedders opt in to major bumps.
- The walls (1, 2, 3) landed in the current tree as public-shaped
  Java methods (`registerHostProvider`, `instantiateWithImports`,
  `registerHostCallback`). Under this ADR they become private
  transport that the generated bindings sit on top of. The walls
  don't get rewritten — the Java surface above them does.
- The bindgen tools for per-embedder languages need to exist. The
  Rust/JVM/JS ones have plausible starting points
  (`wit-bindgen`, `webassembly4j-bindgen`, `wit-js-bindgen`); the
  Python/embedded ones don't. That's a real inventory of
  follow-on work.

**Neutral:**

- The runtime guest gains an export of `embedder-api` resources.
  Implementation-wise, the resource methods delegate to the same
  Rust code that today services the raw externs — the change is
  the shape of the WIT world, not the semantic layer.
- `wasmcm_runtime_guest.wasm` will grow slightly (bindgen
  scaffolding for the embedder-api world). Order of magnitude is
  the existing runtime-guest crate's WIT overhead, not a doubling.

## Deferred (explicitly not decided here)

- Exact function signatures within `embedder-api` and
  `embedder-callbacks`. This ADR sketches the shape; the concrete
  WIT lands as `~/git/wasm-cm/wit/wasmos-host/embedder.wit` and
  gets its own review + versioning discipline.
- The precise Canonical-ABI encoding of `list<u8>` args in
  `call-export` — probably a `list<component-value>` intermediate
  rather than raw bytes, once a `component-value` WIT type is
  defined. Interacts with M10's generated adapter emission
  (ADR-004) and R3's fused lift-then-lower.
- Whether `embedder-callbacks` grows into multiple interfaces
  (e.g. splitting `host-call` from OS syscalls, splitting
  clock/random/filesystem into wasi-p2-shaped interfaces).
  Answering requires prototyping.
- The bindgen tool inventory (Python, embedded, whatever comes
  next). Track as separate follow-on work, one per language.
- Migration ordering: which embedder proves the shape first (Java
  via ADR-005 is the concrete candidate; the Rust CLI is a
  smaller-blast-radius alternative).

## Landed

**2026-07-23 — webassembly4j-bindgen 2.0 lands the JVM lane's
proof-of-shape.** With `--runtime-provider EmbedderRuntime`, the
generator emits an `EmbedderRuntime` SPI interface plus an
`EmbedderRuntimeRegistry` carrier alongside the existing
`RuntimeInstance` / `HostProvider` / `EmbedderCallbacks` /
`ImportSatisfaction` / `Error` / `ErrorCode` classes. Resource method
bodies dispatch through the registry (instead of throwing
`UnsupportedOperationException`). Design writeup:
`~/git/webassembly4j/webassembly4j-bindgen/docs/design-2.0.md`.

Consequences for the tree:

- `~/git/webassembly4j/wasmos-embedder-generated/` regenerated with
  bindgen 2.0 — 8 files (was 6), all with working bodies.
- `~/git/wasi-p2-rs/adapters/endive/`:
  - `WasmosEmbedderConnector` shrunk from 392 LOC of hand-written
    plumbing to ~160 LOC of pure boot shim.
  - New `WasmcmEmbedderRuntime` (~250 LOC) is the SPI impl — the
    "one per embedder" leg of this ADR. Every future runtime
    capability lands here as one method plus a WIT-world entry.
  - All six `TODO(ADR-006 bindgen 2.0)` markers on the old connector
    close. Remaining functionality gaps (`introspect`, `verify-world`
    from an instance handle) become `TODO(bindgen 2.x)` markers
    inside `WasmcmEmbedderRuntime`, gated on runtime-guest surface
    additions rather than bindgen enhancements.
- ADR-005's `ModernCodeGenerator` caveat is substantially closed; see
  the update note there.
- Load-bearing regression `WasmcmFullSandwichTest.sandwichSketch`
  stays green (9 passed / 0 failed).

The Rust CLI / Node / Python bindgen tools remain future work; the
Java lane proves the shape (registry + SPI + generated dispatch) that
they'll each mirror in their language idiom.

**2026-07-24 — world-level resource hoist reverted.** Commit `bd81b01`
had lifted `host-provider` / `runtime-instance` and the supporting
`error-code` / `error` / `import-satisfaction` types out of
`interface embedder-api` and onto `world embedder` directly, on the
strength of webassembly4j-bindgen 2.0's Task 16 output where the
wrapper generated a dead-weight `EmbedderApi` carrier class. Two
follow-on lanes hit the same wall from the opposite side:

- **Task 39 (Rust CLI, `hosts/rust-cm/src/embedder.rs`, commit
  `0615217`).** `wasmtime::component::bindgen!` on wasmtime 47.0.2
  emits `pub trait EmbedderImports: HostHostProvider +
  HostRuntimeInstance {}` when it sees world-level resources — i.e.
  it interprets them as imports the host implements, not exports the
  host consumes. The interim workaround was a runtime-guest-local
  `wit/embedder.wit` variant that wrapped the resources in
  `interface embedder-api` so the host lane could bind through the
  wrapper interface's exported-resource shape.
- **Task 40 (Node lane, `wit-js-bindgen`, commit `b408131`).**
  Independent confirmation on the JS embedder-consumer path — same
  world-vs-interface split, same misdiagnosis of the surface as
  imports.
- **Task 36 (runtime-guest, `wit_bindings.rs`).** `wit-bindgen 0.36`
  guest-role code refuses to emit `Guest*` traits for hoisted-world
  resource exports for the same structural reason.

Three independent codegen paths converging on the same reading —
world-level resources are imports the host implements, not exports —
made the "no dead-weight wrapper" argument untenable. The revert
(2026-07-24) puts the two resources and their supporting types back
inside `interface embedder-api`; `world embedder` becomes
`export embedder-api; import embedder-callbacks;`. The runtime-guest's
local WIT copy is deleted and `wit_bindgen::generate!` now consumes
the shared `wit/wasmos-host/` directory alongside the Rust CLI's
`wasmtime::component::bindgen!` and the Node lane's `wit-js-bindgen`.
The JVM lane's generated `EmbedderApi` wrapper class stays — the
"dead weight" was cheaper than divergent codegen surfaces across
three lanes.

The ADR body above (§Decision, especially the `interface embedder-api
{ ... }` example) already reflects the wrapper shape; treat commit
`bd81b01`'s hoist as a two-week detour, not a milestone. The shape
guidance for future embedder additions: keep exported resources
inside `interface`s. Hoisting is a footgun that only one codegen
tool (webassembly4j-bindgen 2.0's initial output) was tolerant of.
