# ADR 0020 — `wasmos:secure-log@0.1.0` — WIT stabilization for the audit administrative control plane

- **Status:** Accepted (rollout landed; provider component shape-baseline landed as follow-up)
- **Date:** 2026-08-03
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `wit/deps/wasmos-secure-log/control.wit` (the interface this ADR pins as v1; graduated from `wit/drafts/` by this ADR),
  `wit/deps/secure-log/log.wit` (upstream substrate whose `encoder` / `log` records `control` references via `use`; vendored per ADR-0016),
  `docs/adr/ADR-0016-wasmos-audit-v1.md` (§"What this ADR does NOT decide" defers this graduation pending a consumer; that condition is now met),
  `docs/adr/ADR-0018-wasmos-host-invocation-context.md` (sibling WIT-stabilization ADR — same shape),
  `crates/wasmosctl/` (the reference consumer landed alongside this ADR — CLI wrapping `wasmtime::component::bindgen!` against `admin-client`),
  `crates/wasmos-chronos-admin-client/` (in-workspace precedent for host-side bindgen against a wasmos control-plane WIT world),
  `docs/design/wasmos-audit-ops.md` (§6 rewritten alongside this ADR to prefer `wasmosctl audit read` over direct SQL),
  `docs/design/enforce-migration.md` (§4 Step 2 updated to point at `wasmosctl audit` for the sealed-audit view)
- **Related memory:** —

## Context

ADR-0016 pinned the guest-facing audit submission surface
(`wasmos:audit@0.1.0`) and left the administrative control-plane surface — the
"read-and-administer" half of the substrate — in `wit/drafts/`. That
deferral was explicit and reasoned: the interface (`wasmos:secure-log@0.1.0`,
243 lines: stream lifecycle, evidentiary read, integrity verification,
checkpoint signing) had been reviewed, but no committed consumer would bind
against it, and a WIT-in-drafts is by convention re-negotiable.

The named consumer in the interface's own docstring is
`wasmosctl audit ...`. Building that CLI is what this ADR-and-companion-crate
landing does: `crates/wasmosctl/` is a native binary + rlib that wraps
`wasmtime::component::bindgen!` against a vendored copy of the interface,
projects the WIT's `control-error` variant into a typed Rust enum
(`AuditError::{NotAuthorized, NotFound, IntegrityViolation, Backend,
Invalid}`), and exposes nine subcommands (`list-streams`, `head`, `tail`,
`read`, `verify`, `close-segment`, `list-segments`, `create-stream`,
`deprecate-stream`, plus two signature-verification subcommands
`verify-segment-signature` / `verify-checkpoint-chain`) that map one-to-one to
the WIT operations. The consumer shape is now fixed and reviewed;
graduating the WIT lets the CLI stop vendoring against a draft path.

The stabilization decision is again separable from the provider-implementation
decision (see ADR-0016's parallel note). The
`wasmos-secure-log-admin` provider component that satisfies
`world admin-provider` does not yet exist — the CLI loads it via
`--provider <path.wasm>` and surfaces a clean `AuditError::ProviderMissing`
with a pointer to this ADR when the flag is unset or the file is
unreadable. The provider component is a separate follow-up; graduating the
WIT now lets that component ship against a fixed target.

## Decision

Graduate `wit/drafts/wasmos-secure-log/control.wit` to
`wit/deps/wasmos-secure-log/control.wit` unchanged. Pin the following as
`wasmos:secure-log@0.1.0` — a schema bump requires a fresh package major.

### Interface pinned

```wit
package wasmos:secure-log@0.1.0;

interface types {
    type tenant-id = string;
    record stream-id { tenant: tenant-id, name: string }
    enum tier { public, protected, highly-restricted }
    record stream-policy {
        %stream: stream-id,
        tier: tier,
        description: option<string>,
    }
    variant control-error {
        not-authorized(string),
        not-found(string),
        integrity-violation(string),
        backend(string),
        invalid(string),
    }
}

interface control {
    use types.{tenant-id, stream-id, tier, stream-policy, control-error};
    use secure-log:log/encoder@0.1.0.{severity, entry-fields};
    use secure-log:log/log@0.1.0.{segment-info, inclusion-proof};

    // Lifecycle: open (once, before anything else).
    open: func(config: string) -> result<_, control-error>;

    // Stream administration.
    create-stream:      func(policy: stream-policy)                    -> result<_, control-error>;
    list-streams:       func(tenant: option<tenant-id>)                -> result<list<stream-id>, control-error>;
    deprecate-stream:   func(%stream: stream-id)                       -> result<_, control-error>;

    // Evidentiary read.
    read-entry:         func(seqno: u64)                               -> result<entry-fields, control-error>;
    read-range:         func(%stream: stream-id, from: u64, to: u64)   -> result<list<entry-fields>, control-error>;
    stream-head:        func(%stream: stream-id)                       -> result<option<u64>, control-error>;

    // Segments.
    close-segment:      func(%stream: stream-id)                       -> result<segment-info, control-error>;
    list-segments:      func(%stream: stream-id)                       -> result<list<segment-info>, control-error>;
    read-segment:       func(segment-id: u64)                          -> result<segment-info, control-error>;

    // Integrity verification.
    verify-chain:       func(%stream: stream-id, from: u64, to: u64)   -> result<_, control-error>;
    build-inclusion-proof: func(seqno: u64)                            -> result<inclusion-proof, control-error>;
    verify-inclusion-proof: func(proof: inclusion-proof, root: list<u8>) -> result<_, control-error>;

    // Checkpoint signing (Phase 3).
    sign-segment:               func(identity: string, segment-id: u64) -> result<tuple<list<u8>, list<u8>>, control-error>;
    verify-segment-signature:   func(segment-id: u64)                   -> result<list<u8>, control-error>;
    verify-checkpoint-chain:    func(%stream: stream-id)                -> result<u32, control-error>;
}

world admin-provider {
    import secure-log:log/log@0.1.0;
    import secure-log:log/encoder@0.1.0;
    import secure-log:log/checkpoint@0.1.0;
    export types;
    export control;
}

world admin-client {
    import types;
    import control;
}
```

### Load-bearing invariants — bumping any of these is a v0.2

1. **`append` is deliberately absent.** The audit-writing path lives in
   `wasmos:audit@0.1.0` (ADR-0016) and is enforced by the runtime; only the
   `wasmos-audit-provider` component can seal records. Adding an admin-side
   `append` would break the property that makes the log evidentiary — a
   capability holder could forge records under a stream's identity without
   going through the provider's runtime-attested envelope. This asymmetry is
   the WHOLE POINT of the two-package split (`wasmos:audit` for writes,
   `wasmos:secure-log` for reads / administration).
2. **`stream-id` is a tenant-scoped record, not a raw string.** Callers
   never construct a raw `secure-log:log` stream-id; the provider rewrites
   `stream-id { tenant, name }` to the underlying `secure-log:log` stream-id
   at call time (typically `"{tenant}:{name}"`, but the exact scheme is a
   runtime concern and not part of this contract). Flattening to a bare
   string would re-open the cross-tenant scoping hole this shape closes at
   the type system.
3. **`control-error` is a structured variant, not a bare string.**
   `secure-log:log` returns `string` diagnostics; the wasmos surface upgrades
   to a variant (`not-authorized` / `not-found` / `integrity-violation` /
   `backend` / `invalid`) so operator tooling can branch on kind without
   string-matching. `integrity-violation` is a first-class case
   deliberately — it is evidence of tampering or bit-rot and MUST NOT be
   swallowed by callers. The `wasmosctl audit` CLI's `main()` maps it to
   distinct exit code 3 so batch scripts can branch on "chain broke" vs
   generic operator error.
4. **`tier` is an enum, not a string.** Mirrors secure-log's tier vocabulary
   (`"public"` / `"protected"` / `"highly-restricted"`) but as an enum so a
   mistyped tier fails at the boundary rather than in storage. Phase 5 AEAD
   derivation dispatches on the enum discriminant; a string-typed tier
   would silently drift into "no AEAD derived" on a misspelling.
5. **Read-only from the *caller's* perspective; mutations are policy-gated
   at the *runtime*.** `create-stream` / `deprecate-stream` / `close-segment`
   / `sign-segment` are all administrative writes, but the ABI shape does
   not distinguish them — the WIT holds one `control` interface. Access is
   gated by the capability-authority (ADR-0011) grant that authorised the
   caller to hold this interface at all: application components MUST NOT
   receive it, per the file header. A composed component wiring the
   provider into a caller without that gate is a policy violation, not a
   WIT-shape defect.
6. **`open(config)` is a required first call.** Forwarded verbatim to
   `secure-log:log/log.open`. Every subsequent operation assumes the store
   is open; a caller that forgets errors as `backend`. The CLI dispatches
   `open` implicitly from the ambient `--store-config` flag so operators
   never construct the ordering by hand.
7. **World split (`admin-provider` vs `admin-client`) mirrors the ADR-0016
   `provider` vs `guest` split.** The provider world is the only shape that
   legitimately imports the raw `secure-log:log` primitive; the client
   world is import-only, with no visibility into the substrate. Callers
   binding against `admin-client` get the control surface and nothing else
   — no `secure-log:log/log.append`, no way to reach past the provider's
   policy layer. Flattening the two worlds into one would break the
   "downstream callers cannot forge under the provider's identity"
   guarantee.

### Vendored substrate

None new. This ADR consumes the `secure-log:log@0.1.0` package already
vendored at `wit/deps/secure-log/log.wit` (ADR-0016 §Vendored substrate).
The `checkpoint` interface (previously not on the audit dependency path) is
now transitively pulled in via the `admin-provider` world's third
`import secure-log:log/checkpoint@0.1.0` line — the vendored `log.wit`
already carries it (the WIT parser resolves the whole package), so no
additional vendoring is required.

The vendored `log.wit` now returns `result<T, log-error>` on every
`log`/`encoder`/`checkpoint` function (upstream landed the structured
variant to replace the prior bare-string diagnostics). The
`wasmos-secure-log-admin` provider bridge maps `log-error` variants to
`control-error` arms directly — no substring matching. The mapping
(each `log-error` arm → the `control-error` arm it lands in):

- `entry-not-found`, `stream-not-found`, `segment-not-found`,
  `empty-segment` → `control-error::not-found(msg)`
- `chain-broken`, `inclusion-mismatch` →
  `control-error::integrity-violation(msg)` — MUST NOT be swallowed
- `invalid` → `control-error::invalid(msg)`
- `storage`, `encoding`, `not-implemented`, `segment-already-closed`
  → `control-error::backend(msg)`
- `control-error::not-authorized` has no `log-error` source — that
  arm is populated by the provider's own capability check before it
  ever reaches the substrate.

The mapping is materialized in
`crates/wasmosctl/src/native_backend.rs::lift_secure_log_error` — the
CLI's native backend uses it directly (rescue path, no composed
provider), and the eventual composed `wasmos-secure-log-admin.wasm`
provider will apply the same 11-arm → 4-arm shape at the WIT
boundary. Kept in one Rust file so the mapping has a single
authoritative home rather than being scattered across the two
consumers.

### What this ADR does NOT decide

- **Provider component implementation.** `world admin-provider` is a shape,
  not a build. **Shape baseline landed** at
  `crates/wasmos-secure-log-admin/` (this landing) — a wasm32-wasip2 cdylib
  that composes `secure-log:log/{log, encoder, checkpoint}` underneath and
  exposes `wasmos:secure-log/{types, control}` on top. **Policy layer
  landed at ADR-0021** — the provider now imports
  `wasmos:host/{invocation-context, capability-authority}` and prefaces
  every control-op with a `require(cap, constraints)?` gate against the
  runtime's `CapabilityAuthority::check` path (ADR-0011).
  `control-error::not-authorized` — dead in the shape-baseline landing —
  now fires for any grant that does not cover the requested op. The
  composed-wasm path is now BOTH a supply-chain boundary AND a
  policy-enforcement boundary; the native backend
  (`crates/wasmosctl/src/native_backend.rs`) is neither and stays that
  way (rescue-tool posture). See `crates/wasmos-secure-log-admin/src/lib.rs`
  crate rustdoc for the extended trust posture, ADR-0021 for the WIT
  interface pinned, and `tests/e2e-wasmosctl-composed/` for the e2e
  smoke that drives the composed provider through
  `wasmosctl::AuditClient` (the smoke `#[ignore]`s until the runtime
  landing supplies host-side impls of the two new imports).
  `wasmosctl audit ...` still defaults to the native backend today; passing
  `--provider <path.wasm>` opts into the composed-wasm path against a `wac
  plug`-composed graph of this crate + a real `secure-log:log` runtime
  component (recipe in `crates/wasmos-secure-log-admin/README.md`). Passing
  a path that cannot be loaded surfaces a clean
  `AuditError::ProviderMissing` error with an ADR-0020 pointer.
- **AEAD-encrypted read path.** `secure-log:log` supports
  `append_encrypted` under a master KEK; the wasmos control surface does
  not expose a `read-entry-decrypted` symmetric op in v0.1. Adding one is a
  v0.2 shape decision that requires the keystore-integration story to be
  on the table first (which key policy, which caller identity gates
  decryption).
- **Rotation policy.** `close-segment` gives operators the primitive for
  external rotation tooling (`docs/design/wasmos-audit-ops.md` §5), but the
  ADR does not commit to an automatic-rotation policy or an
  `enable-auto-rotation` op. That is a v0.2 decision once real workloads
  produce enough audit volume to make the policy shape obvious.
- **Cross-tenant enumeration.** `list-streams(tenant: none)` returns all
  streams the caller's grant covers. What "covers" means is a runtime
  policy on the caller's capability, not a WIT-level decision — a caller
  with a single-tenant grant sees only its own; a caller with a multi-tenant
  grant sees the union.
- **Consumers beyond `wasmosctl`.** Audit-review components (a wasm-guest
  that presents a projection of sealed records over a wasmos SQL surface)
  are a natural second consumer; that landing is per-crate and does not
  require this ADR to grow. Any such consumer targets `world admin-client`
  the same way `wasmosctl` does.

## Alternatives considered

- **Hoist the interface into a separate `wasmos:audit-admin` package.**
  Rejected: the substrate is `secure-log`, and the wasmos-native layering
  over it (tenant-scoped stream-id, structured error, tier enum) is the
  same layering `wasmos:audit` applies to the write path. Splitting
  `read+admin` into its own package name would fragment the "wasmos over
  secure-log" story into two package versions that would need to bump
  together anyway. Keeping both surfaces under `wasmos:secure-log` at
  `@0.1.0` is the honest package boundary.
- **Expose `control` to guests as well as operator tooling.** Rejected —
  and load-bearing. Application components MUST NOT hold this capability
  per the file header (`Who does NOT hold this capability: application
  components — they get wasmos:audit (write-only, schema-constrained) and
  nothing else`). A guest with `read-entry` can enumerate the sealed
  history of every subsystem in its tenant; a guest with `close-segment`
  can force Merkle-sealing timing that a coordinated adversary could use
  to influence which entries land in which segment. The capability stays
  operator-only.
- **Reuse `secure-log:log` directly from `wasmosctl` instead of layering.**
  Rejected: strips the tenant scoping, the structured error, the tier
  enum, and forces every caller to reinvent the tenant → stream-id
  rewrite. The whole point of the wasmos layer is that operator tooling
  should not have to know the substrate's stream-id format; a v0.2 that
  changes the format (e.g. adds a delivery-tier suffix) would break every
  caller that reached the substrate directly.
- **Add `append` as an admin-side "write with attribution" op.** Rejected
  as breaking the evidentiary posture — see §Load-bearing invariants #1.
  Operators who need to inject synthetic records (e.g. migration replay)
  do so via a rescue binary that goes through the audit-writing path with
  `producer` set to a marker string, not through this interface.
- **Ship v0.1 with `control-error` as `string`.** Rejected: verifiers
  keying off "integrity violation happened" cannot string-match reliably
  across backend implementations. The variant shape is the smallest
  addition that makes the CLI's exit-code-3 distinction honest.

## Consequences

- **`wasmosctl audit` becomes buildable + shippable.** The CLI's
  `cargo check` and `cargo test` are green against a fixed WIT target,
  vendored under `crates/wasmosctl/wit/wasmosctl-audit-world/deps/`. The
  two unit tests (`client_type_shape_compiles`,
  `missing_provider_path_errors_cleanly`) exercise the bindgen shape and
  the CLI's provider-missing arm without requiring a real
  `wasmos-secure-log-admin.wasm`.
- **The `wasmos-secure-log-admin` provider component is now buildable
  against a fixed target.** The follow-up landing that ships the provider
  can bind against `wit/deps/wasmos-secure-log/control.wit` without
  worrying that the interface will re-shape under it — same guarantee
  ADR-0016 gave `wasmos-audit-provider` for the write path.
- **The enforce-migration runbook** (`docs/design/enforce-migration.md`)
  §4 Step 2 now has a real tool for reading sealed shadow-denial events —
  `wasmosctl audit tail --tenant=X --stream=audit:wasmos.sql-service`
  produces the same information the direct-SQL recipe returns, with the
  additional benefit that the tool decodes the CBOR envelope and prints
  human-readable fields. The direct-SQL fallback stays documented for the
  window before the provider component ships.
- **The wasmos-audit-ops runbook** (`docs/design/wasmos-audit-ops.md`) §6
  and §9 are updated to prefer `wasmosctl audit read <stream> --seqno=N`
  as the primary read path, with the direct-SQL / secure-log Rust API
  recipes retained as fallbacks. The §9 note about
  "`wit/drafts/wasmos-secure-log/control.wit` graduation" is rewritten to
  point at this ADR.
- **Draft graveyard responsibility.** `wit/drafts/wasmos-secure-log/` is
  removed by this ADR (git mv). The `wit/drafts/` directory is now empty
  and rmdir'd as well; if a v0.2 draft phase is needed later, land it
  back under `wit/drafts/` as `control-v2.wit` or under a fresh directory
  — never overwrite the stable file.
- **No behavior change today for any other crate.** Only `wasmosctl` binds
  against `wasmos:secure-log`, and it is isolated from the workspace walk
  (its own `[workspace]` root; excluded from top-level `cargo build
  --workspace`). Every other crate's compile graph is unchanged.
- **Wire compatibility is v0.x.** A v0.2 schema bump would break every
  vendored `deps/wasmos-secure-log/control.wit` copy in downstream crates
  (`crates/wasmosctl/wit/wasmosctl-audit-world/deps/` today). Callers pin
  the version through the vendoring choice; re-vendoring against a v0.2
  is an explicit editorial act, matching the shape ADR-0018 uses for its
  own vendored deps.

## Rollout

Single step:

1. `git mv wit/drafts/wasmos-secure-log/control.wit
   wit/deps/wasmos-secure-log/control.wit`
   (already done by this ADR's companion commit; `wit/drafts/` removed).
2. `crates/wasmosctl/` lands as an isolated workspace (own `[workspace]`
   block; excluded from top-level `Cargo.toml`'s `members` glob per the
   `exclude` list, same rationale as `wasmos-chronos-admin-client`).
3. Runbook updates: `docs/design/wasmos-audit-ops.md` §6 + §9 rewritten;
   `docs/design/enforce-migration.md` §4 Step 2 updated.
4. Land this ADR.

Verification:

- `cargo check --manifest-path crates/wasmosctl/Cargo.toml` — green.
- `cargo test  --manifest-path crates/wasmosctl/Cargo.toml` — 2/2 passing.
- `cargo run --manifest-path crates/wasmosctl/Cargo.toml -- audit list-streams`
  without `--provider` returns exit code 1 with a helpful error;
  `--provider /nonexistent.wasm` returns exit code 2 with the ADR-0020
  pointer.
- `cargo check --workspace` (top-level) unchanged — `wasmosctl` is
  excluded from the workspace walk.

Follow-up (landed separately, unblocked by this ADR):

- **`wasmos-secure-log-admin` provider component.** SHAPE BASELINE
  landed at `crates/wasmos-secure-log-admin/` (own commit on the
  `s7/secure-log-admin-provider` branch). Composes
  `secure-log:log/{log, encoder, checkpoint}` underneath, exports
  `wasmos:secure-log/{types, control}` on top; every op is a direct
  pass-through to the substrate (NO policy layer today — see the crate
  rustdoc for the trust posture). The composed `.wasm` is what
  `wasmosctl audit --provider <path.wasm>` loads today; the smoke at
  `tests/e2e-wasmosctl-composed/` drives it through
  `wasmosctl::AuditClient` end-to-end.
- **Policy-layer follow-up (landed at ADR-0021).** The
  `wasmos:host/capability-authority` sibling WIT interface the provider
  imports to gate each control-op. The wrapper world at
  `crates/wasmos-secure-log-admin/wit/world.wit` now imports both
  `wasmos:host/invocation-context@0.1.0` (ADR-0018) and
  `wasmos:host/capability-authority@0.1.0` (ADR-0021); `src/lib.rs`
  prefaces every control-op with a `require(cap, constraints)?`
  helper. Downstream CLI + client callers see no change to the
  `wasmos:secure-log/control` WIT surface — the composed `.wasm`
  gains two host imports the loader linker must satisfy.
- **Audit-review guest component** (optional). A wasm-guest that binds
  against `admin-client` and presents a projection of sealed records as a
  wasmos SQL surface, so `SELECT * FROM "wasmos.audit.streams.*"` becomes
  a first-class SQL view for the operator dashboard. Not required for
  ADR-0020 to be complete; enumerated here as the natural second consumer
  the WIT-stabilization decision unblocks.
