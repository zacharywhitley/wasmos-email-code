# ADR 0002 — FortuneCookie chain-of-trust integration

- **Status:** Proposed
- **Date:** 2026-07-24
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/overview.md`,
  `docs/adr/0001-capability-resolved-assembly.md`,
  `wit/deps/wasmos-admission/control.wit`,
  `wit/deps/wasmos-admission/types.wit`,
  `wit/deps/grants/grants.wit`,
  `examples/guest-demo-admission/`
- **Related docs (fortunecookie repo):**
  `spec/FC-0002-artifact-format.md`,
  `spec/FC-0006-signature-and-evidence-model.md`,
  `spec/FC-0007-delegation-semantics.md`,
  `spec/FC-0009-capability-grant-model.md`,
  `spec/FC-0013-revocation-transport.md`,
  `spec/FC-0004-standard-wit-interfaces.md`,
  `runtime/crates/fc-verify/`

## Context

FortuneCookie is a capability-based authorization framework built on
signed `.fc` envelopes + a delegation chain-of-trust model
(FC-0002, FC-0006, FC-0007, FC-0009). wasmos is a WebAssembly runtime
that already exports `wasmos:admission/control@0.1.0` — a WIT contract
for guest-exported admission controllers — and has a reference
implementation at `examples/guest-demo-admission/`.

The natural integration: run FC's verify pipeline as an admission
controller. But an earlier draft of this ADR proposed shoving FC's
rich decisions (typed constraints, expiries, provenance) through
`wasmos:admission/decision::allow(list<capability>)` by downcast,
losing security-critical fields (expiry) and expressive fields
(constraints, per-grant provenance) in the process. Thickening
`wasmos:admission` to carry FC-shaped data was the other proposed
option and was rejected for polluting the portable contract with
implementation-specific fields.

Both directions missed the actual shape. The right frame:

> wasmos already needs to sign something that authorises FC to issue
> tokens on its behalf. That signature IS the integration primitive,
> and the "menu" of authorised capabilities lives inside it — because
> the menu is inseparable from the authority.

FC's existing delegation model (FC-0007) already supports exactly
this pattern. This ADR describes the integration in terms of FC's
existing primitives; no new WIT contracts, no `wasmos:admission`
schema changes, no vocabulary-publishing endpoints.

## Design decision

**Model the integration as a two-hop FC delegation chain rooted at a
wasmos-issued policy cookie.**

Three artifacts, three signatures, one primitive:

1. **`wasmos-policy.fc`** — a root FC cookie signed by wasmos's own
   trust anchor. Grants enumerate the capability menu wasmos is
   willing to see FC issue tokens for. Contains a `delegate`
   component (FC-0007 §Component-driven issuance) whose
   `delegation-result` authorises FC's issuer key(s) via
   `permitted-signers`. Wasmos publishes this cookie once, hands it
   to FC out-of-band during setup.

2. **`workload-token.fc`** — a per-workload child cookie signed by
   FC's issuer key. Parent = `wasmos-policy.fc`. Grants ⊆
   `wasmos-policy.fc` grants (enforced by FC-0007 §Grant intersection).
   Expires ≤ `wasmos-policy.fc` expires. FC re-issues these on
   demand, one per workload.

3. **`fc-admission.wasm`** — a wasmos:admission-exporting component.
   On `admit(request)`: resolves the workload token by digest, runs
   `fc_verify::Verifier::verify` against a trust store containing
   wasmos's own root anchor, returns a `wasmos:admission/decision`.

**No downcast** because the token's grants are already in wasmos's
own language — wasmos wrote the menu, FC just attenuates from it.
`EffectiveGrant → wasmos:admission/capability` is an identity
mapping (or projection, if only some fields are useful at admission
time). Constraints, expiry, and provenance ride through FC-0007's
grant-intersection unchanged.

**No new WIT contract** because FC-0007 already models "parent
authorises signer to issue children" via `delegate` component +
`permitted-signers`. The wasmos-to-FC case is a specific
application of the primitive, not a new one.

**No `wasmos:admission` schema change** because
`decision::allow(list<capability>)` is enough for the
admission-time answer. Rich FC data is verified during admission
(by fc-admission) and can be surfaced separately to workloads
through `host:grants` — a follow-on wiring step orthogonal to this
ADR.

## The trust chain shape

```
             wasmos trust anchor
             (FC-0006 bootstrap trust policy)
                          │
                          │ signs
                          ▼
                 wasmos-policy.fc  (root cookie)
                 ├── grants: [wasmos:storage/read,
                 │            wasmos:storage/write,
                 │            wasmos:network/connect{host="*"},
                 │            ...]        ← the "menu"
                 ├── delegate component:
                 │     permitted-signers = [fc-issuer-key]
                 │     permitted-depth  = N
                 │     permitted-scope-hints = [offline]
                 └── expires: T
                          │
                          │ FC re-issues under this
                          ▼
                 workload-token.fc  (child cookie)
                 ├── parent: hash(wasmos-policy.fc)
                 ├── issuer: fc-issuer-key  ← in permitted-signers
                 ├── grants: [wasmos:storage/read{path="/foo"},
                 │            wasmos:network/connect{host="api.example"}]
                 │            ← subset of policy menu, narrowed
                 └── expires: ≤ T
                          │
                          │ workload presents
                          ▼
                 fc-admission (guest, in wasmos)
                 ├── verify chain to wasmos anchor
                 ├── check grants ⊆ policy menu (FC-0007 auto)
                 ├── check not expired, not revoked
                 └── return decision to wasmos runtime
```

Audience separation is automatic. Each wasmos deployment (laptop
dev, prod cluster, Cloudflare worker) has its own trust anchor and
publishes its own `wasmos-policy.fc`. A token whose chain terminates
at wasmos-A's anchor doesn't verify against wasmos-B — FC-0006's
bootstrap trust policy already refuses roots signed by anchors it
doesn't hold.

Menu evolution is standard FC lifecycle. Wasmos wants to add a
capability → signs a new `wasmos-policy.fc` → optionally revokes
the old one via FC-0013. FC picks up the new policy cookie and
starts issuing children under it.

## Concrete integration

### fc-admission — the guest component

New crate in the fortunecookie repo:
`runtime/crates/fc-admission-component/`. `cargo-component` cdylib,
target `wasm32-unknown-unknown`. Exports
`wasmos:admission/control@0.1.0`; imports whatever's needed to
resolve the token bytes by digest and to read the trust store.

Shape:

```rust
use bindings::exports::wasmos::admission::control::Guest;
use bindings::wasmos::admission::types::{Decision, WorkloadRequest};
use bindings::wasmos::runtime::types::Capability;

struct Component;

impl Guest for Component {
    fn admit(request: WorkloadRequest) -> Decision {
        // 1. Load wasmos's trust anchor + policy-cookie parent set.
        //    Sourced from host:bootstrap at instantiation time (see § Open questions).
        let trust_store = load_trust_store();

        // 2. Resolve digest → workload-token.fc bytes.
        //    Sourced from host:artifact-fetch (see § Open questions).
        let token_bytes = match fetch_token(&request.digest) {
            Ok(b) => b,
            Err(e) => return Decision::Deny(format!("digest {}: {}", request.digest, e)),
        };

        // 3. Verify. FC does all the interesting work here:
        //    - signature chain: token → fc-issuer → wasmos-policy → wasmos-anchor
        //    - grant intersection: token ⊆ policy menu
        //    - expiry, not-before, revocation, depth
        let now = read_admission_time(&request.metadata);
        let verifier = fc_verify::Verifier::builder()
            .trust_store(trust_store)
            .now(now)
            .build()
            .expect("verifier config");
        let verification = match verifier.verify(&token_bytes) {
            Ok(v) => v,
            Err(e) => return Decision::Deny(format!("verify: {e}")),
        };

        // 4. Project verified grants into wasmos:admission/capability shape.
        //    Not a downcast — the grants were already in wasmos's language
        //    because wasmos wrote the menu. This is an identity projection
        //    that drops fields the admission-time contract doesn't carry
        //    (constraints, expiry, provenance). Those are still enforced —
        //    just enforced INSIDE fc-verify before this point.
        match verification.aggregate_decision() {
            fc_context::Decision::Allow => {
                let caps: Vec<Capability> = verification
                    .grants
                    .iter()
                    .map(|g| Capability {
                        name: g.interface.canonical(),
                        scope: Some(serialize_scope(g)),
                    })
                    .filter(|c| requested_matches(c, &request.requested_caps))
                    .collect();
                Decision::Allow(caps)
            }
            fc_context::Decision::Deny(reason) => Decision::Deny(reason.summary),
            fc_context::Decision::Abstain => {
                Decision::Deny("abstain — no verify component decided".into())
            }
            fc_context::Decision::Challenge(_) => {
                Decision::Deny("challenge decisions not supported at admission".into())
            }
        }
    }
}
```

fc-verify itself doesn't change. The component crate is a thin
adapter: load trust store, fetch bytes, run verify, project result.

### wasmos-side call site

The runtime needs to actually invoke admission — currently nothing
does. New module: `crates/admission/` (or `src/admission.rs`).

```rust
pub struct AdmissionLoader {
    engine: wasmtime::Engine,
    component: wasmtime::component::Component,   // fc-admission.wasm
    linker: wasmtime::component::Linker<AdmissionState>,
}

impl AdmissionLoader {
    pub fn load(engine: &Engine, wasm_path: &Path) -> Result<Self> { ... }

    pub async fn admit(
        &self,
        digest: String,
        requested_caps: Vec<Capability>,
        metadata: Vec<(String, String)>,
    ) -> Result<Decision> {
        let mut store = Store::new(&self.engine, AdmissionState::new());
        let bindings = wasmos_admission::AdmissionWorld::instantiate_async(
            &mut store, &self.component, &self.linker,
        ).await?;
        let request = WorkloadRequest { digest, requested_caps, metadata };
        bindings.wasmos_admission_control().call_admit(&mut store, &request).await
    }
}
```

Workload-instantiation path integration:

```rust
// New: consult admission before instantiating.
let admission = admission_loader.admit(
    digest.clone(), requested_caps.clone(), workload_metadata,
).await?;
let granted_caps = match admission {
    Decision::Allow(caps) => caps,
    Decision::Deny(reason) => return Err(AdmissionRefused(reason).into()),
};
// Executor obligation (per wasmos:admission/control.wit § Executor obligations):
// intersect granted ∩ requested ∩ outer_bound.
let final_caps = intersect(granted_caps, requested_caps, outer_bound);
let workload = load_workload(digest);
let instance = runtime.instantiate(&workload, final_caps)?;
```

The `AdmissionLoader` is agnostic to which admission controller
runs — it works identically for `guest-demo-admission` (the
zero-config default) or fc-admission (opt-in). The choice is a
startup config.

### What wasmos publishes to FC

An operator setting up wasmos+FC produces `wasmos-policy.fc` once,
using an FC issuer SDK (see FC-0007 §Externally-driven issuance,
and FC-0012's `fc-issuer` crate). The policy cookie captures:

- **Grants (the menu):** the caps this wasmos deployment is willing
  to see FC issue tokens for. E.g. `wasmos:storage/read` on any path,
  `wasmos:network/connect` to any host, with whatever constraint
  schemas the deployment supports.
- **`delegate` component (FC-0007 §Delegation-result record):**
  hard-codes `permitted-signers = [fc-issuer-public-key]`,
  `permitted-depth = 2` (or whatever operational policy calls for),
  `permitted-scope-hints = [offline]` (workload tokens are
  independently-signed static artifacts), and any
  `permitted-constraint-additions` the deployment wants to allow.
- **`expires`:** a rotation window (e.g. 90 days). Rotation means
  wasmos re-issues the policy cookie and hands it to FC.

The resulting artifact is fed to FC's issuer runtime. FC now has
the authority (bounded by the menu, the depth, and the expiry) to
issue workload tokens.

## What this design rejects from earlier iterations

- **Downcast at admission time.** FC's rich decision projected onto
  `wasmos:admission/decision::allow(list<capability>)` losing
  expiry, constraints, provenance. Rejected: expiry loss is a
  security regression (workload holds a cap past when FC would have
  revoked it).
- **Thickening `wasmos:admission@0.2.0`.** Adding FC-shaped fields
  to the decision variant. Rejected: pollutes a portable contract
  with implementation-specific fields, and doesn't actually help
  because rich data isn't lost in the chain-of-trust design — it's
  enforced during verify.
- **Publish a separate "capability vocabulary" WIT.** A
  `caps:vocabulary` interface where services advertise their
  capability shapes and FC issuers query them. Rejected: adds a new
  contract (vocabulary signing, version negotiation, discovery
  endpoint, availability tax) to solve a problem FC-0007 already
  solves via `permitted-signers` + grant intersection. The menu IS
  the parent cookie's grant set.

## Open questions

**Digest resolution.** `workload-request.digest` is a string;
fc-admission needs the actual token bytes. Same options as before:

- Add `host:artifact-fetch@0.1.0` — a new WIT package with
  `fn fetch(digest: string) -> result<list<u8>, string>`,
  wasmos-implemented from a configured cache. Recommended.
- Reuse `host:bootstrap` to pre-stage a specific token per
  admission. Rejected: bootstrap is one-shot per component instance.
- Compile tokens into fc-admission.wasm at build time. Rejected as
  scope-limited.

Suggest opening a follow-up ADR (0003) to spec `host:artifact-fetch`.

**Trust store carriage.** fc-admission needs wasmos's trust anchor
(so it can verify the chain terminates there). Options:

- `host:bootstrap` supplies a trust config file at instantiation
  time. Recommended — matches how `guest-demo-admission` reads its
  metadata.
- The wasmos runtime bakes its own anchor into fc-admission.wasm at
  deploy time. Simpler but forces per-anchor builds.
- Metadata-carried trust anchor per request. Rejected — metadata
  bloats and every admission redoes trust construction.

**Clock.** fc-verify needs `now: i64`. `wasmos:admission` doesn't
pass one. Executor-supplied `admission-time` metadata field
(consistent with `wasmos:admission/control.wit` § Executor
obligations §5 TOCTOU).

**Explanation preservation on the wire.**
`wasmos:admission/decision::deny(string)` accepts one line;
fc-verify produces structured `Vec<Explanation>`. Suggest
fc-admission imports a `host:logging` interface (or existing
equivalent) to emit structured explanations wasmos-side, keeping
the wire deny short.

**FC-0007 §Externally-driven issuance is currently a placeholder.**
The wasmos-to-FC integration relies on it, so it needs concrete
minimum-shape guidance in the FC spec. Companion clarification
proposed against FC-0007 in this same commit set.

**Conformance.** FC-0023's fixture corpus covers `fc-verify`
behavioural invariants. fc-admission is a thin adapter over it,
so FC-0023 transitively covers admission behaviour. Add a test
target `runtime/crates/fc-admission-component/tests/` that runs
the corpus through fc-admission and asserts the projected
wasmos:admission decisions match the FC-side decisions.

## Implementation punch list

Bounded, ordered. Each is a separate PR.

**FC side:**

1. `runtime/crates/fc-admission-component/` — new cargo-component
   cdylib crate. Vendored WIT deps for `wasmos:admission`,
   `wasmos:runtime`, `host:artifact-fetch`. Drift-check mirrors
   wasmos's `scripts/check-wit-drift.sh`.
2. Implement `Guest::admit`: load trust store (host:bootstrap),
   fetch token (host:artifact-fetch), run fc-verify, project.
3. Test target — feed FC-0023 fixtures, assert projected decisions
   match `fc-verify` reference.
4. FC-0025 (Reference) — "FortuneCookie chain-of-trust integration
   for wasmos:admission." Formalises the ADR on the FC side.
   Cross-references this ADR.
5. FC-0007 clarifications — §Application example (service-root
   delegating to an issuer service) + flesh out §Externally-driven
   issuance with minimum-artifact shape. Non-normative.

**wasmos side:**

6. `wit/deps/artifact-fetch/` — new `host:artifact-fetch@0.1.0`
   package.
7. `crates/admission/` (new) — `AdmissionLoader`.
8. Workload-instantiation path integration — thread admission
   invocation, enforce the three-way intersection from
   `wasmos:admission/control.wit` § Executor obligations.
9. `examples/fc-admission-demo/` — end-to-end: operator issues
   `wasmos-policy.fc`, FC re-issues a workload token, wasmos runs
   fc-admission, workload starts.
10. `docs/adr/0003-artifact-fetch-interface.md` (proposed) if the
    `host:artifact-fetch` shape warrants its own ADR.

**Cross-repo / operational:**

11. Distribution channel for fc-admission.wasm — GH Releases from
    fortunecookie, `WASMOS_FIXTURE_ROOT`-style env override for local
    dev, or an `fc-admission-wasm` binary cargo crate.
12. Operator tooling for producing `wasmos-policy.fc` — an
    `fc-issuer` CLI subcommand (`fc issue policy --for wasmos ...`)
    that takes a wasmos anchor key + a menu spec and emits the
    cookie.

## Alternatives considered

**Downcast at admission time (previous version of this ADR).**
Lossy projection at the admission seam. Rejected — expiry loss
alone makes this insecure.

**Thicken `wasmos:admission@0.2.0`.** Grow the decision variant
to carry FC-shaped structured data (either as opaque bytes or
typed fields). Rejected — pollutes a portable contract, and the
chain-of-trust design makes the thickening unnecessary because
rich fields are enforced during verify, not at the admission
wire.

**Publish a `caps:vocabulary` WIT.** Services advertise their
capability shapes via a discovery interface FC issuers query.
Rejected — the delegation model already carries this information
via `permitted-signers` + grant intersection. Adding a separate
vocabulary contract duplicates the mechanism.

**Run fc-verify inline in the wasmos host process (no
fc-admission.wasm).** Simpler wiring, worse trust boundary — a
compromised verifier touches the runtime's own address space.
Rejected on trust-boundary grounds.

**Compile fc-verify with a hard-coded trust store, no host
imports.** Simplest deployment; unusable for multi-tenant or
rotating-anchor deployments. Rejected as scope-limited.
