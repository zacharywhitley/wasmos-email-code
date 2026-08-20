# ADR 0018 — `wasmos:host/invocation-context@0.1.0` — runtime-attested per-call identity

- **Status:** Accepted (WIT + provider + host-side impl all landed)
- **Date:** 2026-08-03
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `wit/deps/wasmos-host/invocation-context.wit` (the interface this ADR pins),
  `docs/adr/ADR-0016-wasmos-audit-v1.md` (§Runtime-attested context — the immediate consumer),
  `crates/wasmos-audit-provider/` (first wasm-guest consumer; uses `current()` to fill the ADR-0016 envelope's runtime-injected fields),
  `crates/wasmos-audit/src/context.rs` (native `AuditContext`, the in-process analogue this ADR does NOT replace — see §Alternatives)
- **Related memory:** —

## Context

ADR-0016 pinned three runtime-injected fields into every audit envelope — `producer`, `invocation-id`, `capability-id` — and stated up-front that they are host-attested, not guest-supplied ("Guests cannot forge them"). The native path solved this by capturing `producer` at `SecureLogSink` construction and reading `invocation-id` + `capability-id` from an ambient `AuditContext` (thread-local) around the `record` call.

The wasm-guest path can't reuse either mechanism:

- Per-consumer `SecureLogSink` construction happens in the runtime bootstrap; a wasm-guest calls `wasmos:audit/audit.append(event)` at runtime, and the provider component (`wasmos-audit-provider`) has no per-guest construction hook to bake `producer` into.
- A thread-local doesn't cross the component boundary. A guest that "sets" an ambient context can only set it inside its own instance; the provider component sits behind an ABI wall.

`wasmos-audit-provider` (commit `6cddccd`) shipped with v0.1 placeholders: hardcoded `producer = "wasmos-audit-provider"`, a fresh v4 UUID for `invocation-id`, `capability-id = None`. Envelope-shape-honest but not runtime-attested — verifiers keying off these fields see the provider's own identity for every call, not the calling guest's, and can't correlate a sealed record with the invocation that produced it.

The gap is the missing WIT interface for the runtime to hand a per-invocation identity block to any imported provider (audit today; tracing / metrics / rate-limiting in future) without threading it through call arguments.

## Decision

Ship `wasmos:host/invocation-context@0.1.0` in the existing `wasmos:host@0.1.0` package (adjacent to `kv`, `http`, `timers`, `websocket`, `http-streaming`). Interface:

```wit
interface invocation-context {
    record context {
        producer:      string,
        invocation-id: string,
        capability-id: option<string>,
    }
    current: func() -> context;
}
```

Update `wasmos-audit-provider`'s wrapper world `provider-impl` to `import wasmos:host/invocation-context@0.1.0` and consume `current()` in `audit.append`. The v0.1 placeholders for `producer` + `invocation-id` + `capability-id` fall out; `stream-id` remains a v0.1 placeholder pending a separate v0.2 sibling (`wasmos:host/audit-scope` or a second field here).

### Load-bearing invariants — bumping any is a v0.2

1. **Host is the single source of truth.** Guests cannot influence what `current()` returns — the runtime binds ambient state before invoking the guest export, and clears it after. The `context` record has no mutation surface; there is no `set(...)` symmetrically to `current()`. Adding one is a v0.2 shape decision that would require re-arguing the trust model.
2. **Per-call stability.** Within one guest export call, repeated `current()` invocations MUST return the same `context` values. A guest that calls `current()` twice and gets different `invocation-id`s cannot construct correlatable audit records; this promise is what makes emitting-N-events-per-call-that-all-carry-the-same-id honest.
3. **Field semantics closed at v0.1:**
   - `producer` — the calling component's identity as the host knows it (typically component-id + version). Non-empty when a component identity is bound; empty on boot-path calls before that binding.
   - `invocation-id` — per-call correlation. Format is a runtime choice, opaque to the guest. Non-empty for host-serviced calls made after ambient state is set; empty is a diagnostic signal.
   - `capability-id` — `some(<text>)` iff the invocation was reached through a scoped ADR-0011 grant; `none` otherwise. Fabricating a value here (e.g. `some("")` when there is no grant) is a contract violation.
4. **No parent-invocation / trace-context propagation.** `invocation-id` is one hop. Tracing is a separate concern that lives on its own WIT (`wasmos:host/tracing` or upstream `wasi:observe` when it stabilizes). This interface stays small; a v0.2 that adds parent linkage is a shape decision, not a compatible addition.
5. **No sub-fields on `producer`.** Component id vs. version vs. instance are flattened to one string. A v0.2 that splits them into a record is source-breaking for consumers (the wit-bindgen-emitted Rust field type changes), so it is version-major even under the same package version.

### Fallback shape at the provider

`wasmos-audit-provider` treats an empty `context.invocation-id` as "host has not bound ambient state yet" and mints a fresh v4 UUID via `wasi:random/random` in that arm. Rationale: sealing an empty text `invocation-id` is legal-but-diagnostic-inferior per ADR-0016; a fresh non-attested id is at least unique for verifiers keying off id-uniqueness. When the host reliably binds context, the fallback arm falls dead and every record carries a real attested id.

An empty `producer` is passed through as-is — there is no honest way to synthesize a producer identity without host attestation, and stamping a fake one would break the trust story. Verifiers seeing `producer = ""` know the record predates identity binding.

### What this ADR does NOT decide

- **Runtime host-side impl** satisfying `invocation-context.current()` on a wasmtime host. That's a Rust-side wiring commit — capture ambient state per invocation in a `wasmtime::Store`-scoped table or `task_local!`, expose it through the `Linker` — separate from the WIT contract this ADR pins. Follow-up crate: `wasmos-runtime` gains the host binding when the wasm-guest audit path is actually instantiated in production.
- ~~**`stream-id` semantics for wasm-guest audit.**~~ **Resolved** post-ADR: shipped as sibling `wasmos:host/audit-scope@0.1.0` (`wit/deps/wasmos-host/audit-scope.wit`) exposing `current-stream-id() -> string`. Additive per §Alternatives — growing this ADR's `context` record would source-break existing consumers on the same package version. Provider now reads `current-stream-id()` and falls back to `"default:audit:wasm-guest"` on empty (same diagnostic-fallback shape as an empty `invocation-id`).
- **Other consumers.** Tracing, metrics, rate-limiting could all read `current()`. Their interface adoption is per-crate and does not require this ADR to grow.

## Alternatives considered

- **Put `producer` on the exported audit interface** as an argument to `append(producer, event)`. Rejected: it's a per-invocation constant from the host's perspective, not per-event; the guest doesn't have it; passing it through a guest-visible arg re-opens the "guest forges producer" trust hole ADR-0016 §Trust model explicitly closes.
- **Per-instance data on the wasm-guest instantiation.** Would work for `producer` (bind once at instantiation, read back forever) but not for `invocation-id` or `capability-id`, which are per-call. Would force two mechanisms for one problem.
- **Reuse the native `AuditContext` thread-local via a host-side WIT bridge.** Adds a bridge component with no independent value; the WIT interface here IS the bridge. Rejected as pointless indirection.
- **Bake context into every WIT interface a guest imports.** i.e. every host interface takes a `context` first argument. Rejected: viral, breaks unrelated interfaces, and misses the shape of "some guests never care about identity" (a KV read doesn't need it).

## Consequences

- **Immediate:** `wasmos-audit-provider`'s v0.1 placeholders for `producer` + `invocation-id` + `capability-id` are removed. Records sealed via the wasm-guest audit path now carry runtime-attested values when the runtime host-side impl lands (follow-up).
- **Wire compatibility:** existing sealed records (from before the runtime binding lands) continue to decode under the same `wasmos-audit-cbor-v1` tag. The envelope shape does not change; only which values populate the fields.
- **Runtime obligation:** any host-side impl satisfying this interface MUST bind ambient state before invoking a guest instance's export and MUST clear it after. Failing to clear leaks the previous call's identity into the next call — a strictly-worse-than-empty state that the fallback-mint arm cannot detect. Runtime tests need to cover the clear-on-return path. The wasmtime host-side impl lives in `wasmos-runtime/src/host_invocation.rs` — `HostState::invocation_scope: Option<InvocationScope>` is the ambient state, and `InvocationScopeGuard::install(state, scope)` is the RAII helper that binds on construction and clears on `Drop` (including the panic-unwind path — the module's `guard_clears_scope_on_panic_unwind` test exercises this). The linker registration is wired into `add_all_to_linker` via `caps::host_invocation`, so any composed wasm-guest importing either sibling interface resolves cleanly; the bind-site fires the moment a runtime consumer wraps a guest call with the guard (parked-but-ready — `wasmos-audit-provider`'s composition landing site lands separately).

  **Runtime call-site helpers** (`host_invocation.rs`, alongside the guard): `mint_invocation_scope(producer, tenant, capability_id) -> InvocationScope` assembles a scope from the canonical per-invocation inputs — mints a fresh UUIDv7 for `invocation-id` (sortable / time-ordered, matches Chronos's execution-id vocabulary) and computes `stream-id` via `audit_boot::stream_id(tenant, producer)` so the wasm-guest audit path lands in the same `{tenant}:audit:{component-id}` stream as the native `SecureLogSink` path. `invoke_with_scope(&mut store, scope, async |s| ...) -> Result<T, E>` is the panic-safe async wrapper the embedder call-site is expected to use around `TypedFunc::call_async(&mut store, ...)`: the guest future itself needs `&mut Store<HostState>`, which conflicts with the guard's held `&mut HostState`, so the wrapper switches to the manual `bind_invocation_scope` / `clear_invocation_scope` pair with the inner future wrapped in `AssertUnwindSafe(...).catch_unwind()` (via `futures::FutureExt`) — a wasm-guest panic still runs the clear step before re-raising via `std::panic::resume_unwind`. The module's `invoke_with_scope_{binds_then_clears_on_ok, clears_on_err, clears_on_panic}` tests exercise all three arms. No production wasm-guest export invocation site on `Store<HostState>` exists in `wasmos-runtime` itself today (the crate is a library — the embedder or a test constructs the outer store and calls exports on it); the two `call_async` sites in `src/lib.rs` (`HostWasmFunc::call` / `HostComponentFunc::call`) invoke *nested* funcs on `Store<GuestStoreState>` and are outside this interface's scope. The helpers ship the wrapping shape ready to be called from one line at the eventual embedder site. Follow-ups: (1) thread the ADR-0011 grant id back to the call site so `capability_id` can be populated when the invocation was authorized via a scoped grant (currently `None`); (2) capture `AuditWiring::tenant` on `HostState` at boot so the call site does not have to plumb `tenant` through separately from the audit sink.
- **v0.2 direction:** two open items likely land together — `stream-id` for wasm-guests and a `parent-invocation-id` field for trace-context propagation. Both are additive to the record shape today; both are a v0.2 tag bump because wit-bindgen's emitted Rust struct would grow a field.

## Rollout

Single step for the WIT + provider swap:

1. `wit/deps/wasmos-host/invocation-context.wit` lands with this ADR.
2. `crates/wasmos-audit-provider/wit/{world.wit, deps/wasmos-host/}` updated in the same commit (the isolated-workspace crate vendors its own WIT dep copy).
3. `crates/wasmos-audit-provider/src/lib.rs` swaps the placeholder consts for the imported `current()` call.
4. Golden-hex tests + wasm32 `cargo check` verify no drift.

Verification: `cargo test --manifest-path crates/wasmos-audit-provider/Cargo.toml` passes (6 tests); `cargo check --manifest-path crates/wasmos-audit-provider/Cargo.toml --target wasm32-wasip2` passes; `cargo check -p wasmos-audit -p wasmos-chronos -p wasmos-capability-authority --lib` unaffected.

Follow-up (landed separately): runtime host-side impl in `wasmos-runtime` binding ambient state per invocation and exposing it via a wasmtime `Linker` entry for `wasmos:host/invocation-context` — see `src/host_invocation.rs` and the §Runtime obligation entry above. Call-site helpers (`mint_invocation_scope` + `invoke_with_scope`) landed on `s7/invocation-guard-callsite` alongside `host_invocation.rs`; the wire-up at the eventual embedder invocation site is one line calling `invoke_with_scope(&mut store, mint_invocation_scope(...), async |s| export.call_async(s, args).await).await`.
