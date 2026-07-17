# WebMachine ↔ FortuneCookie capability integration

**Status:** DRAFT — 2026-07-16. Written after the [WebAuthn broker + wasmtime embedding substrate were retired](../CHANGELOG.md#f741118) and fortunecookie was chosen as the executable-grant capability system.

**Scope:** How WebMachine mints, propagates, and enforces capability grants using [fortunecookie](../../fortunecookie/) as the substrate. What we consume from fortunecookie, what we implement in WebMachine, what we contribute upstream, and what we rebuild from the deleted `webmachine-runtime` crate.

## 1. Framing

WebMachine is a distributed capability-based OS. Every OS security primitive (kernel authority, process identity, syscalls, file permissions, IPC, login, capabilities(7), fork/exec) has a distributed counterpart. Capabilities are cryptographic objects that flow from users to cells to sub-tools, narrowing on delegation, revocable, auditable, and enforced by reference monitors at every boundary.

FortuneCookie provides the token shape. A "cookie" is a signed COSE manifest bundling role-specialized wasm components: `verify.verify(ctx) -> allow|deny|abstain|challenge`, `produce.produce(ctx) -> attributes`, `authorizer.authorize() -> requested-grants`, `delegate.delegate(ctx) -> delegation-result`, `explain.explain(ctx) -> explanation`. Cookie identity is `SHA-256(canonical-CBOR(manifest))`; brokers materialize grants under strict monotone attenuation.

WebMachine's role in the combined system:

- **Signer**: controld's ed25519 key signs cookies at admission time.
- **Issuer**: `webmachine-controld` invokes `fc_issuer::issue()` per admitted cell.
- **Distributor**: cookies flow from controld → execd → cell as part of `ExecutionRequest`.
- **Verifier host**: `webmachine-execd` runs the Phase 6 verifier components under wasmtime.
- **Broker host**: WebMachine implements the specific brokers (filesystem, http, passkey, etc.) whose grants cookies convey.
- **Registry**: WebMachine's ArtifactCache (or equivalent) implements `fc_registry::Registry` for component resolution.

## 2. Terminology crosswalk

| WebMachine term | FortuneCookie term | Notes |
|---|---|---|
| Principal | Principal / signer | `passkey-server::PrincipalId` becomes the cookie's authorized subject |
| Session token | (bag attribute) | Passed as attribute in `Verifier::verify` context, not part of the cookie itself |
| `ExecutionRequest.signature` | Cookie envelope | Deprecated; replaced by `ExecutionRequest.grant_bytes` |
| `CapabilityManifest` | Cookie manifest | Retired in WebMachine; fortunecookie manifest replaces it |
| `admission_tuple_bytes` | (bag attribute) | Retired as a signed thing; the cookie's own COSE signature supersedes |
| Cell | Instance | Fortunecookie's execution graph runs before the cell instantiates |
| BrokerBinding (retired) | `broker::session` | fortunecookie's broker model is richer; we implement per-broker |
| `caller_session_id` | (bag attribute) | Provenance, lives in the bag |

## 3. Trust model

```
┌─────────────┐  passkey ceremony   ┌──────────────────┐
│    user     │──────────────────▶ │  passkey-server  │  (session token)
└─────────────┘                     └──────┬───────────┘
                                           │  authenticated principal
                                           ▼
                                    ┌──────────────────┐
                                    │    controld      │  ← authoritative
                                    │  (ed25519)       │    (not sole) signer
                                    └──────┬───────────┘
                                           │  mints cookie via fc_issuer
                                           │  ExecutionRequest { grant_bytes: .fc }
                                           ▼
                                    ┌──────────────────┐
                                    │      execd       │  ← Verifier::verify()
                                    │  (Verifier holds │  ← accepts a SET of
                                    │   set of trusted │      trusted signers,
                                    │   signers, incl. │      not just controld
                                    │   controld.pk)   │
                                    └──────┬───────────┘
                                           │  materializes broker sessions
                                           ▼
                                    ┌──────────────────┐
                                    │      cell        │  ← guest wasm receives
                                    │  (wasm guest)    │      broker imports scoped
                                    └──────┬───────────┘      per grant decisions
                                           │  attenuation via
                                           │  attenuation-broker (strategy per impl)
                                           ▼
                                    ┌──────────────────┐
                                    │    sub-tool      │
                                    └──────────────────┘
```

Trust anchors:
1. **User** trusts the browser + passkey authenticator to hold their private key.
2. **passkey-server** trusts webauthn-rs to verify FIDO2 assertions.
3. **controld** trusts passkey-server (via `AuthedPrincipal` extractor) to identify callers.
4. **execd** trusts a *set* of signers, initially just controld's ed25519 public key (registered at `/v1/hosts/register` time; part of `Verifier` construction). The set can grow — cell-scoped ephemeral signers, peer-execd signers, cross-org federated signers — without a code change to execd, only a config change. **Controld is authoritative for admission but not the only entity that can sign a cookie fortunecookie will accept.** See §5.5 for why this matters.
5. **Cells** trust the broker imports execd wires in — the guest wasm cannot forge a broker call because it can only call the imports it was given.
6. **Sub-cells** trust the delegation chain resolved by the verifier's `delegate.delegate(ctx)` execution — attenuation is enforced by fortunecookie's monotone intersection rules. The `delegate` role in a parent manifest returns a *list* of permitted signers for attenuations of that parent; day-one policy permits only controld, but the list-shaped return keeps future signers admissible without a schema change.

Revocation authority is owned by controld. Revocation sets (`.fcrev`) are signed with the same ed25519 key and delivered to execd via a subscription or pull mechanism (design open — see §11). Revocation entries can target cookie-id, signer-id, or signer-key — the transport handles all three from day one even though the initial publisher only emits cookie-id revocations, so extending to per-signer revocation later is code-additive, not schema-breaking.

## 4. FortuneCookie primitives WebMachine consumes

Direct consumption today from fortunecookie's `runtime/` workspace (all at wasmtime `=46.0.1`, matches WebMachine):

- **`fc_issuer::issue(&Manifest, &AttributeBag, &dyn Signer) -> Result<Vec<u8>, IssueError>`** — controld's admission path calls this.
- **`fc_verify::Verifier`** — execd holds one per configured trusted signer.
  - `Verifier::builder().trusted_signer(Principal).registry(Arc<dyn Registry>).skew_seconds(u32).now(i64).build()`
  - `Verifier::verify(&[u8]) -> Result<Verification, VerifierError>` — returns parsed manifest + execution plan.
- **`fc_verify::Verification`** — carries `envelope`, `manifest`, `cookie_id: [u8; 32]`, `SignatureTable`, `trusted_signers`, `VerifiedGraph` (topological order + concurrent batches), `components: BTreeMap<[u8; 32], Vec<u8>>`.
- **`fc_manifest::{Manifest, ComponentDecl, ComponentSource, GrantDecl, Constraint}`** — controld's builder.
- **`fc_registry::Registry`** trait — WebMachine implements it against the existing ArtifactCache; blobs sourced from `ComponentSource::{Embedded, Cas, Oci, Https}`.
- **`fc_signature::Signer`** trait — WebMachine implements a `ControldEd25519Signer` wrapping the existing `SigningKey`.
- **`fc_context::Ctx`** — WebMachine implements the `context` resource execd exposes to verifier components (self-name, cookie-id, now, attribute bag, config, log).
- **`fc_audit::AuditSink`** trait — WebMachine plugs its tracing subscriber in.
- **`fc_revocation::RevocationSet`** — WebMachine's execd loads sets published by controld.

Not yet consumed (see §7 upstream contributions): `fc-runtime` (does not exist yet), real `fc_signature::verify` (currently stubbed).

## 5. Admission-time mint flow (controld)

Current `webmachine-controld::admission::AdmissionController::admit`:

1. Validates against `HostPolicy`.
2. Collects admitted artifacts.
3. Signs `admission_tuple_bytes(machine_id, spec_digest, caller?, caller_session_id?)` with ed25519.
4. Populates `ExecutionRequest { signature, signing_key, caller, caller_session_id, ... }`.

Post-fortunecookie:

1. Validates against `HostPolicy` (unchanged).
2. Collects admitted artifacts (unchanged).
3. **Builds the fortunecookie manifest**:
   - Metadata: `cookie principal = principal.id`, `issued-at = now`, `expires = principal.expires_at_ms` (session TTL), `signer = controld.principal`.
   - **Verifier components**: one `ComponentDecl` per capability class the machine requests. Sourced from a curated `fc_registry` — for a starter set, `verify-baseline.wasm` (allows all baseline WASI, denies dangerous imports) + `verify-time-window.wasm` (denies if outside session TTL) + any per-grant policy components the operator has enabled.
   - **Grant declarations** (`GrantDecl`): one per broker the cell can materialize, with scoped constraints. For example, a machine that needs HTTP access to `example.com`:
     ```rust
     GrantDecl {
         interface: "fortunecookie:broker/http-broker@0.1.0".into(),
         constraints: vec![
             Constraint::allowed_hosts(vec!["example.com".into()]),
             Constraint::expires_at(principal.expires_at_ms),
         ],
     }
     ```
   - Bag attributes: `session-id = principal.session_id`, `machine-id = outcome.machine_id`, `spec-digest = spec.compute_id()`, `admission-context = "webmachine-controld"`.
4. **Signs**: `let grant_bytes = fc_issuer::issue(&manifest, &bag, &state.signer)?;`
5. Populates `ExecutionRequest { grant_bytes, ..., <deprecated: signature, signing_key> }`.

`ExecutionRequest` shape change — **clean break, no back-compat** (WebMachine has not shipped a stable release; getting the architecture right takes priority over transition ergonomics):

```rust
pub struct ExecutionRequest {
    pub machine_id: String,
    pub machine_spec_digest: String,
    pub spec: MachineSpec,
    pub admitted_artifacts: Vec<AdmittedArtifact>,
    pub runtime_backend: RuntimeBackend,
    pub resource_limits: CellResourceLimits,
    pub environment: Vec<(String, String)>,
    pub restore_from: Option<String>,

    /// FortuneCookie cookie bytes (COSE envelope over canonical CBOR manifest).
    /// Contains everything execd needs to authorize this cell: signer(s),
    /// grants, expiry, verifier components, delegation-chain provenance.
    /// Verified with `Verifier::verify()`.
    pub grant_bytes: Vec<u8>,
}
```

Removed outright (not deprecated — deleted): `signature`, `signing_key`, `caller`, `caller_session_id`. Everything they carried lives inside the cookie now:
- `caller` and `caller_session_id` → attributes in the cookie's bag.
- `signature` and `signing_key` → the COSE_Sign envelope inside `grant_bytes`; verifiable against the trusted-signer set on execd's `Verifier`.

The retired `CapabilityManifest` (`WebauthnGrant` / `WebauthnMode` / `CredentialSource`) is *not* resurrected. Fortunecookie's manifest is the sole source of admitted capabilities.

## 5.5 The pluggability discipline

**Design principle:** support all three attenuation patterns (composition-only, controld-round-trip, per-cell scoped signer) architecturally, even if only one or two ship initially. The consequence of a wrong prediction should be suboptimal performance, never blocked capability. Prioritize flexibility of implementation because real-world usage will reveal patterns we can't anticipate.

Concretely, these seams must be pluggable from day one:

1. **The trusted-signer set is a set, not a singleton.** `Verifier::builder().trusted_signer(...)` is called for controld initially, but the type accepts N. Adding per-cell scoped signers, cross-org federated signers, or peer-execd co-signers later is a config change, not a code change.

2. **Attenuation goes through a broker WIT, never a direct call to controld.** Cells call `fortunecookie:broker/attenuation-broker.attenuate(parent-id, additional-constraints, scope-hint)` and receive cookie bytes. The broker impl picks the strategy — composition, controld round-trip, cell-scoped local signing — invisible to the guest.

3. **The `delegate` role returns permitted signers as a list.** `DelegateResult { permitted_signers: Vec<Principal>, permitted_constraint_additions: Vec<Constraint>, permitted_depth: u32, ... }`. Initial policy component authors return `vec![controld_principal]`; adding cell-scoped keys is a policy update, not a schema change.

4. **All signers live behind `fc_signature::Signer`.** Already a trait. `ControldEd25519Signer` is the initial impl. `CellScopedEphemeralSigner` becomes a swap-in later if usage demands it. No caller cares.

5. **Revocation targets support cookie-id, signer-id, and signer-key from day one** in the `.fcrev` transport, even though initial publishers only emit cookie-id revocations. Retrofitting the transport later is impossible if it doesn't already handle all three.

6. **Cookie IDs are content-addressed regardless of signer.** Registry cache lookups, audit chain resolution, `.fcrev` matching — all key on `SHA-256(canonical CBOR manifest)`. Swapping signers doesn't invalidate cached components or existing audit trails.

**Deferred slots must ship with a trivial null-impl** — otherwise the abstraction is aspirational and rots. Concretely, day-one ships:

- `CompositionAttenuationBroker` — real impl for Pattern I/II (in-graph and same-host attenuation).
- `ControldRoundTripAttenuationBroker` — real impl for Pattern III (cross-host or standalone standalone-signed cookies), calls back to controld.
- `CellScopedSignerAttenuationBroker` — **null impl that returns `attenuation-error::strategy-unavailable`.** Slot exists so a real impl is a swap-in; construction site pattern-matches on the trait, not the concrete type. Adding the real impl later is one new file plus one config-driven binding change.

Same discipline for revocation-entry-type publishers, for trusted-signer sources, for peer-execd delegation. The abstractions must exist as compilable code from day one; the impls are what evolves.

**What this costs**: one-time infrastructure work — extra traits, extra broker impls, extra config knobs. Perhaps 15% more code up front. **What this buys**: any of {Pattern III becomes hot-path, cross-org federation becomes real, peer-execd delegation becomes needed, controld-as-sole-signer needs to change for HA} is an additive change instead of a re-architecture.

## 6. Cell-runtime verify flow (execd)

Steps execd performs when it receives an `ExecutionRequest`:

1. **Verify the cookie** — `let verification = state.verifier.verify(&req.grant_bytes)?;`
   - Fails: 4xx to controld with structured error; cell never starts.
   - Succeeds: `Verification { envelope, manifest, cookie_id, SignatureTable, trusted_signers, graph, components }`.
2. **Load components** — for each `[u8; 32]` id in `verification.components`, look up bytes via `fc_registry::Registry::get()`; feed to the `ComponentCache` (see §9) to get compiled `wasmtime::component::Component`s.
3. **Instantiate the verifier plan (Phase 6)** — the work fortunecookie ships as WIT contract but not yet as reference runtime.
   - For each concurrent batch in `verification.graph.verify_order`:
     - For each component in the batch, in parallel:
       - Build a Store with `HostCtx` implementing `context` + baseline imports.
       - Wire `evidence/signatures` (an in-guest read-only view of `verification.SignatureTable`).
       - Wire `authorization/grants` (a read-only view of grants effective at the start of this batch — starts at `manifest.grants`, mutates as `produce` / `authorize` runs).
       - Wire per-instance capability imports the manifest declares.
       - Wire WASI baseline: `wasi:clocks/wall-clock`, `wasi:clocks/monotonic-clock`, `wasi:random/random` at `0.2.3` (fortunecookie's pin).
       - Wire `fortunecookie:broker/audit` — WebMachine's tracing subscriber.
       - Call the exported role function (`verify.verify`, `produce.produce`, etc.).
     - Aggregate decisions: if any `deny`, cell is rejected; if all `allow` or `abstain` (no `deny`), proceed.
     - `challenge(...)` decisions escalate: the runtime satisfies the challenge (e.g., presents a passkey ceremony via passkey-server) then retries.
4. **Materialize brokers** — for each `GrantDecl` in the (possibly attenuated) effective grant set:
   - Construct a `broker::session` implementation for the named interface (WebMachine's registry of broker impls).
   - Bind the session's capabilities to the constraints on the grant.
   - Record the session in the cell's `HostCtx` for guest access.
5. **Instantiate and run the cell** — the actual machine wasm. Its imports include the broker sessions materialized in step 4. Every broker call is enforced against the constraints at the reference-monitor layer inside the broker impl.

Failure modes:
- `Verifier::verify` returns `VerifierError` → 4xx to controld, cell never starts.
- Verifier component `deny(reason)` → cell fails admission with the reason surfaced in `StopReason::Denied(reason)`.
- `challenge` unsatisfiable (e.g., no browser attached for passkey escalation) → `StopReason::ChallengeFailed`.
- Broker materialization fails → `StopReason::BrokerFailed(interface, detail)`.
- All propagate to the same operator-visible audit sink.

## 7. Upstream contributions to fortunecookie WebMachine needs

Ordered by blocking-ness:

### 7.1 `fc-runtime` crate (Phase 6 wasmtime instantiation)

Currently absent. WebMachine cannot verify cookies end-to-end without it.

**Approach: contribute upstream to `~/git/fortunecookie/` first.** Divergence between an in-tree `webmachine-runtime::fc_runtime` and an eventual upstream `fc-runtime` is exactly the kind of debt we're avoiding by re-architecting from the WebAuthn broker. Ship it once, ship it right, in the place it belongs.

Concrete scope for the upstream crate:
- Store construction with a wasmtime `Engine` configured for component model + async
- Verifier-world imports plumbed: `context`, `evidence/signatures`, `authorization/grants`, WASI baseline (`wasi:clocks/wall-clock`, `wasi:clocks/monotonic-clock`, `wasi:random/random` at `0.2.3`), `fortunecookie:broker/audit`
- Per-instance capability imports the manifest declares, wired by name lookup into a caller-provided broker registry
- Execution-graph driver: traverses `verification.graph.verify_order`, runs concurrent batches on a `tokio::JoinSet`, aggregates `Decision` values per FC-0005 rules
- Decision aggregation: any `deny` → deny; all `allow` or `abstain` → allow; any `challenge` → surface to caller who satisfies and retries
- Panic containment via `AssertUnwindSafe.catch_unwind()` per component (verifier components are untrusted policy code; a panic must not tear down the host)
- A `ComponentCache` for compiled `wasmtime::component::Component`s, keyed on `(SHA-256 wasm bytes, engine fingerprint)`

WebMachine's contribution: the whole crate. Design the public API to be minimal (`Runtime::new(engine)`, `Runtime::execute(&Verification, broker_registry) -> Result<ExecutionOutcome, RuntimeError>`), keep policy decisions inside the caller-supplied brokers.

Coordinate on the upstream API before writing significant code: open an issue in fortunecookie with a proposed public interface + failure model; merge iteratively.

### 7.2 Cryptographic `SignatureTable::verify`

Currently `NotYetImplemented` — only structural principal matching.

Contribute upstream: real ed25519 verification via `ed25519-dalek` (already a dep in fortunecookie's `Cargo.lock` transitively). Small change, unblocks trust.

### 7.3 Real `Signer` trait implementation

Only `StubSigner` ships. WebMachine needs a `ControldEd25519Signer` wrapping the existing `ed25519_dalek::SigningKey`.

Recommendation: **ship in WebMachine as `webmachine-controld::signer`** — controld holds the key, this is the appropriate boundary. Fortunecookie stays crypto-lib-agnostic.

### 7.4 At least one broker Rust impl (filesystem or http)

WIT contracts exist; no Rust impl. Blocking for any cell that needs filesystem or HTTP access under a fortunecookie grant.

Recommendation: **contribute a reference `fc-broker-http` upstream** (small, clearly-scoped) so fortunecookie ships with at least one working broker. WebMachine implements the others (passkey-broker, machine-control-broker) as its own crates.

### 7.5 Revocation transport

Schema and crate ship; distribution pipeline planned. WebMachine will publish `.fcrev` sets from controld. Simplest first version: `GET /v1/revocations/latest` on controld returning the current signed set; execd polls every N seconds. Contribute the client-side polling loop upstream to `fc-revocation`.

The transport MUST handle all three revocation-entry variants (cookie-id, signer-id, signer-key) from day one, even though controld's initial publisher only emits cookie-id revocations. Extending to per-signer or per-key revocation later is impossible if the wire schema doesn't already accept them.

### 7.6 `fortunecookie:broker/attenuation-broker` WIT (upstream)

The attenuation broker is a first-class capability every fortunecookie host wants, not WebMachine-specific. Contribute the WIT contract upstream so all fortunecookie consumers share one shape.

Concrete scope for the upstream WIT:
- Package: `fortunecookie:broker@0.1.0` (sibling of `audit`, `http-broker`, etc.)
- Interface: `attenuation-broker` (see Appendix A for full sketch)
- Functions: `attenuate(parent, additional-constraints, scope-hint) -> result<list<u8>, attenuation-error>`
- Error enum covering strategy-unavailable, non-monotone, parent-expired, parent-revoked, parent-not-permitted, broker-error
- `scope-hint` enum expressing the caller's intent (in-graph, same-host, cross-host, offline)

WebMachine ships three impls, all consumers of the same upstream WIT:
- `CompositionAttenuationBroker` — in-process no-signing composition
- `ControldRoundTripAttenuationBroker` — network call to controld
- `CellScopedSignerAttenuationBroker` — null-impl day one, real impl deferred

WebMachine's ownership: the impls. Fortunecookie's ownership: the WIT + reference documentation. Coordinate the WIT design in a fortunecookie issue with WebMachine's use cases as the driving requirements.

## 8. Brokers WebMachine implements

The set WebMachine cells need, ordered by earliest need:

| Broker | WIT | Role |
|---|---|---|
| `fortunecookie:broker/attenuation-broker` | **upstream — fortunecookie WIT co-designed with WebMachine (see §7.6)** | Guest-initiated attenuation. WebMachine ships CompositionBroker + ControldRoundTripBroker + null CellScopedSigner |
| `fortunecookie:broker/http-broker` | fortunecookie ships WIT, WebMachine impl | Outbound HTTP with per-request grant check |
| `fortunecookie:broker/filesystem-broker` | fortunecookie ships WIT, WebMachine impl | Sandboxed filesystem access via cap-std |
| `webmachine:broker/passkey-broker` | **new — WebMachine WIT** | Trigger passkey ceremony for `challenge()` responses |
| `webmachine:broker/machine-control-broker` | **new — WebMachine WIT** | Cell → machine-lifecycle operations (snapshot, stop, spawn-sub-cell) |
| `webmachine:broker/artifact-broker` | **new — WebMachine WIT** | Read from ArtifactCache with per-digest grants |
| `webmachine:broker/host-storage-broker` | **new — WebMachine WIT** | Disk create/attach/detach with per-disk grants |

The new WITs live in `wit/webmachine-brokers/*.wit` and follow fortunecookie's package + resource + audit pattern. Each broker's Rust impl is a small crate under `crates/webmachine-brokers/`.

Precedent: fortunecookie's audit interface (`wit/broker/audit.wit`) is the shape template.

The passkey-broker deserves special note: it's the clean home for the browser-round-trip functionality we retired with the WebAuthn UserConsent stack. When a verifier component returns `challenge(passkey)`, the runtime satisfies the challenge by calling the passkey-broker, which orchestrates the ceremony (via passkey-server + WS to browser) and returns the assertion as evidence. This lets us keep the browser-tab-round-trip infrastructure we built, cleanly modeled as a broker instead of a bespoke broker.

## 9. What we rebuild from the deleted `webmachine-runtime` crate

The deleted primitives that fortunecookie's Phase 6 (§7.1) needs:

| Primitive | Deleted with commit | Rebuilds as |
|---|---|---|
| `ComponentCache` | `f741118` | `crates/webmachine-runtime/component_cache.rs` — verbatim resurrect. **Load-bearing** for Phase 6; each verifier + broker component needs `Component::from_binary` amortized across cells |
| `.cwasm` sidecar | `f741118` | `component_cache.rs` — same design, extends to grant-artifact precompilation |
| `CellResourceLimits` | `f741118` | Rebuild — every verifier component runs in a `ResourceLimiter`-bounded Store |
| `start_epoch_bumper` | `f741118` | Rebuild — grants can trap on `expires`; cooperative yield for verifier components |
| `PtyStdin/PtyStdout/PtyStderr` | `f741118` | Rebuild — interactive cells still need pty; slate is clean but the design is right |
| `run_batch_streaming` | `f741118` | Rebuild under a broker-materialization-aware wrapper |
| `HostCtx` (webmachine-runtime's) | `f741118` | Rebuild as `fc_runtime::HostCtx` with `context`+`grants`+`signatures`+audit imports |
| `CellBackend`/`SubprocessBackend`/`EmbeddedBackend` | `f741118` | Rebuild but simpler — embedded is the only serious path once fortunecookie mediates. Subprocess is opt-out only for cells that fortunecookie declines to admit under any grant |
| `StopReason` enum | `f741118` | Rebuild + extend with `Denied(reason)`, `ChallengeFailed`, `BrokerFailed(interface, detail)` |
| `catch_unwind` panic containment | `f741118` | Rebuild — verifier components run untrusted policy code; MUST be contained |
| `panic_shutdown` watchdog | `f741118` | Rebuild — same reasoning |
| RSS soft-limit watchdog | `f741118` | Rebuild — orthogonal to token shape |
| Debug endpoint | `f741118` | Rebuild + add grant-graph visualization to the payload |

Timing: rebuild in phases as the fortunecookie integration progresses. `ComponentCache` is Phase 1 (needed to prototype at all). Everything else is Phase 3+ (after the wire-up is proven).

## 10. Rollout / migration

1. **Land the doc** (this file). Get consensus on trust model + broker set.
2. **Ship `webmachine-controld::signer`** (contributing the trait to fortunecookie is a follow-up).
3. **Rebuild `webmachine-runtime::component_cache`** — 1-day port from the deleted code + tests.
4. **Ship `webmachine-runtime::fc_runtime`** — Phase 6 wasmtime instantiation of verifier components. This is the biggest single unit — 1-2 weeks scope.
5. **Ship the first broker impl** — `http-broker` (upstream to fortunecookie) as the reference.
6. **Wire controld's admission path** to mint via `fc_issuer::issue` in parallel with the existing signature. Keep both fields on `ExecutionRequest`; verifier accepts either.
7. **Wire execd's admission path** to call `Verifier::verify` when `grant_bytes` present; fall back to legacy `signature` verify when only that is present.
8. **Ship remaining broker impls** — filesystem, passkey, machine-control, artifact, host-storage.
9. **Cell wasms migrate** — machine specs update their broker requests.
10. **Deprecation window** — one release where both wire formats work.
11. **Delete legacy** — drop `signature` / `signing_key` / `caller` / `caller_session_id` from `ExecutionRequest`.

Estimated total: 6-10 weeks of focused work.

## 11. Open questions

Where I'm speculating vs where you need to decide:

1. **Grant expiration cadence** — do grants inherit session TTL from `passkey-server`, or does the manifest carry its own `expires` decoupled from session? Session TTL is currently 24h default; a manifest could reasonably carry shorter expiries for per-machine grants. Recommend: manifest expiry ≤ session expiry; the verifier's `verify-time-window` component enforces both.
2. **Sub-cell attenuation transport** — a cell wants to spawn a sub-cell with narrower grants. Does the parent call `machine-control-broker.spawn_sub_cell(request, delegated_grants)`, receive a new cookie back, and pass it? Or does the runtime auto-attenuate at spawn time? Recommend: explicit broker call; fortunecookie's `delegate` role fires during verify to bless the delegation.
3. **Broker enforcement point** — every call, once at instantiation, or on-demand via `challenge`? Fortunecookie supports all three via the decision enum. Recommend: once at instantiation for the broker session, per-call constraint checks inside the broker impl, `challenge` for user-consent-required operations only.
4. **Revocation delivery** — controld pushes on session revoke, execd pulls on a schedule, or both? Recommend: pull (poll `/v1/revocations/latest` every 30s + on-demand fetch when a cookie's signer is unknown-recent), with a controld-side webhook for instant revocation when the operator explicitly revokes.
5. **Cross-execd delegation** — if cell A on execd 1 delegates to sub-cell B, and B lands on execd 2 (different host), do they share fortunecookie state? Fortunecookie's registry is content-addressed, so component blobs are portable; but the runtime state (materialized broker sessions) is per-execd. Recommend: sub-cells land on the same execd as their parent unless the parent explicitly requests remote-scheduling; the remote case ships the delegation chain in the child's `ExecutionRequest.grant_bytes` and re-verifies from scratch on execd 2.
6. **Registry population** — WebMachine's ArtifactCache implements `fc_registry::Registry`, but what artifacts does it hold? Verifier components (baseline, time-window, etc.) need to be authored, published, and stamped by digest into every cookie manifest. Recommend: a `webmachine-policy-components/` directory in v86 with a curated set; controld holds their digests as `PolicyComponent::WellKnown(name)` and stamps them into every manifest.
7. **Attenuation of grants the guest holds — RESOLVED into a pluggable design (see §5.5).** Day-one ships `CompositionAttenuationBroker` (in-graph, no signing) + `ControldRoundTripAttenuationBroker` (network-hop, signed by controld). `CellScopedSignerAttenuationBroker` slot exists as a null impl with the trait boundary in place. Real cell-scoped signer impl is deferred until usage data shows cross-host delegation is hot enough to justify the key-lifecycle complexity. Everything about the design — trusted-signer set, `delegate` role's return shape, revocation-entry types, broker WIT — is authored to accommodate the swap without a redesign.
8. **What happens to `caller_session_id`** — needed at execd for various flows. It's in the cookie bag; execd reads it via `Verification::bag.get("session-id")`. But some subsystems (e.g., stop-reason logs) currently read it from `ExecutionRequest.caller_session_id`. Migration: log-line format stays the same; the field it reads from changes.
9. **passkey-server integration point** — the retired UserConsent broker's WebSocket bridge to the browser is genuinely useful for `challenge(passkey)` decisions. Where does it live? The passkey-server crate is currently pure user-login; adding a challenge broker would grow its scope. Recommend: keep passkey-server pure (login only); build `webmachine-controld::challenge_router` as a WS endpoint that satisfies fortunecookie challenges by presenting them to the admitting user's tab.
10. **Upstream velocity** — fortunecookie has 14 Draft RFCs and unfinished substrate. If we build heavily against a moving target, we absorb the churn. Recommend: pin fortunecookie to a specific git SHA in Cargo.toml, plan quarterly rebases, and coordinate upstream any changes we need.

## 12. Non-goals for this integration

Explicitly out of scope for the near-term integration:
- Cross-organization federation (multiple controlds signing cookies verifiable by shared execds). Fortunecookie leaves this as a non-goal too.
- Zero-trust CI/CD grants where a build system issues cookies that execd verifies without controld involvement. Interesting future work; not now.
- Hardware-attested cell identity (TPM, Nitro, etc.). Fortunecookie's `evidence/attestation` interface could carry it, but WebMachine doesn't need it before the substrate is proven.
- Grant-shape backward compatibility with the retired `CapabilityManifest`. Clean break.

## 13. Related documents

- `~/git/fortunecookie/spec/FC-0001` through `FC-0014` — the underlying design.
- `~/git/fortunecookie/wit/` — the authoritative WIT contracts.
- [`passkey-server` README](../../passkey-server/README.md) — the user login layer (unchanged by this integration).
- Memory: `project_capability_system_direction.md` — captures the "distributed capability-based OS" framing and the retirement of the WebAuthn broker.

## 14. Appendix A — proposed `fortunecookie:broker/attenuation-broker` WIT

Sketch to co-design with the fortunecookie project. Contribute upstream as a peer of `audit`, `http-broker`, etc.

```wit
package fortunecookie:broker@0.1.0;

interface attenuation-broker {
    use fortunecookie:core/types.{constraint, principal, cookie-id};

    /// Ask the broker to produce an attenuated cookie referencing a parent.
    ///
    /// The broker impl determines the strategy. Callers hint at their intended
    /// use via `scope-hint`; the broker registry picks an impl whose
    /// capabilities match the hint. The parent cookie's `delegate` role
    /// governs which strategies are permitted (returned as
    /// permitted-signers in the delegate-result).
    ///
    /// The broker MUST verify monotone attenuation before returning:
    ///   * child operations ⊆ parent operations
    ///   * child expiry ≤ parent expiry
    ///   * child constraints strictly narrower per FC-0011 predicate rules
    ///   * child MUST NOT introduce interfaces the parent lacks
    ///
    /// Returns cookie bytes suitable for verification by any fortunecookie
    /// Verifier configured with the appropriate trusted-signer set.
    attenuate: func(
        parent: cookie-id,
        additional-constraints: list<constraint>,
        scope-hint: scope-hint,
    ) -> result<list<u8>, attenuation-error>;

    enum attenuation-error {
        /// Parent's `delegate` role rejected this attenuation
        /// (permitted-signers empty, depth exhausted, constraint conflict).
        parent-not-permitted,
        /// No broker impl available for the requested scope-hint (e.g.,
        /// caller asked for cross-host but the runtime only has a
        /// composition-only broker registered).
        strategy-unavailable,
        /// Proposed attenuation would grant more than the parent
        /// (operations superset, expiry beyond parent, constraint widening).
        non-monotone,
        /// Parent already past its `expires-at`.
        parent-expired,
        /// Parent appears in a live revocation set.
        parent-revoked,
        /// Opaque broker-internal error (network failure, key access, etc.).
        broker-error,
    }

    /// Hint at what the child cookie is for. The broker registry picks
    /// an impl that supports this hint.
    ///
    /// A cookie that stays within one wasm execution graph needs no
    /// signature; one that crosses hosts or persists across time must
    /// be independently signed.
    enum scope-hint {
        /// Sub-tool executes within the same execution graph as the
        /// caller. Composition suffices; no independent signature needed.
        /// Cookie bytes are only valid within this graph's evaluation.
        in-graph,
        /// Sibling cell on the same host. Composition MAY suffice if the
        /// receiver shares the same Registry; otherwise the broker will
        /// select a signing impl.
        same-host,
        /// Sibling cell on a different host. Requires independent
        /// signature (composition-only brokers return strategy-unavailable).
        cross-host,
        /// Cookie will be stored / transported / used out-of-band.
        /// Requires independent signature and typically a longer expiry.
        offline,
    }
}
```

Notes on the design:
- No `revoke` function — revocation is asymmetric (only issuers revoke) and out-of-band via `.fcrev`. A guest attenuating downward has no revocation authority over its own descendants beyond letting them expire.
- No `verify` function — verification is a `Verifier` concern, not a broker call. Brokers produce cookies; verifiers consume them.
- `scope-hint` is *advisory to the broker registry*, not a binding constraint on the resulting cookie. The `delegate` role in the parent enforces what's actually permitted; scope-hint just picks which impl gets called first.
- The `list<u8>` return keeps the WIT stable across cookie-format evolution. Fortunecookie is at `envelope@0.1.0`; a later `envelope@0.2.0` doesn't change this WIT.

## Changelog

- 2026-07-16 — initial draft, post-fortunecookie survey, pre-implementation.
- 2026-07-17 — clean-break `ExecutionRequest` (no back-compat); upstream-first for `fc-runtime`; added §5.5 pluggability discipline; added §7.6 attenuation-broker upstream contribution; added Appendix A with WIT sketch; §11.7 resolved into the pluggability model.
