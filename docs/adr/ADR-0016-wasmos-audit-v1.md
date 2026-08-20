# ADR 0016 — `wasmos:audit@0.1.0` — WIT stabilization for guest-facing audit submission

- **Status:** Accepted (single-step rollout landed; graduation follow-ups closed via ADR-0020)
- **Date:** 2026-08-02
- **Supersedes:** — (graduation of a draft, not a redesign)
- **Superseded by:** —
- **Related docs (this repo):**
  `wit/deps/wasmos-audit/audit.wit` (the interface this ADR pins as v1),
  `wit/deps/secure-log/log.wit` (upstream substrate the audit provider composes over),
  `wit/drafts/wasmos-secure-log/control.wit` (admin-plane sibling, still draft),
  `docs/adr/ADR-0011-capability-authority-procedures.md` (§Consequences flags the authority's own audit-sink gap this interface will eventually close),
  `docs/adr/ADR-0015-chronos-scheduler.md` (Chronos §Consequences commits to emitting `wasmos:audit` events for job create/update/delete/revocation-triggered-blocking),
  `docs/design/chronos-addendum.md` (Chronos-owned audit responsibility until the authority closes its audit-sink gap)
- **Related memory:** —

## Context

Two named consumers — `wasmos-chronos` (ADR-0015) and `wasmos-capability-authority` (ADR-0011 §Consequences) — commit in prose to emit *evidentiary* events (job created/updated/deleted, grant granted/revoked, revocation-triggered-blocking) but neither actually wires anything today. The blocker is not implementation appetite; it is the target interface. `wit/drafts/wasmos-audit/audit.wit` has carried a fully-formed 219-line draft since Phase 1 — event schema, encoding contract, provider/guest world split — but its position under `wit/drafts/` means no crate can safely bind against it: a WIT living in `drafts/` is by convention re-negotiable, and taking an unstable dep would force every consumer to churn on every rev.

The upstream substrate the provider composes over — `secure-log:log@0.1.0` (`append`, `read`, `encoder`, `checkpoint`) — is a full working implementation at `~/git/secure-log/` with keystore, sqlite store, remote transport, and a wasm-component wrapper. It is not vendored into wasmos yet.

The stabilization decision is separable from the provider-implementation decision. The provider component (Phase 2 in the wasm32-track discussion), the runtime tenant/stream binding (Phase 3), and the two integrations (Phases 4-5) all need the WIT to be stable *first*. Waiting for all of them before graduating the WIT couples five workstreams that could otherwise proceed independently.

## Decision

Graduate `wit/drafts/wasmos-audit/audit.wit` to `wit/deps/wasmos-audit/audit.wit` unchanged. Vendor the upstream substrate as `wit/deps/secure-log/log.wit`, copied verbatim from `~/git/secure-log/wit/log.wit`. Pin the following as `wasmos:audit@0.1.0` — a schema bump requires a fresh package major AND a fresh CBOR payload-encoding tag.

### Interface pinned

```wit
package wasmos:audit@0.1.0;

interface types {
    enum outcome { success, failure, denied }
    record field { key: string, value: string }
    record event {
        kind:     string,
        action:   string,
        outcome:  outcome,
        subject:  option<string>,
        %resource: option<string>,
        fields:   list<field>,
    }
    type audit-id = list<u8>;
}

interface audit {
    use types.{event, audit-id};
    append: func(event: event) -> audit-id;
}

world provider {
    import secure-log:log/log@0.1.0;
    import secure-log:log/encoder@0.1.0;
    export audit;
}

world guest {
    import audit;
}
```

### Load-bearing invariants — bumping any of these is a v0.2

1. **Event schema is closed.** The six fields (`kind`, `action`, `outcome`, `subject`, `resource`, `fields`) are the complete guest-supplied surface. Adding a field is a v0.2. `fields: list<field>` is the extension point for guest-supplied structured context; new well-known keys land there without a schema bump.
2. **Outcome vocabulary is closed.** Three cases — `success` / `failure` / `denied` — with the deliberate distinction that `denied` means "policy said no" and `failure` means "the system tried and something broke". Overloading `denied` for generic failure is a semantic regression, not a convenience.
3. **`field.value` is a string in v0.1.** Rich value types are deferred; encode complex values as JSON on the guest side. Adding a `variant field-value` is a v0.2 shape decision, and mirrors the same v0.1 stance in `wasmos:log/logger`.
4. **Fail-closed trap semantics.** `append` returns `audit-id` unconditionally — no `result<>`. A backend failure MUST trap the invoking instance, not return a swallowable error. This is load-bearing evidentiary posture: a component whose audit backend is down MUST NOT continue as if the event were recorded. Operations pain from this posture (a wedged audit backend takes emitting components down with it) is the price of the guarantee; the mitigation is provider-side redundancy, not silent degradation.
5. **Runtime-attested context.** `producer` (component id + version), `invocation-id`, `capability-id`, and `stream-id` are stamped by the runtime's provider implementation, not the guest. The WIT surface deliberately does not carry them — a guest that could pass them could forge them.
6. **CBOR payload-encoding tag is `wasmos-audit-cbor-v1`.** The `secure-log:log/log.append` call records this tag alongside the entry. Verifiers dispatch decoding on the tag; a v0.2 schema bump MUST use `wasmos-audit-cbor-v2` — existing records remain decodable under their original tag. The `event.outcome` variant encodes as its lowercase kebab-case name (`"success"` / `"failure"` / `"denied"`); enums serialize as strings, not integers, so semantic drift is a version bump, not a silent re-ordering.
7. **Canonical encoding rules.** RFC 8949 §4.2 core deterministic encoding. Integers shortest form; map keys sorted lexicographically by encoded byte order; no indefinite-length items; no floating-point NaN payloads. Non-canonical bytes with the same logical content are a chain-integrity hazard — the entry-hash is over the bytes, and re-encoding must be a no-op.
8. **Payload envelope is closed at v1.**

    ```
    { "event":         <event as CBOR map>,
      "invocation-id": <text, runtime-injected>,
      "capability-id": <text, runtime-injected, present iff scoped grant>,
      "schema":        1 }
    ```

    Adding an envelope field is a v0.2. `capability-id` is present iff the invocation was reached through a scoped grant; runtime chooses.

### Vendored substrate

`wit/deps/secure-log/log.wit` — copied verbatim from `~/git/secure-log/wit/log.wit` on 2026-08-02 (234 lines, package `secure-log:log@0.1.0`, interfaces `encoder` / `log` / `checkpoint`, world `secure-log-host`). Only `log` and `encoder` are transitively referenced by `wasmos:audit` today; `checkpoint` rides along because the WIT parser resolves the whole package. Re-vendoring against a newer upstream file is diff-clean because the wasmos copy has no local modifications beyond the header attribution.

Only `log.wit` is vendored; the sibling `store.wit` in the upstream tree carries `secure-log:store` (transport / storage backend contracts) and is not on the audit dependency path.

### What this ADR does NOT decide

- **Provider component implementation.** The `provider` world declared in the WIT is a shape, not a build. `crates/wasmos-audit` (Phase 2) implements it; deferred to a follow-up ADR when the CBOR canonicalization + tenant binding decisions are on the table.
- **`AuditSink` native trait.** Chronos runs in-process today (not as a wasm-guest), so the natural in-runtime consumer of audit doesn't go through the WIT surface at all — it wants a native trait. That trait's shape is a Phase 2 decision, not a WIT decision.
- **Tenant / stream binding.** How component identity maps to `secure-log:log`'s `stream-id`, and how the runtime injects the mapping into `append`, is a Phase 3 decision. The WIT already says "runtime supplies invocation context" and lists the fields; the *policy* is orthogonal.
- **Which components emit audit in v1.** Chronos and capability-authority are the two named consumers per ADR-0011 / ADR-0015. component-manager, sql-service, and others may follow — each is its own integration decision, tracked per-crate.
- ~~**`wit/drafts/wasmos-secure-log/control.wit` graduation.**~~ **Resolved** post-ADR by ADR-0020: `crates/wasmosctl/` (the `wasmosctl audit ...` CLI) landed as the first committed consumer, and the WIT moved from `wit/drafts/wasmos-secure-log/control.wit` to `wit/deps/wasmos-secure-log/control.wit`. The provider component (`wasmos-secure-log-admin.wasm`) is now the outstanding deferred item; the CLI errors cleanly (exit code 2 with an ADR-0020 pointer) when `--provider` is unset or the file is unreadable, and the direct-SQL fallback in `docs/design/wasmos-audit-ops.md` §6b covers the read path until the provider lands.

## Alternatives considered

- **Stay in drafts until a full end-to-end audit event is flowing.** Rejected: couples the WIT graduation to five downstream workstreams (provider, tenant binding, Chronos integration, cap-authority integration, ops tooling). Any of them can slip; the WIT ships regardless. Draft-status is a signal, not a hedge — the schema is already reviewed and load-bearing.
- **Ship v0.1 with a fallible `append: func(event: event) -> result<audit-id, audit-error>`.** Rejected: the load-bearing invariant of evidentiary logging is that a failed audit is a failed invocation. A `result<>` surface invites guests to `.unwrap_or_default()` past a chain break — the whole point of the substrate defeated. Provider-side redundancy handles the operational pain.
- **Ship v0.1 with a richer `variant field-value { string, integer, bool, list, ... }`.** Rejected: no consumer needs it today. `wasmos:log/logger` made the same call and has held for two slices without pain. A v0.2 that adds the variant is a smaller decision when there's real usage than a v0.1 that guesses the shape.
- **Vendor the whole `~/git/secure-log/wit/` tree, not just `log.wit`.** Rejected: `store.wit`'s `secure-log:store` package is on the provider-implementation dependency path (how the provider persists chained bytes), not the audit-consumer dependency path (how a guest submits events). Vendoring it here would either mislead readers about the audit surface or force the provider crate to re-vendor when it lands anyway.

## Consequences

- Chronos and capability-authority can add `import wasmos:audit/audit` to their downstream worlds (S3 of ADR-0015's rollout, equivalent slice for cap-authority) without the WIT churning underneath. The prose commitments in ADR-0015 §Consequences and ADR-0011 §Consequences become buildable.
- `crates/wasmos-audit` (Phase 2) can start on a fixed target — the `provider` world's imports and exports are pinned. Same for the `AuditSink` native trait: it mirrors the WIT `append` shape one-to-one, and can be authored against `wasmos:audit@0.1.0` today.
- **Wire compatibility is v0.x.** Consumers that ship audit events under `wasmos-audit-cbor-v1` and later upgrade to v0.2 must retain a v1 decoder — sealed entries never re-encode. This is not novel; the tag scheme was designed for it.
- **Draft graveyard responsibility.** `wit/drafts/wasmos-audit/` is removed by this ADR (git mv). If a v0.2 draft phase is needed later, land it back under `wit/drafts/` as `audit-v2.wit` or under a fresh directory — never overwrite the stable file.
- **No behavior change today.** No crate binds against `wasmos:audit` yet, so this graduation is pure documentation + WIT-tree reshaping. The next commit series is Phase 2 (provider) and Phases 4-5 (integrations); each shows its own effect.

## Rollout

Single step:

1. `git mv wit/drafts/wasmos-audit/audit.wit wit/deps/wasmos-audit/audit.wit`.
2. Vendor `~/git/secure-log/wit/log.wit` → `wit/deps/secure-log/log.wit` with the vendored-from header.
3. Land this ADR.

Verification: `wit-deps update` (or the workspace's equivalent) succeeds against the new dep tree; no crate under `crates/` currently binds against `wasmos:audit` so `cargo check --workspace` shape is unaffected.
