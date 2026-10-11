# Phase 5.6a Findings — Wasmos artifact-service state (upstream side)

Wasmos HEAD scanned: `~/git/wasmos/` @ `e68c761 feat(admission): wire AdmissionController into RuntimeLaneDispatcher`.

Task-context claims to sanity-check up front:

- **ADR-0002 does flag the ADR-0003 follow-up.** Confirmed at `~/git/wasmos/docs/adr/ADR-0002-fc-admission-integration.md:442` — "Suggest opening a follow-up ADR (0003) to spec `host:artifact-fetch`." That follow-up was **never opened** — ADR-0003 is `ADR-0003-http-as-runtime-capability.md` (the 0003 slot got reused). The WIT dep `wit/deps/host-artifact-fetch/fetch.wit` landed as `host:artifact-fetch@0.1.0` without a matching ADR.
- **The "wasmos:host@0.2.0" claim in the incoming context is aspirational, not current.** `~/git/wasmos/wit/deps/wasmos-host/*.wit` are ALL `package wasmos:host@0.1.0;`. ADR-0007 (`ADR-0007-websocket-capability.md:162`) shows `package wasmos:host@0.2.0;` inside a code sample, but as an aspirational Layer-1 shape — the version has not been cut.
- **`crates/composer/` and `crates/manifest-runner/` do not exist.** `crates/wasmos-manifest-codec/` (JSON codec + `walk_digests` helper) and `crates/wasmos-artifact-resolver/` (walks a manifest through an `ArtifactSource`) are the closest analogues. The `run` behaviour is spec'd in WIT (`wit/deps/wasmos-manifest/runner.wit`) but no in-tree Rust "runner" crate materialises it — that runner is exactly what an outer embedder writes over `wasmos-manifest-codec` + `wasmos-artifact-resolver`.
- **`browser:webgpu` is at `@0.9.0` upstream** (`~/git/wasmos/wit/deps/browser-webgpu/webgpu.wit:1`), not the `@0.8.0` cognition just adopted. Version-lineage seam has already moved.

## 1. Everything that touches "give me component bytes / manifest by name" today

### 1a. WIT surface — three distinct interfaces exist

| Interface | Package | Shape | Purpose |
|---|---|---|---|
| `host:artifact-fetch@0.1.0/fetch` | `~/git/wasmos/wit/deps/host-artifact-fetch/fetch.wit` | `fetch(digest: string) -> result<list<u8>, error>` | Guest-facing content-addressed retrieval. **Digest only** — no names, no listing. |
| `host:bootstrap@0.1.0/bootstrap` | `~/git/wasmos/wit/deps/bootstrap/bootstrap.wit` | `list-artifacts() -> list<artifact-descriptor>`, `get-artifact(name) -> result<list<u8>, string>`, `args() -> list<string>` | One-shot handoff from embedder to control-plane. **Preloaded name-keyed table.** Doc-comment (`bootstrap.wit:9-13`) is explicit: "Growth here is a smell. If a proposal wants to add ongoing IPC ... it belongs in `host:control-plane` instead — the handoff contract is one-shot by design." |
| `wasmos:bootstrap-host@1.0.0/artifact-source` | `~/git/wasmos/wit/deps/wasmos-bootstrap-host/host.wit:69-74` | `resolve-bootstrap-artifact(name: string) -> result<list<u8>, artifact-error>` | Pre-`wasmos-init` discovery only — config-provider component, WasmCM portable impl, recovery config. Explicitly kept "primitive" (`host.wit:11-13`: "If we ever grow a second hidden configuration API here we'll have lost the argument for zero-arg init() entirely."). |

Adjacent, not on the boot path:

- `sys:compose@1.0.0/emit::get-artifact(digest) -> result<list<u8>, error>` (`~/git/wasmos/wit/deps/sys-compose/emit.wit:20-21`) — composer-side artifact retrieval. Same digest-keyed shape as `host:artifact-fetch` but scoped to composition orchestrator flows.

### 1b. Rust host implementations of the interfaces above

`host:bootstrap.get-artifact / list-artifacts` — implemented against a preloaded `BootstrapCtx`:

- `~/git/wasmos/src/state.rs:44-57` — the storage type: `BootstrapCtx { artifacts: BTreeMap<String, BootstrapArtifact>, args: Vec<String> }`, `BootstrapArtifact { role, digest, bytes }`. Bytes are held in memory by the embedder.
- `~/git/wasmos/src/state.rs:227-254` — `impl host::bootstrap::bootstrap::Host for HostState` (outer store).
- `~/git/wasmos/src/state.rs:390-417` — same impl for `GuestStoreState` (inner store); `GuestStoreState::with_outer_ctx` copies the outer bootstrap ctx so nested targets loaded via inner `ComponentLinker` see the same table (see `~/git/wasmos/src/internal.rs:766-771`).

`host:artifact-fetch.fetch` — no in-tree host impl of the WIT surface yet, but the Rust host-side building blocks are in `crates/wasmos-artifact-cache/` (see 1c).

`wasmos:bootstrap-host/artifact-source` — implemented on the shim side in TypeScript at `~/git/wasmos/packages/wasmos-deployment-boot/src/artifact-source.ts` (`CacheStorageSource` — Cache API + fetch()+verify+populate). No provision-mode Rust impl of this specific interface located; the `wasmos-artifact-cache` `ArtifactSource` Rust trait speaks digest, not name.

### 1c. Rust crates in the wasmos workspace

| Crate | Version | Role |
|---|---|---|
| `crates/wasmos-artifact-cache/` | 0.1.0 | Phase D1 (provision-side) host implementation of `host:artifact-fetch`. `ArtifactSource` trait (`fetch(&Digest) -> Result<Vec<u8>, FetchError>`), `WritableSource` trait (adds `put`), `FsCache`, `MemoryCache`, `Composed` (fallback chain that populates writable caches backwards on hit — `~/git/wasmos/crates/wasmos-artifact-cache/src/source.rs:126-173`). `Digest` enum supports `blake3` / `sha256`, parses `"algo:hex"`. `FetchError` mirrors WIT error taxonomy 1:1. |
| `crates/wasmos-artifact-cache-http/` | 0.1.0 | HTTPS-backed `ArtifactSource` (ureq). Split from the base crate so embedders that only need in-process or filesystem CAS don't pull TLS. |
| `crates/wasmos-artifact-resolver/` | 0.1.0 | Composes `wasmos-manifest-codec` + `wasmos-artifact-cache`. `resolve_manifest(&DeploymentManifest, &dyn ArtifactSource) -> HashMap<digest_wire, Vec<u8>>` (`~/git/wasmos/crates/wasmos-artifact-resolver/src/resolve.rs:30-54`). Walks digest closure via `walk_digests`; sequential today. |
| `crates/wasmos-manifest-codec/` | 0.1.0 | JSON codec over the `wasmos:manifest` WIT record types plus `walk_digests()`. Rust structs mirror WIT 1:1 (kebab-case JSON keys). Ships bin `wasmos-manifest`. |
| `crates/resolver/` (`wasmos-resolver`) | 0.1.0 | ADR-0001 Layer-3 pure-algorithm provider resolver. **Not** an artifact fetcher — it picks between candidate `ProviderManifest` records (static metadata carried on each adapter) given a `CapabilitySet`. Two entry points: build-time `wasmos-resolve` binary and boot-time library. `system::SystemResolver` (`crates/resolver/src/system.rs`) is the Phase-5 boot-time counterpart consuming `ProviderRegistry` + `MachineGraph` from `wasmos-capability` / `wasmos-machine`. Does not touch bytes; picks between metadata rows the caller has already materialised. |
| `crates/wasmos-runtime-provider/` | 0.1.0 | Phase-11 pre-boot engine provisioner. `no_std`. `RuntimeProvider` trait, adopt/provision axes, `WasmtimeRuntimeProvider`, `WamrRuntimeProvider`. ADR-0017 §Consequences promises this "gains an artifact-cache mode alongside its existing engine-selection responsibilities" — additive, but the artifact cache is not currently wired here. |
| `crates/wasmos-handoff/` | **0.2.0** | Phase-9 orchestrator handoff. `HandoffContext`, `perform_handoff`, `ControlPlaneOrchestrator`. Transfers `ProviderRegistry` + `BootstrapCapabilities` + graphs + logs to the CP orchestrator once the foundational floor is up. Not artifact-adjacent; called out only because the task named it. |

## 2. Current WIT shape — the artifact interfaces verbatim

### 2a. `host:artifact-fetch@0.1.0` (digest-only, guest-facing)

`~/git/wasmos/wit/deps/host-artifact-fetch/fetch.wit:43-69`:

```wit
package host:artifact-fetch@0.1.0;

interface fetch {
    use tegmentum:common/errors@0.1.0.{error};

    /// Resolve a content-addressed digest to bytes.
    /// [full doc-comment naming host obligations: verify hash before
    /// return, MAY consult multiple sources, SHOULD apply size limit,
    /// MUST NOT block indefinitely]
    fetch: func(digest: string) -> result<list<u8>, error>;
}
```

`error` is the shared `tegmentum:common@0.1.0/errors.error` variant with the four canonical categories (`not-found`, `invalid-argument`, `resource-exhausted`, `internal`). No listing surface. No name-to-digest indirection. No trust/signature semantics.

### 2b. `host:bootstrap@0.1.0` (preloaded, name-keyed, one-shot)

`~/git/wasmos/wit/deps/bootstrap/bootstrap.wit:14-43`:

```wit
package host:bootstrap@0.1.0;

interface bootstrap {
    record artifact-descriptor {
        name: string,          // Name the control plane uses to fetch this artifact.
        role: string,          // "initial-module" / "policy-doc" / "workload-spec" / "config"
        digest: string,        // "blake3:abc..." — empty if embedder didn't compute one.
        size: u64,             // Zero if unknown.
    }

    list-artifacts: func() -> list<artifact-descriptor>;
    get-artifact:   func(name: string) -> result<list<u8>, string>;
    args:           func() -> list<string>;
}
```

Doc-comment (`bootstrap.wit:1-13`) frames the growth policy explicitly:

> "Growth here is a smell. If a proposal wants to add ongoing IPC, message dispatch, or state introspection to bootstrap, it belongs in `host:control-plane` instead — the handoff contract is one-shot by design. If it wants to grow cap-taxonomy operations, it belongs in `host:caps` — different concern, different lifecycle."

Practical consequence: extending `host:bootstrap` with "give me component bytes for this name at runtime" is architecturally out-of-charter. The right place is either (a) a new `wasmos:artifact` package, or (b) a v0.2.0 bump of `host:artifact-fetch` that adds name-keyed retrieval alongside digest-keyed.

### 2c. `wasmos:bootstrap-host@1.0.0/artifact-source` (bootstrap discovery)

`~/git/wasmos/wit/deps/wasmos-bootstrap-host/host.wit:15-84`:

```wit
package wasmos:bootstrap-host@1.0.0;

interface types {
    variant artifact-error {
        not-found,
        io(string),
        integrity(string),
        internal(string),
    }
    // (bootstrap-log-level also defined here)
}

interface artifact-source {
    use types.{artifact-error};
    resolve-bootstrap-artifact: func(name: string)
        -> result<list<u8>, artifact-error>;
}

interface environment {
    get-bootstrap-value: func(name: string) -> option<string>;
}

interface diagnostics {
    write: func(level: bootstrap-log-level, message: string);
}
```

Imported by the `wasmos-bootstrap` world (`wit/deps/wasmos-bootstrap/bootstrap.wit:121-127`). Names are host-scoped small strings for discovery-phase lookups. Charter is "keep primitive."

### 2d. `wasmos:manifest@0.1.0` — content-addressed component/workload refs

`~/git/wasmos/wit/deps/wasmos-manifest/types.wit:25-59`:

```wit
record component-ref {
    digest:    string,           // "blake3:..." — runner verifies before use.
    name:      option<string>,   // human label; runner never dispatches on it
    satisfies: option<string>,   // documentary — what interface this satisfies
}

record workload-ref {
    digest:         string,
    artifact-name:  string,  // "Name the runtime layer uses to fetch this via
                             //  host:bootstrap.get-artifact(name)"
    requested-caps: list<capability>,
}
```

`types.wit:44-50` explicitly binds `workload-ref.artifact-name` to `host:bootstrap.get-artifact(name)` — today. That coupling is the load-bearing thing to change: any WIT-mediated artifact-service that supersedes the preloaded `host:bootstrap` table needs the manifest's `artifact-name → bytes` step to route through it instead.

### 2e. `wasmos:runtime@0.3.0` — what a guest with bytes can do

`~/git/wasmos/wit/deps/wasmos-runtime/component-model.wit:20-44`:

```wit
resource component {
    from-bytes: static func(runtime: borrow<runtime>, bytes: list<u8>) -> result<component, error>;
    export-names: func() -> list<string>;
}
resource instance {
    from-component: static func(
        runtime: borrow<runtime>,
        component: borrow<component>,
        caps: list<capability>,
    ) -> result<instance, error>;
    invoke: func(export-name: string, args: list<value>) -> result<list<value>, error>;
}
```

Plus `wasmos:runtime@0.3.0/core::module.from-bytes` and `run::exec(component-bytes, caps) -> result<value, error>` — one-shot.

Composition today: `host:artifact-fetch.fetch(digest)` → `wasmos:runtime/component-model.component.from-bytes` → `instance.from-component` gives a guest a "load an arbitrary other component" capability, but only if it already knows the digest. Name-to-digest indirection is absent from the WIT layer — that arrow lives implicitly in the `workload-ref.artifact-name` binding to `host:bootstrap.get-artifact`.

## 3. v0.2 contemplations for the artifact layer

### 3a. ADR-0002 open questions § Digest resolution (`ADR-0002:429-442`)

Verbatim: "Add `host:artifact-fetch@0.1.0` — a new WIT package with `fn fetch(digest: string) -> result<list<u8>, string>`, wasmos-implemented from a configured cache. Recommended. ... Suggest opening a follow-up ADR (0003) to spec `host:artifact-fetch`."

Status: WIT landed (`fetch.wit` exists), ADR-0003 slot was reused for HTTP-as-runtime-capability. **No dedicated artifact-fetch ADR exists.** This leaves an unused ADR-numbering slot open for a "wasmos artifact-service" spec.

### 3b. ADR-0017 § Existing tree → design mapping (`ADR-0017:100-107`)

> Content-addressed byte retrieval → "Delivery implements this host-side, both in the JS shim (D1 adopt) and in a new `crates/wasmos-artifact-cache/` crate (D1 provision)."
>
> RuntimeProvider → "Extended with a filesystem/OCI/embedded artifact-cache implementation on the provision side."

ADR-0017 §Neutral (`:255-263`):

> "The existing WIT contracts (`wasmos:bootstrap`, `wasmos:manifest`, `host:artifact-fetch`, `wasmos:bootstrap-host`) do not change shape. They gain host-side implementations."
> "`crates/wasmos-runtime-provider/` gains an artifact-cache mode alongside its existing engine-selection responsibilities. This is additive, not a refactor."

The WIT-freeze commitment is explicit: the accepted delivery ADR does **not** extend `host:artifact-fetch` — it treats @0.1.0 as complete. Extending to a name-keyed or list-capable @0.2.0 is beyond ADR-0017's scope and needs its own ADR.

ADR-0017 §Missing services (`:269-297`) enumerates concerns delivery is supposed to surface diagnostically but not solve: registry authentication, egress control, rate limiting / retry, multi-region CAS, compression. Each is a candidate for artifact-service configuration.

### 3c. ADR-0017 § Deferred (`:299-316`)

Explicitly out of scope for D1-D5: delta updates, capability bundles beyond build-time expansion, PWA shared origin, automatic runtime-version selection, push-based prefetch, cross-origin cache sharing.

### 3d. ADR-0022 (cm-linker-sharing) and ADR-0027 (bootstrap linker hook)

Neither ADR discusses artifacts directly, but ADR-0027 is the **extension seam** any Phase-5.6 wiring will use:

`ADR-0027-bootstrap-linker-builder-hook.md:87-149` — accepted 2026-08-20 — introduces `bootstrap::BootstrapOptions { linker_builder: Option<Arc<dyn LinkerBuilder<HostState>>> }` and `init_with(options)`. Consumers who want to register an additional cap (e.g. a `host:artifact-fetch` implementation backed by a WIT-mediated artifact-service) implement `LinkerBuilder<HostState>` (typically wrapping `RuntimeLinkerBuilder::new().add_to_linker(l)?` first, then layering registrations) and hand it to `init_with`.

ADR-0027 Rollout Step 4 (2026-08-20) physically relocated `HostState`, `caps`, `add_to_linker`, `add_all_to_linker` etc. into `wasmos_runtime::internal::*` and made that module the permanent supported low-level surface. Every custom-linker builder body reaches for `wasmos_runtime::internal::caps::*`. That is the concrete host-side hook where a wasmos artifact-service `add_to_linker` call would land.

### 3e. `docs/design/wasmos-delivery.md` § 7.4 Artifact Fetch (`:309-343`)

Concrete provision-mode composition: `Composed` source over `.with_cache()` layers (writable, consulted first) + `.with_source()` layers (read-only, populated backwards on hit). `NotFound` falls through; any other error is fatal. Cache-write failures during populate are logged and swallowed. This is the shape any wasmos artifact-service host-impl slots into as another `ArtifactSource` fallback source.

## 4. Wasmos WIT packages by version — the version-lineage precedent

Grep of `~/git/wasmos/wit/deps/*/*.wit`:

| Package | Version |
|---|---|
| `browser:webgpu` | **@0.9.0** (task said 0.8.0 for cognition side — wasmos has moved) |
| `wasmos:runtime` | **@0.3.0** (was @0.1.0 in `wit-latest/`) |
| `wasmos:workflow` | **@0.2.0** — the ONLY current wasmos:* @0.2.0 |
| `wasmos:host` | @0.1.0 (ADR-0007 aspirational snippet mentions @0.2.0) |
| `wasmos:manifest` | @0.1.0 |
| `wasmos:admission` | @0.1.0 |
| `wasmos:audit` | @0.1.0 |
| `wasmos:chronos` | @0.1.0 |
| `wasmos:scheduler` | @0.1.0 |
| `wasmos:continuity` | @0.1.0 |
| `wasmos:secure-log` | @0.1.0 |
| `wasmos:bootstrap` | **@1.0.0** |
| `wasmos:bootstrap-host` | **@1.0.0** |
| `wasmos:configuration` | **@1.0.0** |
| `wasmos:relational-projection` | **@1.0.0** |
| `wasmos:sql`, `wasmos:sql-procedure` | **@1.0.0** |
| `host:artifact-fetch` | @0.1.0 |
| `host:bootstrap` | @0.1.0 |
| `host:caps`, `host:grants`, `host:control-plane`, `host:inspect`, `host:js`, `host:onnx-runtime` | @0.1.0 |
| `compose:dynlink` | @0.1.0 |
| `fortunecookie:admission-config` | @0.1.0 |
| `secure-log:log` | @0.1.0 |
| `sqlink:wasm` | @0.1.0 |
| `sys:compose` | @1.0.0 |
| `tegmentum:common` | @0.1.0 |
| `wasi:random` | @0.2.0 (vendored) |
| `wasip2:host` | @0.1.0 |
| `wasmcm:host` | @0.1.0 |

**The "0.2.0-lineage seam wasmos already uses" is thin.** The only actual wasmos-owned @0.2.0 WIT package is `wasmos:workflow`. The cognition-side hook uses `browser:webgpu@0.8.0` (with upstream `browser:webgpu@0.9.0`), and `wasi:random@0.2.0` — a vendored WASI package. Cognition should not assume a broad `@0.2.0` version story exists in wasmos WIT; the naming decision for a new artifact-service WIT package is essentially unconstrained by precedent.

Also relevant: `wasmos:runtime` is at **@0.3.0** on wasmos HEAD, not @0.1.0 as `wit-latest/` still records — meaning the cognition-side WIT worlds that `use wasmos:runtime/types@0.1.0` are one full minor version behind. Any artifact-service story that `use`s wasmos:runtime types has to speak @0.3.0.

## 5. Resolver / provider-manifest surface — where the "look up candidates" hook is

### 5a. What the resolver actually reads

`crates/resolver/src/lib.rs:20-51` — the classic Layer-3 algorithm consumes:

- `CapabilitySet` — kebab-case JSON of `{name, native, available}` tri-state entries (bootstrap output).
- `[ProviderManifest]` — a flat list of `{requires, enhanced-by, provides, priority, security-level}` records (`wit/deps/wasmos-runtime/provider-manifest.wit:80-140`).

Where those `ProviderManifest` bytes come from — `wit/deps/wasmos-runtime/provider-manifest.wit:45-58`:

> "The manifest travels alongside the artefact. Which carrier depends on the artefact type:
>   - `.wasm` adapter — a `wasmos-provider-manifest` custom section on the module.
>   - TS/npm provider — a `wasmos-provider-manifest` field in `package.json`.
>   - Rust source crate — a `provider-manifest.json` sidecar next to `Cargo.toml`, or a `[package.metadata.wasmos-provider-manifest]` block."

**Consequence for a WIT-mediated artifact-service:** the resolver doesn't look up bytes anywhere. It picks between candidate metadata rows the CALLER has already loaded. The "where do these bytes live" step is the caller's — historically that's `wasmos-artifact-resolver::resolve_manifest` walking a manifest through an `ArtifactSource`. To re-point candidate-loading at an artifact-service WIT import, the hook is either:

1. **The `ArtifactSource` Rust trait** (`crates/wasmos-artifact-cache/src/source.rs:15-23`) — implement it against a WIT-mediated artifact-service (`.with_source(Box::new(WitArtifactService::new(...)))`). Rest of the resolver stack (`Composed`, `resolve_manifest`) picks it up unchanged.
2. **The bootstrap linker builder** (ADR-0027, `bootstrap::BootstrapOptions::with_linker_builder`) — register a `host:artifact-fetch` (or a new `wasmos:artifact-service`) host-impl on the linker so guests that import the artifact-service surface see it.

Both hooks are cleanly available today. The seam is *not* in `crates/resolver/`; the resolver sits above the fetch layer and doesn't need to change.

### 5b. Boot-time `SystemResolver`

`crates/resolver/src/system.rs:29-49` — Phase-5 boot-time resolver consumes `ProviderRegistry` (from `wasmos-capability`) and `MachineGraph`, produces a `ResolvedGraph` from `wasmos-graph`. `ResolveInitError` mirrors the design-§26 `InitError` shape so `wasmos-init` lifts it verbatim.

The `ProviderRegistry` is a `CapabilityId → Vec<Provider>` map (`~/git/wasmos/crates/wasmos-capability/src/lib.rs:557`). Providers here are already-materialised host-side objects (not bytes to fetch); the registry is populated by `wasmos-init` earlier in the boot sequence. Artifact-service byte-loading, if it happens for boot-time providers, happens **upstream** of registry population.

## 6. Guest-facing "load-another-component" — does it exist?

**No unified `wasmos:component/loader` interface exists today.** What a guest with the right imports can compose:

1. **Get bytes by digest:** `host:artifact-fetch@0.1.0/fetch.fetch(digest) -> list<u8>` — guest-imported, digest keyed.
2. **Get bytes by preloaded name:** `host:bootstrap@0.1.0/bootstrap.get-artifact(name) -> list<u8>` — but the growth policy on this interface is explicitly closed.
3. **Load a component from bytes:** `wasmos:runtime@0.3.0/component-model.component.from-bytes(runtime, bytes) -> component`.
4. **Instantiate:** `instance.from-component(runtime, component, caps) -> instance`.
5. **One-shot alternative:** `wasmos:runtime@0.3.0/run.exec(component-bytes, caps) -> value` — fire-and-forget.

Composition of #1 + #3 + #4 gives a guest the operational capability to "load some other component and invoke it," gated on knowing the digest. There is no WIT interface today that binds name → bytes → CM-load into one call. The `wasmos:manifest.workload-ref.artifact-name` binding (types.wit:44-50) is the closest thing, and it's spec'd to route through `host:bootstrap.get-artifact` — the preloaded table.

### 6a. Bootstrap-time hook (ADR-0027)

For host-side registration of any new artifact-service interface, ADR-0027 is the single, supported entry point:

`bootstrap::init_with(BootstrapOptions::default().with_linker_builder(Arc::new(MyBuilder)))` where `MyBuilder: LinkerBuilder<wasmos_runtime::internal::HostState>` composes `RuntimeLinkerBuilder::new().add_to_linker(linker)?` with any new `add_to_linker` call that wires the artifact-service host impl. The seven primitive items a builder body reaches for (`add_to_linker`, `add_all_to_linker`, `HostState`, `GuestStoreState`, `HostData`, `GuestData`, `caps`) all live in `wasmos_runtime::internal::*` as of Rollout Step 4 (2026-08-20).

`ADR-0027:334-355` explicitly promises this API is permanent, not on a deprecation ladder.

## Implications for a "wasmos v0.2 artifact-service" story

Not decisions — these are the concrete inputs the synth agent will fold into 5.6b/5.6c ordering:

1. **Extension shape choice.** The upstream context strongly biases toward either (a) growing `host:artifact-fetch` from @0.1.0 → @0.2.0 with a name-keyed / listing surface added alongside `fetch(digest)`, or (b) minting a new package (e.g. `wasmos:artifact` or `wasmos:artifact-service`) at @0.1.0. ADR-0017's WIT-freeze commitment (`:255-257`) argues **against** silently mutating `host:artifact-fetch` and **for** either a version bump or a new package. ADR-0017's own extend-don't-fork rule (`:75-77`, "Where existing contracts are inadequate, extend them via WIT change") is compatible with both.
2. **The `wasmos:host@0.2.0` cut is aspirational.** If cognition wants to declare "wasmos v0.2 artifact-service," that's minting a new version-lineage, not joining an existing one. `wasmos:workflow@0.2.0` is the only current wasmos-owned @0.2.0 package.
3. **`wasmos:runtime` is at @0.3.0.** Any new artifact-service WIT that `use`s wasmos:runtime types will need to speak @0.3.0 (or the cognition-side `wit-latest/` mirror at @0.1.0 — but that's a fossil).
4. **The `ArtifactSource` Rust trait is the drop-in seam** for a wit-mediated artifact-service on the provision-mode side. No churn to resolver, manifest-codec, or handoff. The new impl becomes another `.with_source(...)` on the `Composed` chain.
5. **`bootstrap::init_with` + `LinkerBuilder<HostState>` is the ADR-0027-blessed way** to register the guest-facing WIT surface without forking bootstrap or reaching into deprecated shims.
6. **`host:bootstrap` cannot be the growth point.** Its own doc-comment forbids it. Whatever replaces the preloaded name-keyed table must be a distinct interface, and the `workload-ref.artifact-name` doc-comment binding in `wasmos:manifest/types.wit:49-50` needs a companion update.
7. **ADR-0003 slot is taken.** A new ADR for the artifact-service will need the next-available ordinal (0028+).
8. **No `crates/composer/` or `crates/manifest-runner/` exist** — the manifest runner is spec'd in `wit/deps/wasmos-manifest/runner.wit` and materialised by outer embedders over `wasmos-manifest-codec` + `wasmos-artifact-resolver`.
