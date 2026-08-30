# State of the ADR-0029 wasmos runtime abstraction

**As of 2026-08-29** (Phase 6.7.e landed). Consolidation of where the wasmos runtime
abstraction stands, what's proven, what's known-gap, and what the
next work items are — so a future session can pick up without
re-reading the whole Phase 6 landing chain.

## Executive summary

The wasmos runtime abstraction is **complete for component-model
consumers**. `wasmos-runtime-api` + adapters (v48 + edge) + selector
+ conformance + differential serve the full compile → instantiate →
invoke lifecycle including host imports with resource-typed methods.
Proven end-to-end against a real consumer workload (datalink-dynlink
v0.2.0 via ducklink's compose_dynlink_dlopen test) and mirrored in
wasmos's own conformance suite.

## What's landed (Phase 6+)

### Abstraction primitives on `wasmos-runtime-api`

| Primitive | Phase | Purpose |
|---|---|---|
| `Runtime` trait (compile, instantiate, WASI env) | 1a, 2a, 2b | Core execution contract |
| `CompiledComponent` / `CompiledModule` | 1a, 2a | Opaque compiled artifacts |
| `Instance` + `call_export` + `call_wasi_command` | 2b | Component invocation |
| `Value` enum (26 variants) | 1c, 4-preflight, 5.2, 5.3, 6.2.b | Portable canonical-ABI values |
| `ExecutionContext` + `WasiEnvironment` | 2b | Per-instance runtime config |
| `HostImports` + `HostCall` | 4-unblocker | Register host-provided WIT interfaces |
| `HostCallContext::new_host_resource` | 6.2.b.2 | Mint fresh host-owned resource handles |
| `HostCallContext::resource_rep` | 6.2.b.3 (fixed) | Recover rep from round-tripped resource |
| `Value::Bytes(Bytes)` | 6.2.b | Zero-copy byte-payload path |
| `Value::Resource` id-mediated indirection | 5.2 | Cross-store safe opaque handles |
| Auto-registered resource types on HostImports | 6.2.b | Adapter handles resource TYPE declaration |
| `WasiEnvironment::with_stdout_capture` / `_stderr_capture` | 6.2.b.4 | Test-side output capture |
| `imported_instance_names()` | 6.1a | Component-metadata introspection |
| `RuntimeCapabilities` + `RuntimeMetadata` | 1a, 8a-e | Capability negotiation |
| `ResourceLimiter` enforcement (memory + table bounds) | 6.1 | Guest resource enforcement |
| Epoch interruption for execution deadlines | 6.2 | Long-running guest bound |
| Shared memory via `SharedMemoryDescriptor` | 8e | wasm:threads primitives |
| Pooling allocator + profiling + cache | 8b-d | Advanced wasmtime knobs |
| Preview3-adjacent Val flavours (Map, Future, Stream, etc.) | 5.3 | Zero unmodelled `Val` variants |
| `HostCallBuilder` + `method_handler!` macro | 6.4 | Ergonomic per-method registration |
| `CoreValue` + `ModuleInstance::call_function` | 6.5 | Core-module TypedFunc-style direct call |
| `CoreImports` + `CoreImportFn` | 6.5.a | Core-module host-provided fn imports |
| `SharedMemoryImports` + `SharedMemory::read`/`write` | 6.5.b | Shared-memory into core-module linker + host byte access |
| Girder-shape composite conformance check + migration guide | 6.5.c | Composition proof + wasmtime→wasmos playbook |
| Runnable `girder_shape` example on v48 + edge | 6.5.d | Executable public-API surface check; consumer reference |
| `#[host_iface]` proc-macro (MVP) | 6.6 | Generate `impl HostCall` from an inherent-impl block; dispatch by kebab-cased fn name + `#[method("...")]` override for wit-bindgen resource shapes |
| `#[host_iface]` typed-return support | 6.7.a | Auto-wrap `RuntimeResult<T>` for T ∈ {`Vec<Value>`, `()`, `Value`, primitives (bool/int/float/char/String)}; error on unsupported |
| `#[host_iface]` typed-arg support | 6.7.b | Per-position lift from `Vec<Value>` args; arity + variant-mismatch errors name method/index/expected/actual. Legacy `Vec<Value>` passthrough still works alongside typed methods on the same impl. |
| `#[host_iface]` one-level containers | 6.7.c | Both directions: `Option<T>`, `Vec<u8>` (→ Bytes), `Vec<primitive>` (→ List). Unblocks the ducklink bucket-B interfaces (`extension_settings`, `extension_logging`, `extension_secret`, `extension_compression`) per Phase 6.2.d.2 recon. |
| `WitEnum` trait + `#[derive(WitEnum)]` + `#[host_iface]` auto-integration | 6.7.d.1 | Unit-variant Rust enums lift/lower against `Value::Enum(String)`; variant names auto-kebab-case with `#[wit_variant("...")]` override. `#[host_iface]` classifier falls through to `<T as WitBridge>::from_value/to_value` for unknown type names — unblocks the bulk of ducklink's enum-typed methods (Loglevel, SettingType/Scope, Capabilitykind …). |
| `WitBridge` unified trait + `WitRecord` derive | 6.7.d.2 | Unified `WitBridge` trait (`from_value`/`to_value`); `WitEnum` + `WitRecord` become marker supertraits. New `#[derive(WitRecord)]` for named-field structs — snake_case → kebab-case field names, `#[wit_field("...")]` override. Fields lift/lower via WitBridge, so nested WitEnum-in-WitRecord and WitRecord-in-WitRecord work naturally. Blanket WitBridge impls for primitives + Value make struct fields typed. |
| Container-type blanket WitBridge impls | 6.7.d.2.b | `impl<T: WitBridge> WitBridge for Option<T>`, `impl<T: WitBridge> WitBridge for Vec<T>` (→ `Value::List`), `impl WitBridge for Bytes` (→ `Value::Bytes`). Zero macro changes — struct fields of container types compose automatically through the derive's per-field WitBridge delegation. `Vec<u8>` as a field type uses list-of-U8 shape; consumers who want Bytes semantics use the `Bytes` newtype. |
| `WitVariant` derive | 6.7.d.3 | `WitVariant` marker + `#[derive(WitVariant)]` for Rust enums with payloaded cases — maps to `Value::Variant { discriminant, payload }`. Supports unit cases (no payload), single-field tuple cases (payload = field.to_value), and named-field cases (payload = `Value::Record` of fields lifted via `WitBridge`). Multi-field tuple cases rejected — WIT variant holds one payload type; wrap in named-field. Case names auto-kebab-case, `#[wit_case("...")]` override. Nested WitBridge composition (variant case payload can be primitive, WitEnum, WitRecord, WitVariant, or container). |
| `Resource<T>` marshalling via `HostResourceType` | 6.7.e | `HostResourceType` trait (INTERFACE + NAME `&'static str` constants); `#[derive(HostResourceType)]` proc-macro with `#[wit_resource(interface, name)]` attribute; `HostCallContext::new_typed_resource<T>` / `typed_resource_rep<T>` convenience wrappers. `#[host_iface]` classifier detects `Resource<T>` at the top-level arg/return position and emits ctx-mediated lift (`typed_resource_rep` + `Resource::from_raw`) / lower (`new_typed_resource`). Full round-trip preserves rep. Every WIT type shape is now `#[host_iface]`-covered. |

### Architectural infrastructure

- `wasmos-runtime-api` — zero wasmtime dep; api_scan mechanically enforces
- `wasmos-runtime-api-macros` — proc-macro companion, ships `#[host_iface]` (Phase 6.6). Zero wasmtime dep.
- `wasmos-runtime-wasmtime-v48` — LTS adapter (wasmtime 48.0.1)
- `wasmos-runtime-wasmtime-edge` — edge adapter (currently at v48 too; bumps first when 49 ships)
- `wasmos-runtime-select` — feature-gated one-adapter-at-a-time selector
- `wasmos-runtime-conformance` — 54 checks; runs against every adapter
- `wasmos-runtime-differential` — asserts LTS + edge agree check-by-check
- `wasmos-runtime-dep-check` — CI enforcement of the runtime-abstraction dep graph
- `wasmos-runtime-cli` — operator binary (info / run / conform)

### Publishing

All five publish-candidate crates are prep-complete for crates.io
(license, repository, keywords, categories, rust-version, publish
flag on). `cargo publish -p wasmos-runtime-api --dry-run` succeeds.
Actual publish waits on operator credentials + namespace ownership
resolution.

Publish order documented at `phase-6-to-crates-io.md`:
`wasmos-runtime-api-macros` → `wasmos-runtime-api` → `-conformance` → `-wasmtime-v48` →
`-wasmtime-edge` → `-select` → `-differential`. The macros crate publishes
first because `wasmos-runtime-api` depends on it (Phase 6.6).

### End-to-end verification

Three layers of proof:

1. **Adapter unit tests** — Val ↔ Value marshal, cross-store guards,
   resource creation/rep-recovery. Run under `cargo test -p
   wasmos-runtime-wasmtime-v48`.
2. **Wasmos-native conformance** (54 checks) — cargo-component
   fixture drives real guests through the abstraction. New:
   `drive_provider_round_trips_host_resource_via_hostimports`
   exercises the full compose-style host-resource round-trip
   (Phase 6.2.d.1 mirror).
3. **Cross-repo integration** — datalink-dynlink-wasmos v0.1.0 + ducklink's
   compose_dynlink_dlopen test drives a real dlopen guest end-to-end.
   Available via `just conform-runtime-abstraction-e2e`.

### CI

`.github/workflows/ci.yml` `runtime-abstraction` job builds the
Phase 3b cargo-component fixture + runs both adapters' conformance
suites + differential. Runs on every push / PR. The general
`test` job also runs `cargo test --workspace` but skips
fixture-backed checks; the dedicated job catches fixture-only
regressions.

## Consumer migration status

### Migrated (using the abstraction today)

- **`datalink-contract`** (Phase 6.1b) — `component_contract_major` +
  `component_contract_version` use `CompiledComponent::imported_instance_names()`.
  `cargo tree | grep -c wasmtime` = 0.

- **`datalink-dynlink-wasmos` v0.1.0** (Phase 6.2.c + coexistence
  Phase 6.2.c D2) — full compose:dynlink/linker host machinery on
  wasmos-runtime-api. Ships on datalink main alongside `datalink-dynlink`
  v0.1.x. `cargo tree | grep -c wasmtime` = 0.

- **Ducklink's dlopen test path (`DynState`)** (Phase 6.2.d.1) — the
  `compose_dynlink_test_support::DynState` migrated to
  datalink-dynlink-wasmos. Production paths (ExtensionStoreState,
  DotcmdState) still on datalink-dynlink v0.1.x.

### Not migrated

- **Ducklink's `ExtensionStoreState`** (Phase 6.2.d.2 deferred) —
  the production extension loader. ~260 wasmtime call sites in
  ducklink; `load_component_with_dynlink` integrates deeply with
  24 duckdb:extension host imports + the `DuckdbExtension` bindgen
  bindings. Estimated 6-9 sessions per-repo focused work.

- **Ducklink's `DotcmdState`** (Phase 6.2.d.3 deferred) — similar
  shape, similar scope.

- **`sqlink-host`** (Phase 6.2.e deferred) — largest of the consumers
  by usage volume. Heavy async flavor use across many files. Uses
  its own path through `datalink-dynlink` v0.1.x (async bindgen +
  the `AsyncDynLinkBridge` shape). Would use `datalink-dynlink-wasmos`
  once migrated.

- **`girder-runtime`** (Phase 4.6.a G2 reclassified) — wasmos accepts
  it as a "peer-repo runtime distribution bridge" (wasmtime-native
  by design). See "Known abstraction gaps" for what would need to
  land to make girder migratable.

- **Other peer repos** — wasm-cm (459 sites), tvm-wasm (670+
  sites), wasm-continuity — not yet actively considered for
  migration.

## Known abstraction gaps

### Component-model consumers — none blocking

Every primitive datalink-dynlink-wasmos needed is landed. The bug
class Phase 6.2.b.3 caught (round-trip parallel-map broken by
per-lift handle_id changes) has both a fix and standing coverage.
No open primitive requests.

### Core-module consumers (Girder-specific) — CLOSED

All three primitive gaps that blocked girder migration have landed,
plus a composite proof + migration playbook (Phase 6.5.c):

1. **Phase 6.5** — `ModuleInstance::call_function(name, &[CoreValue])`
   for direct core-module calls (the TypedFunc-shaped primitive).
2. **Phase 6.5.a** — `CoreImports` + `CoreImportFn` for host-provided
   fn imports on core modules.
3. **Phase 6.5.b** — `SharedMemoryImports` + `SharedMemory::read` /
   `SharedMemory::write` for feeding a shared region into a core
   module's `(import "env" "mem" (memory ... shared))` + reading/
   writing bytes on it from the host side.
4. **Phase 6.5.c** — composite conformance check
   `shared_memory.girder_shape_composite_end_to_end` proves the
   three primitives compose on one instantiation (a real girder-
   shape workload) + migration guide
   `phase-6-5-girder-migration-guide.md` maps every wasmtime API
   girder uses today to its wasmos replacement with code snippets.

Together these give girder every primitive its wasmtime path uses,
prove they compose end-to-end, and hand the girder team a
one-doc playbook for the consumer refactor. Consumer-side migration
(per Phase 4.6.a G2 disposition + the girder team's schedule) is
the remaining work — not blocked by wasmos.

### Consumer-ergonomics (nice-to-have)

- **HostCall builder** — currently consumers pattern-match on
  method name in a big `async fn call` body. A `HostCallBuilder`
  that lets consumers register method fns individually would be
  more ergonomic:
  ```rust
  HostCallBuilder::new()
      .method("resolve-by-id", |ctx, args| async { ... })
      .method("[method]instance.invoke", |ctx, args| async { ... })
      .build()
  ```
- **HostImports macro** — a proc-macro `#[wasmos::host_iface]` that
  generates a HostCall impl from a Rust trait, similar to wit-bindgen
  but for the abstraction. Would dramatically reduce the ducklink
  6.2.d.2 migration cost (24 interfaces × N methods).
- **Stdin capture** — analog of stdout capture (6.2.b.4). Some
  consumer flows need to feed stdin bytes to guests programmatically.
- **Container type marshalling for `#[host_iface]`** — currently
  the macro supports primitives + `Value`. Phase 6.2.d.2 recon
  surfaced enums, records, and `Vec<primitive>` as the shapes
  the ducklink migration would benefit from most. Manual fallback
  via `Vec<Value>` passthrough works today. See
  `phase-6-2-d-2-recon.md` for the impact analysis. Deferred to
  Phase 6.7.c+.

### Runtime alternatives — not blocked but not exercised

- **WAMR adapter** — the abstraction was designed to serve non-wasmtime
  runtimes but only wasmtime adapters exist today. A WAMR adapter
  would validate the abstraction against a different implementation
  and catch wasmtime-specific assumptions that leaked in.
- **Browser adapter** — similarly, a browser adapter (compiling to
  wasm + shimming) would validate the abstraction at a very
  different runtime surface.

## The three coordination breaks + the mitigation

The Phase 6 workstream hit the same class of bug three times:
divergent git-rev pins between wasmos and consumers resolving to
different `wasmos-runtime-api` crate identities in the same dep
graph.

- **Phase 6.1b `[patch]` cascade** — silently broke wasmos main
  until surfaced during Phase 6.2.b work
- **Phase 6.2.b.2 dep mismatch** — datalink-contract vs ducklink git-dep
  revs diverged
- **Phase 6.2.d.1 dep mismatch** — datalink-dynlink-wasmos vs
  ducklink-host git-dep revs diverged

**Root cause:** git-dep-with-rev-pin is fragile across a multi-repo
graph. Two consumers pinning different revs to the same underlying
crate get two crate identities — types don't unify.

**Long-term fix:** publish `wasmos-runtime-api` to crates.io.
Consumers switch from `git = "...", rev = "..."` to `version = "0.1"`.
Cargo's version resolver ensures a single crate identity. Prep
done; publish is one command.

**Short-term mitigation:** `cargo check --workspace` on wasmos MUST
follow any migration touching the `[patch]` block target. Documented
in the ADR discipline note.

## Recipes

- `just conform-runtime-abstraction` — build fixture + local
  conformance + differential
- `just conform-runtime-abstraction-e2e` — cross-repo end-to-end
  (needs sibling checkouts of ducklink + webassembly-component-orchestration)
- `just conform-runtime-abstraction-all` — the load-bearing recipe;
  workspace check + local conformance + e2e
- `just girder-shape-example` — runnable composite girder-shape
  example on both LTS + edge adapters (Phase 6.5.d)

## Ready-to-execute next sessions

Ordered by user-visible value / bounded-ness:

1. **Publish `wasmos-runtime-api` to crates.io** — bounded, one
   command, unlocks version-pinning for all consumers. Requires
   operator credentials.
2. **Publish downstream runtime crates** — 4 more crates
   (`-conformance`, `-wasmtime-v48`, `-wasmtime-edge`, `-select`)
   in dep order. Each is one `cargo publish -p ...` after api
   lands.
3. **Phase 6.2.d.2 — ducklink ExtensionStoreState migration.**
   Recon landed at `phase-6-2-d-2-recon.md`: mapping of all 27
   Host trait impls to `#[host_iface]` under the current wasmos
   surface. 5-7 sessions under today's macros; drops to 3-4 if
   Phase 6.7.c-e (container/record/resource marshalling) land
   first. Runs on ducklink's schedule per Phase 4.6.a D3
   disposition.
4. **Phase 6.2.e** — sqlink async migration. Similar scope.
5. **Phase 6.2.d.2 ducklink execution — no wasmos-side gap left.**
   With Phase 6.7.e landed, every WIT type shape ducklink's 27
   Host trait impls use (primitives, containers, enum, record,
   variant, `Resource<T>`) has a working `#[host_iface]`
   integration. Recon estimate: 2-3 sessions on the ducklink
   side, no wasmos accelerators remaining.
6. **Girder consumer-side migration** — all wasmos-side primitives
   landed (6.5, 6.5.a, 6.5.b). The migration is now the girder
   team's schedule per Phase 4.6.a G2 disposition.
7. **WAMR adapter** — different runtime validation. Weeks of work;
   own workstream.

## Session-boundary hygiene

Any session extending this workstream must:

1. **Read this doc first** before starting.
2. **Verify current wasmos main + peer repo main tips** — commits
   land quickly; the SHAs here go stale.
3. **After any wasmos-side change that could cascade via `[patch]`:**
   `cargo check --workspace` on wasmos AND `just
   conform-runtime-abstraction` AND (if sibling checkouts present)
   `just conform-runtime-abstraction-e2e`.
4. **When a new abstraction primitive lands:** bump
   datalink-dynlink-wasmos's wasmos rev, push, then bump ducklink's
   revs, push. Skipping any of these creates the divergent-rev bug
   class.

## Related docs

- `ADR-0029-runtime-abstraction-wasmtime-versioning.md` — the
  authoritative design + phase log
- `phase-6-1-component-metadata-introspection.md` — 6.1a design
- `phase-6-2-datalink-dynlink-disposition.md` — Phase 6.2 disposition
- `phase-6-2-b-2-fresh-host-resource.md` — 6.2.b.2 design + F1 pick
- `phase-6-2-d-ducklink-migration.md` — ducklink migration scoping
- `publish-to-crates-io.md` — publish order + operator steps
- `phase-6-5-girder-migration-guide.md` — wasmtime → wasmos primitive
  mapping playbook for the girder consumer refactor
- `phase-6-2-d-2-recon.md` — ducklink ExtensionStoreState migration
  mapping (27 interfaces bucketed A/B/C by macro readiness);
  surfaces the wasmos-side follow-ups (Phase 6.7.c-e) that would
  reduce migration cost
- Phase 0 inventory docs (`inventory-*.md`) — per-repo wasmtime coupling maps
