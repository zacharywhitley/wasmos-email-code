# ADR 0021 — `wasmos:host/capability-authority@0.1.0` — runtime-attested grant checks for wasm-guests

- **Status:** Accepted (WIT + provider landed; runtime host-side caps::host_capability_authority still pending)
- **Date:** 2026-08-04
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `wit/deps/wasmos-host/capability-authority.wit` (the interface this ADR pins),
  `docs/adr/ADR-0011-capability-authority-procedures.md` (native authority; §Tenant-constraint convention lands alongside this ADR),
  `docs/adr/ADR-0018-wasmos-host-invocation-context.md` (sibling WIT-stabilization ADR — same shape; the ambient principal `check(...)` runs against comes from this ADR's `current()`),
  `docs/adr/ADR-0020-wasmos-secure-log-control-plane.md` §"What this ADR does NOT decide" — flags the policy layer as ADR-0021 (this ADR lands it),
  `crates/wasmos-capability-authority/src/authority.rs` (native `CapabilityAuthority::check` — the Rust API this WIT surface mirrors; note `Decision::Permit { grant_id: Option<Uuid> }` shape),
  `crates/wasmos-secure-log-admin/src/lib.rs` (first wasm-guest consumer; every operation now prefaces the substrate call with a `require(...)` gate)
- **Related memory:** —

## Context

ADR-0020 shipped `wasmos:secure-log@0.1.0/control` and the shape-baseline provider `wasmos-secure-log-admin` (commit `35d4223`). The provider has **no policy layer** today — every one of the 14 control operations dispatches directly to the imported `secure-log:log/{log, encoder, checkpoint}` substrate. ADR-0020 §"What this ADR does NOT decide" explicitly flagged this and named the follow-up:

> **Policy-layer follow-up (proposed ADR-0021).** The
> `wasmos:host/capability-authority` sibling WIT interface the provider
> would import to gate each control-op. The wrapper world at
> `crates/wasmos-secure-log-admin/wit/world.wit` grows one extra `import`
> line; `src/lib.rs` grows a `check_grant(...)` gate at the front of each
> op; the composed graph stays byte-compatible modulo the new import.

The gap ADR-0020 named is the missing WIT interface for a wasm-guest to consult the capability-authority at all. Native code paths call `CapabilityAuthority::check(&principal, &capability, &constraints) -> Decision` directly (see `crates/wasmos-capability-authority/src/authority.rs` — the Rust API took `Decision::Permit { grant_id: Option<Uuid> }` shape in commit `cc44e5a` alongside the ADR-0018 follow-up so consumers can stamp the matched grant onto downstream audit records). A wasm-guest sits behind the component ABI wall and cannot reach that Rust API; the runtime has to hand it a WIT-imported analog.

Without this ADR, the composed-wasm path (`wasmosctl audit --provider composed.wasm`) is FUNCTIONALLY EQUIVALENT to `wasmosctl`'s native backend — both bypass policy. The composed path today is a supply-chain boundary (the operator's binary loads a `.wasm` sandbox rather than touching the sqlite file directly) but not a policy-enforcement boundary. ADR-0020 called this out and marked the flip as this ADR's landing.

## Decision

Ship `wasmos:host/capability-authority@0.1.0` in the existing `wasmos:host@0.1.0` package (adjacent to `invocation-context`, `audit-scope`, `kv`, `http`, `timers`, `websocket`, `http-streaming`). Interface:

```wit
package wasmos:host@0.1.0;

interface capability-authority {
    variant decision {
        // Grant satisfied the check; grant-id lets the caller
        // attribute the operation to a specific ADR-0011 grant row.
        // Some when a scoped grant matched; none for boot-paradox
        // grants that predate the store (matches ADR-0018 follow-up).
        permit(option<string>),
        // Grant did not satisfy the check. Reason string is
        // operator-diagnostic — MUST NOT be shown to end users
        // (leaks policy shape).
        deny(string),
    }

    record constraint {
        key:   string,
        value: string,   // JSON-encoded
    }

    // Runtime-attested check. Principal + capability come from
    // the ambient invocation context (via
    // wasmos:host/invocation-context, see ADR-0018) — this call
    // takes only the CAPABILITY the guest wants to enforce + any
    // constraint values the guest requires the grant to bind.
    check: func(
        capability:  string,
        constraints: list<constraint>,
    ) -> decision;
}
```

Update `wasmos-secure-log-admin`'s wrapper world `admin-provider-impl` to `import wasmos:host/invocation-context@0.1.0` and `import wasmos:host/capability-authority@0.1.0`, and preface every control-op with a `require(cap, constraints)?` helper that dispatches to `host_ca::check` and short-circuits on `Deny` with `ControlError::NotAuthorized`. The `control-error::not-authorized` arm — never fired by the shape-baseline provider — is now the first-class response for any grant that does not cover the requested op.

### Load-bearing invariants — bumping any is a v0.2

1. **Runtime-attested.** The host is the single source of truth for which grants match. Guests cannot influence the check — the ambient principal is pulled from `wasmos:host/invocation-context.current()` on the host side, not accepted as a `check(...)` argument. A guest that "prefers" a decision is lying to itself; verifiers keying off audit records rely on the runtime having enforced honestly. Adding a `principal` argument to `check` is a v0.2 shape decision that would require re-arguing the trust model — this is the exact hole ADR-0018 closes for identity, and this ADR closes for authorization.
2. **Per-call.** Each `check` reads fresh authority state; a grant revoked between two `check` calls in the same guest export MUST produce a `deny` on the second call. Callers cannot cache a decision across even a single export invocation — cache and you invert the trust model. This matches the native `CapabilityAuthority::check`'s "walk the index every time" semantics.
3. **Deny reason is opaque to end users.** The string on the `deny` arm carries operator-diagnostic detail (which constraint missed, whether every grant was expired vs revoked) but is contract-forbidden from reaching end users — it can leak policy shape (which constraints were checked, which grant almost matched). Consumers surface a generic "not authorized" to end users and route the reason to operator-facing logs only. `wasmos-secure-log-admin` threads it through as `control-error::not-authorized(reason)` — the `control-error` variant's structure is what limits the reason to operator tooling in the first place (guests binding against `admin-client` never see the WIT-level detail).
4. **No `check-many`.** v0.1 is one capability per call. A guest that needs to gate on N capabilities calls `check` N times. Batching is a v0.2 shape decision — the ergonomics of a batched result variant (`list<decision>`? one variant per input?) would take real caller shape to converge, and the two-line iteration on the caller side is not the cost this ADR should optimize for at v0.1.
5. **Constraint values are JSON-encoded strings.** The `constraint` record stays flat with `key: string` + `value: string`; consumers that need typed access parse the value on their side. Every new constraint type WOULD require a WIT bump if modeled as a variant — the JSON-string shape is additively extensible without a package bump. The `value` follows the same shape ADR-0011 stores natively (`Vec<Constraint>` where value is a `serde_json::Value`); the WIT round-trip is `serde_json::to_string(&value)` on the way in and `serde_json::from_str(&value)` on the way out.
6. **No mutation surface.** This interface is READ-ONLY from the guest perspective; grant / revoke / list mutations flow through the `wasmos.capabilities.*` SQL CALL path handled by the runtime, not through wasm-guest imports. Symmetry with ADR-0018: `invocation-context` has `current()` only; `capability-authority` has `check(...)` only. The mutating surface stays inside the runtime.
7. **No `result<decision, error>` wrapper.** A check that cannot be evaluated (poisoned authority mutex, backend failure) surfaces as `deny(reason)` with the reason naming the internal failure. Fail-closed matches ADR-0011's posture: an authority that cannot vouch for a principal MUST NOT permit the operation. Wrapping in `result` would produce a shape where a "system error" is separately observable from a "policy deny" — the two collapse to "not permitted" from the caller's perspective and separating them at the WIT level would let a caller branch on internal-authority-health rather than authorization.

### Tenant-constraint convention (see ADR-0011 §Tenant-constraint convention)

Provider components that operate against tenant-scoped resources (streams, jobs, workflows) derive the target tenant from their operation's input and pass it as a `constraint { key: "tenant", value: json(tenant) }` on the `check` call. If the caller's grant carries a matching `tenant` constraint, the check permits; if it carries a different tenant, or no `tenant` binding at all in combination with a request that supplies one, the check denies. This ADR does not introduce the mechanism — the native `constraints_satisfy` already supports it — it documents the shape so providers that emerge after this ADR use the same key.

`wasmos-secure-log-admin` reads the tenant from each operation's `stream-id.tenant` and passes it through; a grant scoped to `{ tenant: "acme-prod" }` covers every control-op the caller runs against streams in that tenant and nothing else.

### Fallback shape at the provider

`wasmos-secure-log-admin` treats every `Decision::Deny(reason)` uniformly — one `require(...)` helper, one arm, one `ControlError::NotAuthorized(reason)` short-circuit. No provider-side fallback path: the check either permits or denies, and denies are terminal for the operation. The reason string is preserved verbatim into the `NotAuthorized` variant (operator tooling reads it; the CLI's `AuditError::NotAuthorized` maps to a distinct exit code so batch scripts can branch on it).

### What this ADR does NOT decide

- **Runtime host-side impl** satisfying `capability-authority.check()` on a wasmtime host. That's a Rust-side wiring commit — read the ambient `HostState::invocation_scope` (ADR-0018's `InvocationScope`), pull the `CapabilityAuthority` handle out of `HostState`, run `authority.check(&principal, &capability, &constraints)`, translate the resulting `Decision` into the WIT `decision` variant. Follow-up: `wasmos-runtime` gains a linker registration for `wasmos:host/capability-authority` alongside the existing `invocation-context` / `audit-scope` registrations.
- **The wasmosctl bare-Linker path.** `wasmosctl::AuditClient::from_provider_bytes` uses `Linker<()>` with no host impls; the composed `.wasm` this ADR unblocks needs the runtime's linker registration to instantiate. Until that runtime landing arrives, the e2e smoke at `tests/e2e-wasmosctl-composed/` marks itself `#[ignore]` with a note pointing at the composition-side follow-up (see §Rollout).
- **Batching / `check-many` shapes.** v0.2 concern; the two-line iteration on the caller side is not the cost this ADR optimizes for at v0.1.
- **Typed constraint variants.** JSON-encoded strings today; typed comparators / subset / wildcard shapes are Slice-12+ per ADR-0011 §Non-goals and would apply symmetrically to this WIT surface when they land.
- **Composition with FC-admitted workloads.** ADR-0002 (fc-admission integration) gates workload instantiation with FC-verified grants; this ADR gates guest operations against ADR-0011 native grants. The two authorities live in disjoint namespaces — an FC-admitted workload that imports this WIT and calls `check(...)` receives `deny` for every capability it holds in FC-land. That's fail-closed and correct for the current landing (no crate today is both FC-admitted and imports this WIT), but not the final shape. Two composition designs are enumerated in ADR-0002 §Relationship to ADR-0021; neither is spec-committed and neither should be built until a workload needs the crossover.
- **Other consumers.** `chronos-admin`, `sql-service-admin`, `workflow-admin`, and any future provider component can adopt this WIT with the same one-line-import + `require(...)`-helper pattern; those landings are per-crate and do not require this ADR to grow.

## Alternatives considered

- **Guest supplies principal as an argument to `check`.** Rejected — the trust hole ADR-0018 explicitly closes for identity would re-open for authorization. A guest that gets to name whose grants to check can name any principal it wants. The host reads the principal from ambient state; the guest never sees it.
- **Return `bool` instead of `variant decision`.** Rejected — loses the grant-id on permit (which downstream audit consumers need per ADR-0018 §Consumers) AND the operator-diagnostic reason on deny (which is the whole point of the operator-tooling ergonomic story). The bool-shape was tempting for API surface minimalism but the two extra bytes on the wire (variant discriminant + optional-string tag) buy the observability story every operator needs.
- **Model constraints as typed variants in the WIT** (`variant constraint-value { text(string), integer(s64), boolean(bool), … }`). Rejected — every new constraint type = WIT bump. The native `wasmos_capability_authority::grant::Constraint` uses `serde_json::Value` for exactly this reason: constraint shapes emerge from the ADR-0011 grammar over time, and freezing a variant set at v0.1 would make the WIT the bottleneck. JSON-string on the wire lets the native shape grow without a WIT bump.
- **Ship as `wasmos:capability-authority/check` (its own package).** Rejected — the sibling positioning with `invocation-context` and `audit-scope` inside `wasmos:host@0.1.0` is deliberate. All three interfaces answer the same class of question ("what is the runtime's ambient state for this call?") and share the same trust model (host is the single source of truth). Splitting into a fourth top-level package would fragment the story into three near-siblings on `@0.1.0` that would need to bump together anyway.
- **Ship a `check-many` batched signature at v0.1.** Rejected as premature — see §Load-bearing invariants #4. Two providers do not yet gate on multiple caps per operation; when one emerges, the shape decision (batched result variant, opaque handle, streamed) has real callers to shape it.
- **Fold the check into `invocation-context.current()`** as an extra `permitted-capabilities: list<string>` field. Rejected — enumerates the caller's grants at every call whether the guest uses them or not (perf), forces the runtime to materialize the full permitted set on every ambient-state bind (also perf), and does not carry per-check constraint values. `current()` stays identity-only; `check(...)` stays check-only.

## Consequences

- **Immediate — the ADR-0020 policy-layer follow-up lands.** `wasmos-secure-log-admin` now enforces grants at every control-op. The composed-wasm path (`wasmosctl audit --provider composed.wasm`) becomes MEANINGFULLY different from `wasmosctl`'s native backend: native bypasses policy (rescue-tool posture, documented as such in `crates/wasmosctl/src/native_backend.rs`); composed enforces it. Same subcommand surface; different trust posture; both diagnostic strings byte-identical modulo the new `NotAuthorized` variant firing.
- **Wire compatibility:** the composed `.wasm` grows two host imports (`wasmos:host/invocation-context@0.1.0`, `wasmos:host/capability-authority@0.1.0`) that the composition graph needs someone to satisfy. Any downstream loading the composed `.wasm` under a linker with no host-side impls fails at instantiation with an unsatisfied-import diagnostic. This is fail-closed by construction — you cannot accidentally load the policy-layered provider under a bare linker and get the shape-baseline behavior back.
- **Runtime obligation:** any host-side impl satisfying `capability-authority.check()` MUST resolve the ambient principal from `invocation-context.current()` first (so the check runs against the honest caller), then dispatch to the concrete authority (`CapabilityAuthority::check` on native wasmos). Missing either step breaks the trust story — a check that runs against an empty principal will permit nothing (fail-closed on the identity axis); a check that runs without the ambient guard installed will deny everything (fail-closed on the authorization axis). The wasmtime host-side impl lives alongside the ADR-0018 `host_invocation.rs` — a follow-up commit adds `caps::host_capability_authority` to the linker registration wired into `add_all_to_linker`.
- **Follow-up crate readiness.** `wasmos-chronos-admin`, `wasmos-sql-service-admin`, and any future provider component can adopt this WIT with the one-line-import + `require(...)`-helper pattern `wasmos-secure-log-admin` establishes. The shape is documented in the provider crate's rustdoc + README; a new provider copies the shape and ships.
- **v0.2 direction:** three open items are the natural next shape decisions — batching (`check-many`), typed constraint variants when the ADR-0011 grammar admits them, and a `wasmos:host/capability-authority/subscribe` sibling that a guest could watch for grant changes (needed if a long-running guest wants to react to a mid-call revoke rather than gate at every operation).

## Rollout

Single step for the WIT + provider swap:

1. `wit/deps/wasmos-host/capability-authority.wit` lands with this ADR.
2. `crates/wasmos-secure-log-admin/wit/{world.wit, deps/wasmos-host/{invocation-context,capability-authority}.wit}` updated in the same commit (the isolated-workspace crate vendors its own WIT dep copies — same shape `wasmos-audit-provider` uses for its two host imports).
3. `crates/wasmos-secure-log-admin/src/lib.rs` grows a `require(cap, constraints)?` helper and prefaces every control-op with it. The `control-error::not-authorized` arm — dead in the shape-baseline landing — now activates.
4. `docs/adr/ADR-0011-capability-authority-procedures.md` gains a §Tenant-constraint convention documenting the `key: "tenant", value: json(tenant)` shape providers pass through as constraints derived from the operation's target.
5. `docs/design/wasmos-audit-ops.md` §6a is rewritten to describe the meaningful native-vs-composed distinction (native bypasses policy; composed enforces).
6. `docs/adr/ADR-0020-wasmos-secure-log-control-plane.md` §"What this ADR does NOT decide" flips the policy-layer item from "proposed ADR-0021" to "landed at ADR-0021".

Verification:

- `cargo check --manifest-path crates/wasmos-secure-log-admin/Cargo.toml` — green.
- `cargo check --workspace` (top-level) unchanged — `wasmos-secure-log-admin` is excluded from the workspace walk (own `[workspace]` root).
- e2e smoke at `tests/e2e-wasmosctl-composed/host/tests/smoke.rs` — marked `#[ignore]` with a pointer to the composition-side follow-up (the composed `.wasm` now needs host impls of `wasmos:host/{invocation-context, capability-authority}` that the bare `Linker<()>` in `wasmosctl::AuditClient::from_provider_bytes` does not wire; the smoke unignores when the runtime landing supplies them).

Follow-up (landed separately, unblocked by this ADR):

- **Runtime host-side impl in `wasmos-runtime`.** Add `caps::host_capability_authority` alongside the existing `caps::host_invocation` linker registration. The impl reads the ambient principal from `HostState::invocation_scope` (ADR-0018), pulls the `Arc<CapabilityAuthority>` off `HostState`, runs `authority.check(&principal, &capability, &constraints)`, and translates the `Decision` into the WIT `decision` variant. The `Bootstrap::authority()` accessor (ADR-0011 §Consequences) hands the shared handle in at wiring time.
- **`wasmosctl` linker enrichment.** Grow `AuditClient::from_provider_bytes` to accept a runtime-context handle so the linker can wire the new host imports for the composed-provider path. The bare `Linker<()>` posture is what the current smoke skips on.
- **Provider adoption elsewhere.** `wasmos-chronos-admin` and `wasmos-sql-service-admin` (when they emerge) copy the `require(...)` shape from `wasmos-secure-log-admin`. Each new provider is a per-crate landing; this ADR provides the shape template.
