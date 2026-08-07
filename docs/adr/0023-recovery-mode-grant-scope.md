# ADR 0023 — Recovery-mode grant scope + security review

- **Status:** Proposed
- **Date:** 2026-08-07
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/0011-capability-authority-procedures.md` (§Consequences "Recovery-mode grant scope is inspect-only" — this ADR scopes the security review it names),
  `docs/adr/0018-wasmos-host-invocation-context.md` (principal-identity attestation the recovery caller must satisfy),
  `docs/adr/0021-wasmos-host-capability-authority.md` (guest-facing `check` — recovery.grant is deliberately NOT exposed on this surface),
  `docs/adr/0016-wasmos-audit-v1.md` (audit event contract — recovery.grant emits fail-closed events that survive recovery-mode boot),
  `src/bootstrap.rs::recovery_system` (the recovery-mode boot path the primitive plugs into),
  `crates/wasmos-capability-authority/src/authority.rs::sweep_expired` (existing "one-event-per-pass" audit shape recovery.grant follows).

## Context

`wasmos-capability-authority` (ADR-0011) ships a recovery-mode
boot: when discovery exhausts every candidate configuration, the
runtime boots into a `SystemState::Failed` system carrying
`configuration_id = "recovery-mode"`. The authority is wired
with `GenesisPolicy::None` — no grants exist, extensions are
empty, and the only surfaces alive are the SELECT/CALL
observability endpoints so operators can inspect the failure.

ADR-0011 §Consequences flagged the gap: *"Recovery-mode grant
scope is inspect-only. An operator in recovery cannot re-seed a
broken genesis from within the running system — they have to
fix the config and re-boot. A future
`wasmos.capability-authority.recover.grant` cap could allow
targeted re-seeding, but that's a security-review-gated
addition, not an S1–S7 concern."*

Two operational pressures make the requirement real now:

1. **Long recovery loops.** A broken genesis config can take
   many minutes to diagnose (config-source discovery timeouts,
   secret-store retries, dependency-service probes). Iterating
   with a full re-boot per config edit is slow and burns
   operator patience during an incident — the natural response
   is to disable authority enforcement entirely to move faster,
   which is exactly the security-posture erosion ADR-0011 §S7
   was designed to prevent.

2. **Genesis-adjacent debugging.** An operator debugging a
   config that produced `GenesisPolicy::Explicit(bad_grants)`
   needs to try alternative grant sets without re-booting.
   Today they either edit the config file and re-boot, or
   directly manipulate the SQLite store (bypassing every audit
   trail). Neither leaves usable evidence for a post-incident
   review.

The security concern ADR-0011 named — "recovery-mode grants
would allow arbitrary re-seeding from within a running system"
— is real. This ADR scopes the primitive to make it safe:
narrow authorization, narrow surface, mandatory audit,
fail-closed everywhere.

## Threat model

**Actor:** the recovery-mode operator. By definition an
operator who can invoke `wasmos.capability-authority.recover.*`
has already reached a shell on the host — they can `rm -rf` the
SQLite file, edit the config, restart the process, or attach a
debugger. The primitive does NOT defend against a hostile
operator; it defends against **an accidentally-authorized caller
being able to trigger recovery.grant.**

**Trust boundary:** the wasmos process's OS-level authentication
of the caller. Operator identity is attested by the OS
(unix-socket peer credentials, SSH-forwarded session, kerberos
ticket — deployment-specific), NOT by anything wasmos itself
signs.

**Guarded against:**

1. A wasm-guest running under recovery-mode calling
   `wasmos.capability-authority.recover.grant` to escalate its
   own privileges. Mitigation: the recover surface is NOT
   exposed on ADR-0021's guest-facing WIT; only host-side
   in-process callers can invoke it, and recovery-mode ships
   with zero components (see `src/bootstrap.rs::recovery_system`
   §"Slice 9c-2a: recovery-mode boot deliberately passes an
   empty extension set"). A guest that somehow slipped past
   the empty-extension guard still cannot reach the primitive
   because its transport is not the SQL CALL surface.

2. A non-recovery caller invoking the recover surface. Mitigation:
   the primitive checks `system.state == Failed` at every entry.
   Under a healthy boot, every recover.* method returns
   `SchedulerError::UnsupportedGuarantee("recover.* is only
   available under a Failed system")`.

3. A recovery-mode caller granting capabilities beyond the
   configured recovery scope. Mitigation: the primitive takes
   a `recovery_scope: RecoveryGrantScope` argument
   (deployment-configured, whitelist of capability strings)
   and refuses any grant naming a capability outside the
   whitelist. Default whitelist: empty — a fresh deployment
   ships with recovery.grant fully disabled; enabling it is a
   deliberate operator opt-in.

4. Silent recovery escalation. Mitigation: every recover.grant
   call emits a
   `wasmos.capability-authority.recover.grant.attempted` audit
   event PRIOR to any store mutation, and a paired
   `.applied` or `.rejected` event AFTER. Both survive the
   recovery-mode boot into the next healthy boot via the
   secure-log substrate (ADR-0016).

**Explicitly not guarded against:**

- **A hostile operator with shell access.** They can bypass
  recover.grant entirely by editing SQLite directly. The audit
  trail there is the filesystem's — not this primitive's
  concern.
- **A hostile config source.** If discovery loads a config
  claiming `recovery_scope = ["*"]`, this ADR does not
  re-validate config trust. That is ADR-0006's remit.
- **A compromise of the OS auth mechanism.** Unix-socket peer
  credentials, SSH session, etc. — if the caller-attestation
  transport is compromised, wasmos's cap-authority-level
  defense is irrelevant.

## Decision

Ship **`wasmos.capability-authority.recover.grant(...)`** as a
minimal, deployment-configured primitive with four load-bearing
constraints:

1. **State gate.** Every call is refused unless
   `system.state == Failed` with
   `configuration_id == "recovery-mode"`. Under any healthy
   boot the primitive returns
   `SchedulerError::UnsupportedGuarantee`.

2. **Scope whitelist.** Deployments enable the primitive via
   `capability_authority.recovery_grant_scope: Vec<String>` on
   the recovery-mode config source (typically a
   filesystem-mounted secret an operator writes with root
   permissions before triggering recovery). Empty whitelist =
   feature disabled. Wildcards not allowed (`*` is a literal,
   not a glob). Every attempted grant naming a capability
   outside the whitelist is rejected with
   `SchedulerError::Unauthorized` + a `.rejected` audit event.

3. **Caller attestation.** The primitive is NOT exposed on
   ADR-0021's guest-facing WIT. Only host-side in-process
   callers (typically `wasmosctl recover grant …` via a
   unix-socket admin channel) invoke it. The caller principal
   is derived from OS-level peer credentials on the admin
   socket; the primitive refuses any caller without a peer-
   credential match against the deployment-configured
   `recovery_operator_principals: Vec<PrincipalRef>` list.

4. **Paired audit envelope.** Every call emits two events into
   the secure-log substrate (ADR-0016):
   - `.attempted` BEFORE any store mutation — records the
     caller, the requested capability, the requested
     constraints, the current recovery_scope whitelist, and a
     wall-clock timestamp.
   - `.applied` on success OR `.rejected` on any failure —
     records the outcome, the store-side row-id (if applied),
     and the specific rejection reason (if rejected). Rejected
     events carry the diagnostic reason (whitelist miss,
     principal miss, state gate miss) so a post-incident
     review can distinguish operator errors from adversarial
     probes.

**Surface (Rust host-side only):**

```rust
impl CapabilityAuthority {
    /// Recovery-mode grant. Refuses if system is not Failed;
    /// refuses if capability is not in `recovery_grant_scope`;
    /// refuses if caller is not in `recovery_operator_principals`.
    /// Emits paired `.attempted` + `.applied|.rejected` audit
    /// events unconditionally.
    ///
    /// Deliberately NOT a `ProcedureProvider` `invoke` route:
    /// exposing it on the SQL CALL surface makes it reachable
    /// from anywhere the SQL CALL surface is (extensions,
    /// wasm-guest SQL, JDBC-adjacent tooling). Host-side only
    /// keeps the reach tight to `wasmosctl recover` +
    /// deployment-specific admin transports.
    pub fn recover_grant(
        &self,
        caller: &PrincipalRef,
        grant: Grant,
    ) -> Result<GrantId, RecoverGrantError>;
}
```

`RecoverGrantError` has structured variants for each rejection
reason so operator tooling can render helpful diagnostics
without parsing free-text.

### What recovery.grant does NOT ship

- **No revoke.** `recover.revoke` is a separate follow-up if the
  requirement surfaces. Revoke in recovery-mode is less
  interesting because a Failed system has nothing running that
  would consume a revoked grant. Grant is the load-bearing
  primitive.
- **No list / inspect.** ADR-0011's `list()` procedure already
  works under recovery-mode (SELECT works, the CALL surface
  reads the store). Callers inspect current grants there.
- **No batch grant.** One capability per call. A recovery
  workflow needing N grants issues N calls, each with its own
  audit envelope. Batching would obscure per-grant intent in
  the audit trail.
- **No expires_at manipulation.** Every recovery.grant is
  written with `expires_at = None` (or a caller-supplied TTL
  matching the ADR-0011 `grant()` shape). The primitive does
  not allow retroactively extending an existing grant's TTL —
  that would need a separate `recover.extend` primitive with
  its own review.

### Persistence and next-boot semantics

Recovery-mode grants persist across re-boot. Rationale: the
operator invoked recovery.grant precisely because they want
the granted capability available under the *next* healthy boot.
Wiping them on re-boot would defeat the whole primitive.

Consequence: a recovery.grant that fixes the immediate incident
survives into production. Operators who need a temporary grant
(fix the incident, then revoke) use the ADR-0011 `revoke()`
procedure after the healthy re-boot — same shape as any other
grant.

The audit trail carries the recovery-mode provenance
unambiguously: every recovery.grant event's `configuration_id`
field is literally `"recovery-mode"`. A `WHERE configuration_id
= 'recovery-mode' AND event_kind = 'wasmos.capability-authority.
recover.grant.applied'` projection query surfaces every grant
that landed via recovery for post-incident review.

## Rationale

- **Host-side only, not on the WIT surface.** ADR-0021's guest-
  facing `check` interface is deliberately narrow. Adding a
  guest-callable `recover.grant` would grow that surface, and
  every WIT change ripples across every wasm-guest client. The
  primitive's callers (operator tooling under a Failed system)
  are inherently host-side; there's no benefit to a WIT route.

- **Scope whitelist over "trust the caller."** The caller-
  attestation transport (unix-socket peer creds, SSH session)
  is deployment-specific. Whitelisting the *capabilities* that
  recovery can grant is an additional defense: even a
  compromised operator identity cannot grant capabilities the
  deployment configured out of scope. Defense in depth.

- **Empty whitelist as default.** A fresh wasmos deployment
  boots with recovery.grant disabled entirely. Enabling it is
  a deliberate operator decision, made once, with an audit
  trail (the config change lands in the config-source's own
  history). No accidental enablement.

- **Paired audit envelope, not single event.** A single-event
  "recovery.grant fired" audit fails to distinguish attempts
  that hit the state gate from attempts that hit the whitelist
  from attempts that succeeded. The paired shape lets a
  reviewer answer "was this an operator error or a hostile
  probe?" without cross-referencing other logs.

- **Recovery-mode grants persist across re-boot.** The
  alternative (wipe on re-boot) defeats the primitive's
  purpose. The audit provenance (`configuration_id =
  "recovery-mode"`) makes the origin unambiguous forever.

- **Reuse the ADR-0016 audit substrate directly.** No new event
  schema — recovery.grant events are ADR-0016 events with a
  specific `event_kind`. The secure-log substrate already
  handles the survive-across-recovery-boot property (secure-log
  writes fsync per commit; the file is present when the healthy
  system boots).

## Consequences

- **New `CapabilityAuthority::recover_grant` method.** Rust
  host-side only. Refuses under any healthy boot; refuses
  outside the deployment-configured whitelist; refuses without
  matching operator-principal peer creds. Emits paired
  attempted/applied|rejected audit events.

- **New `RecoverGrantError` enum** with structured variants
  (`WrongState`, `CapabilityOutsideScope`, `PrincipalNotOperator`,
  `StoreError`) so tooling can render helpful diagnostics.

- **Config keys** (both under
  `capability_authority.recovery`):
  - `grant_scope: Vec<String>` — the whitelist. Empty by
    default; recovery.grant disabled.
  - `operator_principals: Vec<PrincipalRef>` — allowed callers.
    Empty by default; recovery.grant disabled.
  - `admin_socket_path: Option<Path>` — the unix-socket
    transport the primitive listens on (optional; deployments
    that authenticate via other transports leave it unset and
    plug their own adapter).

- **`wasmosctl recover grant` subcommand.** Follow-up crate work
  in `crates/wasmosctl/` — wires the CLI-side of the unix-
  socket transport. Ships with a `--dry-run` flag that emits
  only the `.attempted` audit event and skips the store
  mutation (useful for verifying operator-principal match +
  whitelist match without side effect).

- **Audit projection.** `wasmos.capability_authority.recover_grants`
  projection materializes every `.attempted` / `.applied` /
  `.rejected` event with the caller, capability, outcome, and
  configuration_id columns. Operators pivot on this projection
  for post-incident review.

- **No change to ADR-0011's `grant()` / `revoke()` / `check()`
  procedures.** The recover surface is deliberately parallel,
  not shared. Merging the two would open every ADR-0011 caller
  to the recovery-mode fail-closed semantics — the wrong
  posture for the hot path.

- **No change to ADR-0021's guest-facing `check` WIT.** The
  primitive is host-side only.

- **Recovery-mode boot events** grow a new
  `system.capability_authority.recover_grant_enabled` event
  when the scope + operator-principal config is non-empty. A
  Failed system booting with recovery.grant enabled shows this
  event first thing so operators know the primitive is armed.

- **Boot config-schema change:** `recovery.grant_scope` +
  `recovery.operator_principals` are additive optional fields.
  Deployments that don't set them get today's behavior
  (recovery-mode inspect-only) unchanged.

## Rollout

Each slice independently useful. S1–S3 are the primitive; S4–S6
wire the operator experience.

- **S1 — types + primitive.** `RecoverGrantError`,
  `CapabilityAuthority::recover_grant` behind a state gate
  that returns `WrongState` under any non-Failed system.
  Whitelist / operator-principal checks stubbed to always
  refuse. Audit-event emission wired but the audit sink is
  `NullAuditSink` for unit-test isolation. 2 tests: state gate
  refuses under healthy boot; state gate permits under Failed
  boot.

- **S2 — whitelist enforcement.** Wire the `grant_scope`
  config key through `SystemConfiguration`; the primitive's
  whitelist check consults it. 3 tests: empty whitelist
  refuses everything; whitelist match permits; whitelist miss
  emits a `.rejected` audit event with a `capability-outside-
  scope` reason.

- **S3 — operator-principal enforcement.** Wire the
  `operator_principals` config key; the primitive checks
  peer identity against the list. 3 tests: empty principals
  list refuses everything; principal match + whitelist match
  applies; principal miss emits a `.rejected` audit event
  with a `principal-not-operator` reason.

- **S4 — audit projection.** Add
  `wasmos.capability_authority.recover_grants` projection
  materializing every recovery.grant event. 1 test: fire a
  successful recover.grant + a rejected one; SELECT returns
  both rows with the expected columns.

- **S5 — `wasmosctl recover grant` subcommand.** Wire the
  CLI + unix-socket transport. `--dry-run` flag emits only
  `.attempted`. Ships with an integration smoke against a
  Failed-system fixture.

- **S6 — bootstrap wiring.** `src/bootstrap.rs::recovery_system`
  reads the new config keys; emits
  `system.capability_authority.recover_grant_enabled` when
  non-empty. Documents the operator workflow in
  `docs/design/wasmos-init.md` (or a new `docs/design/
  recovery-mode-grants.md` if the ops runbook needs a full
  page).

S1–S3 land the primitive with default-safe posture (nothing
enabled without explicit opt-in). S4 unlocks audit review. S5
is the operator UX. S6 wires the boot-event signaling. No
slice depends on future ADR work.

## Rejected alternatives

- **Expose `recover.grant` on the SQL CALL surface.** Reachable
  from every SQL entrypoint (extensions, wasm-guest SQL, admin
  tooling). Not defensible: the WHITELIST + operator-principal
  gates would need to run inside every SQL path, and any
  future SQL-adjacent transport (JDBC-like, remote SELECT
  proxy) would inherit the reach. Host-side only keeps the
  gate at exactly one code path.

- **Expose `recover.grant` on ADR-0021's guest-facing WIT.**
  Same problem, one layer deeper: every wasm-component in
  every workspace and every third-party deployment would grow
  a route into the primitive. The security-posture cost is
  unbounded.

- **Allow wildcard scopes (`"*"` matches any capability).**
  Convenient for "just let me fix this" workflows; catastrophic
  when a config-source compromise sets `scope = ["*"]`. Every
  operator scope must be an explicit capability string.

- **Single audit event ("recovery.grant fired") instead of
  paired.** Cannot distinguish attempts from successes without
  cross-referencing other logs. Paired shape is a 2x storage
  cost for a review-time property worth many hours of
  incident-review time.

- **Wipe recovery-mode grants on next healthy boot.** Defeats
  the primitive's purpose: the operator invoked recovery.grant
  precisely because they need the grant *after* the next boot.
  The audit provenance (`configuration_id = "recovery-mode"`)
  makes the origin permanently traceable — no need for
  ephemerality.

- **Deployment-signed "recovery capability" the operator holds
  out-of-band.** Would require every deployment to manage a
  signing key and a per-capability signing ceremony. Massive
  operational cost for a marginal security gain over the
  scope + principal whitelist combined with OS-level peer
  attestation.

- **Do nothing.** Rejected: operators today either restart the
  runtime N times (slow) or `sqlite3 …` the store directly
  (no audit). Both are worse operational outcomes than a
  bounded, audited primitive.

- **Time-limit recovery-mode grants (auto-expire after N
  hours).** The natural TTL story is ADR-0011's `expires_at`
  field, which is a caller opt-in. Forcing every recovery-mode
  grant to auto-expire penalizes operators using recovery to
  seed grants that need to survive (the common case). Callers
  who want auto-expiry pass a TTL.

## Non-goals

- **Recovery-mode `revoke` or `list`.** `list()` works today
  under recovery-mode via the ADR-0011 procedure. `revoke` in
  recovery is uninteresting because a Failed system has
  nothing running that would consume a revoked grant. Both are
  future ADRs if the requirement surfaces.

- **`recover.grant` from a wasm-guest.** Deliberately unreachable
  via ADR-0021's WIT. A future WIT interface would need its
  own ADR reopening the security-review scope this ADR closes.

- **Live re-configuration of `grant_scope` /
  `operator_principals`.** Config lands via the config-source
  discovery path (ADR-0006). Changing them requires editing
  the config source. A live-reconfig surface would grow the
  attack surface (a compromise of the reconfig transport
  compromises the entire primitive).

- **Multi-cluster recovery.** ADR-0022's `RaftGrantStore` runs
  a Raft cluster. If the whole cluster is in recovery, the
  primitive would need cluster-level coordination (which node
  is authoritative for recovery grants?). Out of scope; a
  cluster-mode Raft failure is a distinct operational scenario
  from single-node recovery-mode boot.

- **Byzantine-safe operator attestation.** Peer credentials
  from a compromised OS are not verifiable. Deployment
  boundary: run wasmos on an OS you trust.

- **Rate-limiting recovery.grant.** No token bucket, no attempt
  counter. An operator running 1000 recovery.grants in a loop
  is either legitimately fixing something at scale (fine) or
  compromised (rate-limiting won't stop them). The audit trail
  is the operator-review artifact.

## Open questions

- **`operator_principals` list vs. explicit UID check.** Some
  deployments authenticate the operator by unix UID directly
  rather than a wasmos-side principal registry. The primitive
  as specced takes `PrincipalRef` — a deployment adapter that
  maps UID → PrincipalRef sits in front. Whether to short-
  circuit that adapter with a direct UID whitelist is a
  deployment-preference decision, not a security decision.

- **Audit event durability under a Failed system.** ADR-0016's
  secure-log substrate fsyncs per commit; recovery-mode
  audit events survive to the healthy boot. If the recovery-
  mode fails to open the secure-log at all (extremely broken
  config), recovery.grant refuses to apply — audit-fail-closed
  matches the ADR-0016 §"trap on secure-log commit failure"
  posture. This is the desired shape but worth confirming in
  the S1 audit-sink wiring.

- **Should recovery.grant have a cool-down between calls?**
  Not specced (S6 leaves this open). A cool-down would slow
  legitimate operator workflows (fix the incident, verify,
  fix the next thing). The audit trail's timestamps are
  sufficient forensics; a cool-down adds friction without a
  clear security benefit.

- **Interaction with ADR-0022's `RaftGrantStore`.**
  `recover.grant` mutates the underlying `GrantStore`. Under
  a Raft-backed store, the mutation goes through
  `raft.client_write` and is quorum-committed like every other
  grant. Whether a single-node recovery-mode boot can Raft-
  commit (needs quorum!) is a deployment-mode question — a
  single-node recovery-mode with a multi-node Raft cluster
  cannot make progress. The natural resolution: recovery-mode
  boots always use `SqliteGrantStore`, and the recovery.grant
  emits an audit event tagged for the OperatorState to import
  into the Raft cluster on the next healthy boot. Not
  designed in detail here; a follow-up if the multi-cluster
  recovery scenario materializes.
