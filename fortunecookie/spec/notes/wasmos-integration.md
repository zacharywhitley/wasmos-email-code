# FC ↔ wasmos integration

**Non-normative note.** This document points at the wasmos-side
substrate contract for FortuneCookie admission integration and
records where the composition with wasmos's native authorization
surface is still open. FC itself is substrate-agnostic — the RFC
family (FC-0001 through FC-0028) describes the artifact + verify
pipeline + delegation model without naming a runtime. But
`runtime/crates/fc-admission-component/` targets wasmos
specifically, and prospective adopters browsing FC's spec
otherwise have no anchor for where that lands.

## What lives on the wasmos side

- **`wasmos:admission/control@0.1.0`** — the WIT contract a guest
  component exports to become an admission controller. Wasmos
  invokes `control.admit(request) -> decision` at workload
  instantiation and applies the returned capability set (subject
  to the three-way intersection wasmos's executor performs, per
  the WIT's Executor obligations §).
- **wasmos ADR-0002** (`docs/adr/0002-fc-admission-integration.md`
  in the wasmos repo) — the substrate contract for using FC as
  the admission-decision engine. Names the trust chain shape
  (wasmos-policy.fc → workload-token.fc via FC-0007 delegation),
  the guest-component shape fc-admission takes, and the
  wasmos-side call site.
- **`wasmos:host/capability-authority@0.1.0`** (wasmos ADR-0021)
  — a separate, native runtime-attested guest-to-host
  `check(capability, constraints) -> decision` surface backed by
  ADR-0011's `CapabilityAuthority` (SQL-managed grant store).
  Unrelated to fc-admission at the wire level but shares the
  same conceptual space; see § below.

## What lives on the FC side

- **`runtime/crates/fc-admission-component/`** — cargo-component
  cdylib that implements `wasmos:admission/control` by running
  the FC verify pipeline against a supplied trust store and
  projecting the verified manifest's FC-0025 `static_grants` into
  `wasmos:admission/decision::allow`.
- **`runtime/crates/fc-admission-wasm/`** — pre-built component
  bytes redistributed as a plain Rust crate so downstream hosts
  don't need to clone FC and run `cargo component build`.
- **FC-0025** (static grant declarations) — load-bearing because
  fc-admission cannot execute `authorize` components from a
  guest context; the verified manifest must carry a static grant
  declaration or admission rejects.
- **FC-0006 / FC-0007** — trust anchor + delegation semantics
  the two-hop chain (`wasmos-policy.fc` → `workload-token.fc`)
  rests on.

## Composition with wasmos ADR-0021 (capability-authority)

fc-admission (this integration) gates workload **instantiation**;
capability-authority (wasmos ADR-0021) gates guest **execution**.
Different layers of the trust stack:

| | fc-admission | wasmos:host/capability-authority |
|---|---|---|
| **When** | At `Store::new` — once per workload | Per operation from a running guest |
| **Direction** | Host asks a controller: "admit this?" | Guest asks host: "may I do X?" |
| **Grant source** | Signed FC envelope (this repo) | ADR-0011 native rows (SQL) |
| **Principal** | Cryptographic chain to trust anchor | Ambient invocation-context |
| **Trust boundary** | Cross-org (signed, transportable) | Within-runtime (native state) |

**FC-admitted workloads today do NOT satisfy native
`capability-authority::check()` calls.** The two authorities
occupy disjoint namespaces — a workload admitted through FC
with capability `wasmos:storage/read` receives `deny` from
`check("wasmos:storage/read", ...)` because nothing stamped a
matching ADR-0011 row for it. Fail-closed and correct for the
current landing; no crate today is both FC-admitted AND imports
the guest capability-authority WIT.

Two composition designs are enumerated in wasmos ADR-0002
§Relationship to ADR-0021 (added alongside this note); neither is
spec-committed and neither should be built until a workload
needs the crossover. The short version:

1. **fc-admission stamps ADR-0011 grants** at admission time.
   Rejected as the default because FC's typed constraint
   intersection collapses under ADR-0011's byte-exact JSON
   equality, revocation lifecycle splits between FC-0013 and
   `wasmos.capabilities.revoke`, and stamped grants launder
   authority via `granted_by = fc-admission`.
2. **capability-authority accepts FC envelopes as a first-class
   grant source.** Coherent but requires restating ADR-0021's
   "runtime-attested" invariant to "host is the single decider
   across configured sources," and the guest WIT's flat
   JSON-string constraint shape still can't express FC's richer
   algebra.

Both designs are speculative until a real deployment forces one.

## Reference

- Substrate contract: wasmos `docs/adr/0002-fc-admission-integration.md`.
- Runtime-attested guest check surface: wasmos
  `docs/adr/0021-wasmos-host-capability-authority.md`.
- FC-side crates: `runtime/crates/fc-admission-component/`,
  `runtime/crates/fc-admission-wasm/`.
- Load-bearing FC RFCs: FC-0002, FC-0006, FC-0007, FC-0025.
