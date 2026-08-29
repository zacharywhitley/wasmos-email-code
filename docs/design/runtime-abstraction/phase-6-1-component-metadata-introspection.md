# Phase 6.1 — Component-metadata introspection surface

**Status:** design ready for review, 2026-08-29.
**Consumer motivating this surface:** `datalink-contract` (external peer
repo `~/git/datalink/crates/datalink-contract/`).
**ADR reference:** ADR-0029 §Migration phases → Phase 6 workstream
(consumer-migration opt-in, opened after Phase 5.3 closed the last
`unmodelled` Val surface).

## What the consumer needs

`datalink-contract` is the *smallest possible peer-repo consumer* — 83
raw wasmtime matches across the whole crate, and only **two** of the
crate's `pub fn`s actually leak wasmtime types in their signatures:

```rust
pub fn component_contract_major(
    engine: &Engine, component: &Component, package: &str,
) -> Option<u64>

pub fn component_contract_version(
    engine: &Engine, component: &Component, package: &str,
) -> Option<(u64, u64)>
```

The other two `pub fn`s (`check_component_contract`,
`check_component_version`) are already wasmtime-free — they operate on
`Option<u64>` and `Option<(u64, u64)>` inputs. Migration touches only
the two leaky ones.

**What those two fns actually do** — verbatim from
`~/git/datalink/crates/datalink-contract/src/lib.rs:50` and `:87`:

```rust
for (name, _) in component.component_type().imports(engine) {
    let pkg = name.split('/').next().unwrap_or(name);
    if pkg.starts_with(package) {
        return match name.rsplit_once('@') {
            Some((_, ver)) => ver.split('.').next().and_then(|m| m.parse::<u64>().ok()),
            None => None, // unversioned -> legacy
        };
    }
}
None
```

The `_` in `(name, _)` is the imported `ComponentItem` — deliberately
discarded. **The only wasmtime API surface exercised is: iterate the
component's imported instance names as strings.** Nothing else.

## Design options considered

### A. `fn imported_instance_names(&self) -> Vec<String>` — recommended

Add one method to `CompiledComponentImpl` returning a fresh `Vec<String>`
of the component's imported instance names (e.g.
`["duckdb:extension/runtime@2.1.0", "wasi:io/streams@0.2.0", ...]`).
Consumer usage becomes:

```rust
for name in compiled.imported_instance_names() {
    let pkg = name.split('/').next().unwrap_or(&name);
    if pkg.starts_with(package) { ... }
}
```

**Cost:** one trait method, one adapter impl per adapter, one `Vec`
allocation per call (2-N strings, no hot path).
**Wins:** minimal surgery; the `_` type payload is dropped at the
adapter boundary so the api never sees `wasmtime::component::types::*`;
the WIT canonical-name parsing convention (`<pkg>/<iface>@MAJOR.minor.patch`)
stays at the caller where it belongs; future consumers wanting *other*
introspection get their own targeted methods rather than growing this
one.

### B. `fn imported_instance_names<'a>(&'a self) -> Box<dyn Iterator<Item = &'a str> + 'a>`

Same shape, iterator return. Trades the `Vec` allocation for one
`Box<dyn Iterator>` allocation per call plus the wasmtime-side iterator
lifetime plumbing.

**Rejected because:** the allocation delta is trivial (2-N strings vs
one boxed iterator + N `&str`s), the ergonomic delta is minimal
(`for name in ...` reads the same), and preserving `&str` borrows
across the adapter boundary would force the trait method to hold an
adapter-internal engine reference in the iterator's lifetime — solvable
but not worth it for a non-hot-path introspection call.

### C. `fn find_imported_package_version(&self, package: &str) -> Option<PackageVersion>`

Bake the entire parsing convention into the api. Consumer becomes
one-liner:

```rust
compiled.find_imported_package_version(package).map(|v| v.major)
```

**Rejected because:** it commits the api to a specific WIT identifier
grammar (`pkg/iface@MAJOR.minor.patch`), which is a WIT canonical
convention not an execution-contract concern. If a future consumer
wants a different parse (e.g. semver with pre-release tags, or a
`namespace:package@version` variant that omits the interface), we've
either broken the api or added a second method. Better to expose the
list and let each caller parse.

### D. Return a richer `ComponentType` opaque handle

Full introspection surface — enumerate imports AND exports AND their
types. Overreach for this consumer; no inventory-motivated demand for
the type detail; violates the ADR §Phase 4-preflight discipline of
"model only what a workload asks for."

**Decision: option A.** Smallest api growth that lets `datalink-contract`
drop wasmtime entirely.

## Concrete API growth (Phase 6.1a)

`runtime/api/src/component.rs` — add one trait method:

```rust
pub trait CompiledComponentImpl: Send + Sync + 'static {
    fn name(&self) -> &str;
    fn as_any(&self) -> &dyn Any;

    /// The WIT instance names this component imports. Adapter-owned
    /// enumeration of the component's import section as it appears at
    /// the WIT boundary — one string per imported instance, in the
    /// order the component-model runtime returns them.
    ///
    /// Names follow the WIT canonical grammar:
    /// `<namespace>:<package>/<interface>[@<version>]`, e.g.
    /// `duckdb:extension/runtime@2.1.0` or the unversioned legacy
    /// form `wasi:io/streams`. Parsing is left to callers — different
    /// consumers extract different fields (package major, full
    /// (major, minor), namespace, etc.), and baking a parse into the
    /// api would commit us to one grammar.
    ///
    /// Returns an empty `Vec` for components with no imports (rare
    /// but legal — a self-contained component).
    ///
    /// **Not for hot paths.** Consumers call this once at load time
    /// (contract-version guard, extension registration, etc.), never
    /// in a per-invocation loop. Allocation is a fresh `Vec` per
    /// call; the underlying adapter implementation may internally
    /// consult a cached type descriptor if the runtime provides one.
    fn imported_instance_names(&self) -> Vec<String>;
}
```

And a passthrough on `CompiledComponent`:

```rust
impl CompiledComponent {
    pub fn imported_instance_names(&self) -> Vec<String> {
        self.inner.imported_instance_names()
    }
}
```

## Adapter implementation

Both adapters — `runtime/wasmtime/v48/src/compiled.rs` and
`runtime/wasmtime/edge/src/compiled.rs` (kept in sync):

```rust
pub(crate) struct WasmtimeCompiledComponent {
    pub(crate) inner: wasmtime::component::Component,
    pub(crate) name: String,
    /// Phase 6.1 — engine ref kept for imports/exports introspection
    /// (wasmtime::component::Component::component_type().imports(engine)
    /// requires the Engine to resolve type descriptors). Engine is
    /// Arc-shaped internally; the clone is a refcount bump.
    pub(crate) engine: wasmtime::Engine,
}

impl CompiledComponentImpl for WasmtimeCompiledComponent {
    fn name(&self) -> &str { &self.name }
    fn as_any(&self) -> &dyn Any { self }

    fn imported_instance_names(&self) -> Vec<String> {
        self.inner
            .component_type()
            .imports(&self.engine)
            .map(|(name, _)| name.to_string())
            .collect()
    }
}
```

`runtime/wasmtime/{v48,edge}/src/runtime.rs::compile_component` grows
one line: the constructor passes `engine: self.engine.clone()` alongside
the existing `inner` and `name`.

## Conformance check (44 → 45)

New check in `runtime/conformance/src/checks/cargo_component_fixture.rs`:

```rust
imported_instance_names_returns_the_fixture_imports
```

The `wasmos-runtime-fixture-add` cargo-component fixture (from Phase 3b)
is a self-contained component with **zero imports** — its world declares
only exports. So the first sub-case verifies the empty-imports path:

- Compile the fixture, call `.imported_instance_names()`, assert
  `Vec::<String>::new()` (or `is_empty()`).

For an imports-present sub-case, reuse the existing
`fixtures.rs::echo_host_component` handwritten-WAT fixture (built for
Phase 4-unblocker HostImports) which imports `example:host/echo`:

- Compile, call `.imported_instance_names()`, assert the returned Vec
  contains an entry whose `starts_with("example:host")` is true.
- Assert exactly one entry (the WAT fixture imports one interface).

That's two sub-cases in one check — no new fixture crate needed. Suite
goes 44 → 45; differential harness continues to enforce v48 + edge
agreement.

## Adapter unit tests

`runtime/wasmtime/{v48,edge}/src/compiled.rs` (new `#[cfg(test)]`
module — the crate has no existing unit tests in this file yet, so we
introduce the pattern):

- `imported_instance_names_of_a_no-imports_component_is_empty` —
  compile the fixture bytes via the adapter's `compile_component` and
  assert empty.
- `imported_instance_names_returns_wit_canonical_names` — compile the
  echo-host component (WAT built inline like the HostImports test),
  assert the returned Vec has one entry matching
  `"example:host/echo"` (or with a `@` version suffix if wit-parser
  emits one).

## datalink-contract migration (Phase 6.1b)

`crates/datalink-contract/Cargo.toml`:

```diff
-wasmtime = { version = "48.0.0", features = ["component-model"] }
+wasmos-runtime-api = { path = "../../../wasmos/runtime/api" }
+# (or the crates.io version once published)
```

`crates/datalink-contract/src/lib.rs`:

```diff
-use wasmtime::component::Component;
-use wasmtime::Engine;
+use wasmos_runtime_api::CompiledComponent;

 pub fn component_contract_major(
-    engine: &Engine,
-    component: &Component,
+    component: &CompiledComponent,
     package: &str,
 ) -> Option<u64> {
-    for (name, _) in component.component_type().imports(engine) {
+    for name in component.imported_instance_names() {
         let pkg = name.split('/').next().unwrap_or(name);
         ...
```

Same shape for `component_contract_version`. The `check_*` helpers
already take `Option<u64>` / `Option<(u64, u64)>` — no changes.

**Tests** — `crates/datalink-contract/src/tests` module: the existing
tests only exercise the two `check_*` helpers with synthesized
`Option<..>` inputs (never touch wasmtime), so **the existing test
suite carries over unchanged**. That's a strong signal the migration
is a genuine API-shape swap, not a semantic one.

**Callers of `component_contract_major` / `component_contract_version`:**
grep across `~/git/datalink` and `~/git/ducklink` / `~/git/sqlink` for
call sites — each site needs its wasmtime `&Engine, &Component` pair
swapped for a `&CompiledComponent`. That's the ripple. Expected count
is small (each is a load-time guard called once per component load,
so one site per host).

**Verification steps for the datalink side:**

1. `cargo test -p datalink-contract` — the 6 existing tests still pass
   (they operate on Option inputs and never touched wasmtime, so this
   is a strong lower bound).
2. `cargo tree -p datalink-contract | grep -c wasmtime` — must return
   `0`. This is the concrete drain signal.
3. `cargo check --workspace` in datalink — flushes callers.
4. Each caller migrated in the same landing (they're all one-liners
   swapping `&Engine, &Component` for `&CompiledComponent`).

## Success signal

The consumer-migration workstream's proof-of-concept: **one external
peer-repo crate that used to depend on wasmtime directly no longer
does.** When wasmtime 49 ships, `datalink-contract` will not need a
bump — the ADR §48 success criterion realized against a real consumer
for the first time.

Everything else in datalink (`datalink-dynlink`, the five endpoint
harnesses, `datalink-contract`'s own callers) is a separate migration
decision — datalink-dynlink is Phase-4.7-style ("is this a Linker
installer that reclassifies, or does the api grow a HostImports
counterpart?"); the harnesses are runtime-host category and stay
wasmtime-shaped. Those are separate landings.

## Rollout order

Land as three separate commits:

1. **Phase 6.1a-api** — trait method + passthrough on `CompiledComponent`
   in `wasmos-runtime-api`.
2. **Phase 6.1a-adapter** — both adapters implement the method; unit
   tests + conformance check; suite 44 → 45; differential green.
3. **Phase 6.1b** — datalink-side migration (separate repo commit,
   consumes wasmos-runtime-api via path dep or published version).

Each commit is independently reviewable and revertable. The wasmos
side (1 + 2) is safe to land whether or not datalink actually migrates
— the surface is small, inventory-motivated, and has adapter-level
tests of its own. The datalink migration (3) can then follow at
datalink's pace.
