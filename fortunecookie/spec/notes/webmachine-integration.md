# Consumer integration note: WebMachine

**Not an RFC** — external-consumer input from the WebMachine project. Fortunecookie contributors may treat this as a use-case data point that informs design decisions in FC-0004, FC-0007, FC-0010, FC-0012, and possibly a future RFC on the attenuation broker.

**Date:** 2026-07-17

**From:** [WebMachine](https://github.com/tegmentum/v86) — a distributed capability-based OS built on wasmtime component-model runtimes.

**Summary:** WebMachine has retired its previous WebAuthn-based capability layer and adopted fortunecookie as its executable-grant substrate. This note enumerates the pieces WebMachine needs from fortunecookie, the pieces WebMachine offers to contribute upstream, and a concrete WIT sketch for an `attenuation-broker` interface. Cross-referenced from WebMachine's integration design doc at `~/git/v86/docs/webmachine-capability-integration.md`.

## 1. Context — what WebMachine is doing with fortunecookie

WebMachine hosts wasmtime component-model cells across a fleet of `execd` daemons under the authority of a `controld` control plane. Users authenticate to `controld` via a separate passkey-server crate (WebAuthn-based user login). Each admitted cell holds a capability grant that mediates what it can do — talk to external services, read admitted artifacts, spawn sub-cells, etc.

WebMachine previously implemented that grant layer as a bespoke `WebauthnBroker` WIT contract with two modes (DeviceKey and UserConsent). The design was fundamentally mismatched: WebAuthn is a user-authentication protocol, not a capability-distribution protocol. It lacks delegation, scoping, third-party discharge, and composable attenuation — all of which WebMachine needs.

WebMachine's mental reframing: the system is a distributed operating system, and capabilities need cryptographic identities. Fortunecookie is the direct fit — executable grants under monotone attenuation with content-addressed identity, composable delegation, and out-of-band revocation. Nothing else in the space (macaroons, biscuits, UCANs, ZCAPs) matches wasmtime as cleanly as "the grants themselves are wasm components running on the same engine that runs the workload."

WebMachine's adoption is a clean break — the entire WebAuthn-broker layer (~15,000 LoC across a `webmachine-webauthn` crate, a `webmachine-runtime` crate, and integration tests) has been deleted. Only the user-authentication layer (`passkey-server`, extracted to its own crate) survived. WebMachine is now designing the fortunecookie integration from a clean slate.

## 2. What WebMachine needs from fortunecookie

Ordered by blocking-ness for WebMachine's implementation:

### 2.1 `fc-runtime` crate (Phase 6 wasmtime instantiation)

Currently absent from `runtime/`. `fc-verify` explicitly stops at Phase 5 (execution-graph build). WebMachine cannot verify cookies end-to-end without a reference runtime that instantiates verifier components under wasmtime.

WebMachine will contribute this crate — see §3.1.

### 2.2 Cryptographic `SignatureTable::verify`

`fc-verify/src/lib.rs:55-60` currently returns `NotYetImplemented`. Only structural principal matching happens today. WebMachine can accept a stub during early prototyping but not for any production shipping.

WebMachine will contribute a minimal ed25519 implementation via `ed25519-dalek` (already transitively in `Cargo.lock`).

### 2.3 A real `Signer` trait implementation example

Only `StubSigner` ships in test code. WebMachine's `controld` will implement `ControldEd25519Signer` wrapping its existing `ed25519_dalek::SigningKey`, but a reference impl (or documentation) upstream would give consumers a shape to follow.

WebMachine offers to contribute an `Ed25519Signer` reference impl to `fc-signature` or a sibling crate.

### 2.4 At least one broker Rust impl

WIT contracts under `wit/broker/` are complete; no Rust impl of any broker exists. Blocking for any cell that needs the mediated capabilities the WIT describes.

WebMachine will need `http-broker`, `filesystem-broker`, and several WebMachine-specific brokers. WebMachine offers to contribute a reference `http-broker` impl upstream.

### 2.5 `attenuation-broker` WIT

Currently absent from `wit/broker/`. WebMachine's cells will call this when spawning sub-tools or delegating to sub-cells; a stable upstream WIT prevents fragmentation across consumers.

WebMachine proposes a specific shape — see §3.2 and Appendix A.

### 2.6 Revocation transport

Schema shipped (`wit/revocation/types.wit`), plumbing planned. WebMachine will publish `.fcrev` sets from `controld` via `GET /v1/revocations/latest` polled by `execd`. WebMachine offers to contribute the client-side polling loop to `fc-revocation`.

### 2.7 Registry population conventions

Verifier components (policy modules — `verify-baseline`, `verify-time-window`, etc.) need to be authored, published by digest, and referenced by every cookie manifest. Fortunecookie has no convention yet for where these come from. WebMachine will ship a `webmachine-policy-components/` directory of curated components; a fortunecookie convention on where consumers should publish policy components (and what a reasonable baseline set looks like) would be useful.

## 3. What WebMachine offers to contribute upstream

WebMachine's stance: contribute upstream first, avoid divergence. WebMachine's own tree will consume fortunecookie as a path or git dependency and will not fork.

### 3.1 `fc-runtime` crate

Proposed scope for the crate:

- Store construction with a wasmtime `Engine` configured for component model + async (`Config::async_support(true)`, `Config::wasm_component_model(true)`)
- Verifier-world imports plumbed: `context`, `evidence/signatures`, `authorization/grants`, WASI baseline (`wasi:clocks/wall-clock`, `wasi:clocks/monotonic-clock`, `wasi:random/random` at `0.2.6`), `fortunecookie:broker/audit`
- Per-instance capability imports declared in the manifest, wired via a caller-provided broker registry (an `Arc<dyn BrokerRegistry>` trait)
- Execution-graph driver: traverses `Verification::graph::verify_order` (topological batches), runs each batch concurrently on a `tokio::JoinSet`, aggregates `Decision` values per FC-0005 rules
- Decision aggregation: any `deny(reason)` → deny with reason; all `allow` or `abstain` → allow; any `challenge` → surface to caller, retry once caller satisfies
- Panic containment: each verifier component's execution is wrapped in `AssertUnwindSafe.catch_unwind()` — verifier components are untrusted policy code and MUST NOT tear down the host
- A `ComponentCache` for compiled `wasmtime::component::Component`s, keyed on `(SHA-256 wasm bytes, engine fingerprint)`. Sidecar `.cwasm` files under a configurable cache dir for cold-start amortization
- Public API sketch (subject to fortunecookie's review):
  ```rust
  pub struct Runtime {
      engine: wasmtime::Engine,
      component_cache: Arc<ComponentCache>,
  }

  impl Runtime {
      pub fn new(engine: wasmtime::Engine) -> Self;

      pub async fn execute(
          &self,
          verification: &Verification,
          brokers: Arc<dyn BrokerRegistry>,
          audit: Arc<dyn AuditSink>,
      ) -> Result<ExecutionOutcome, RuntimeError>;
  }

  pub trait BrokerRegistry: Send + Sync {
      fn resolve(&self, interface: &str) -> Option<Arc<dyn BrokerFactory>>;
  }

  pub enum ExecutionOutcome {
      Allow { effective_grants: Vec<Grant>, evidence: EvidenceBag },
      Deny { reason: String, component: [u8; 32] },
      Challenge { challenge: Challenge, retry_token: RetryToken },
  }
  ```

Coordination request: WebMachine will open a discussion (`spec/notes/fc-runtime-api-proposal.md` or wherever fortunecookie prefers) with a proposed public API before writing significant code. Iterative design preferred over a large PR.

### 3.2 `attenuation-broker` WIT

See Appendix A for the full WIT sketch. Sibling of `audit`, `http-broker`, etc. under `fortunecookie:broker@0.1.0`.

Design highlights:
- Single function: `attenuate(parent, additional-constraints, scope-hint) -> result<list<u8>, attenuation-error>`
- `scope-hint` enum expresses caller intent (`in-graph`, `same-host`, `cross-host`, `offline`); broker registry picks an impl whose capabilities match
- `attenuation-error` covers six failure modes (parent-not-permitted, strategy-unavailable, non-monotone, parent-expired, parent-revoked, broker-error)
- No `revoke` (revocation is asymmetric, out-of-band via `.fcrev`)
- No `verify` (verification is a Verifier concern, not a broker concern)
- `list<u8>` return keeps WIT stable across cookie-envelope evolution

WebMachine will ship three impls, all consumers of the same upstream WIT:
- `CompositionAttenuationBroker` — in-process no-signing composition (Pattern I/II)
- `ControldRoundTripAttenuationBroker` — network hop to controld (Pattern III standalone cookies)
- `CellScopedSignerAttenuationBroker` — null impl day one, real impl deferred until usage data justifies it

Coordination request: WebMachine can PR the WIT + brief spec once fortunecookie agrees on the shape and package placement.

### 3.3 Reference `http-broker` Rust impl

WebMachine will contribute a reference `fortunecookie:broker/http-broker` implementation upstream. Concrete shape TBD, but the intent is to give fortunecookie a working reference so future consumers have a template.

### 3.4 `fc-revocation` polling client

Client-side polling loop for `.fcrev` transport — periodic HTTP GET against a caller-configured URL, signature verification against a trusted-signer set, in-memory cache with expiry. WebMachine's `execd` needs this and will contribute upstream.

### 3.5 Ed25519 crypto in `fc-signature`

Minimal `ed25519-dalek`-backed implementation of the `SignatureTable::verify` stub. Small change, unblocks trust for every fortunecookie consumer.

## 4. Design proposals from WebMachine

Three architectural principles WebMachine is baking in that may be worth reflecting in the fortunecookie RFCs:

### 4.1 Trusted-signer set is a set, never a singleton

`Verifier::builder().trusted_signer(...)` already accepts multiple calls — good. WebMachine asks that no fortunecookie doc or code path assume "one signer per verifier." Specifically, examples in FC-0006 currently show single-signer usage; WebMachine will consume fortunecookie in configurations where the set may include:

- Root controld ed25519 key
- (later) Per-cell scoped ephemeral signers for cross-host delegation
- (later) Peer-execd co-signers for federated deployments

A worked example in FC-0006 showing multi-signer verifier construction and the intended trust semantics would help.

### 4.2 The `delegate` role's return type is a list, not a value

FC-0007 §Composition describes attenuation via composed manifests. The `delegate.delegate(ctx) -> delegation-result` currently returns a single delegation record. WebMachine's use case wants `permitted_signers` to be a *list* — a parent manifest should be able to permit multiple downstream signers (controld itself, a scoped ephemeral key, a peer execd) simultaneously.

Proposal for a future FC-0007 revision:

```wit
record delegation-result {
    permitted-signers: list<principal>,          // list, not single
    permitted-constraint-additions: list<constraint>,
    permitted-depth: u32,
    permitted-scope-hints: list<scope-hint>,     // matches attenuation-broker
    // ... existing fields ...
}
```

Making this a list from day one avoids a schema break later.

### 4.3 Revocation entries carry cookie-id OR signer-id OR signer-key from day one

FC-0013 already defines all three variants in `wit/revocation/types.wit`. WebMachine asks that the reference `.fcrev` transport (whichever RFC ships it — currently unresolved per FC-0013 §337 open questions) handle all three from the initial publisher / consumer implementation, even if publishers initially only emit cookie-id revocations.

Reason: extending a wire schema later is often impossible; consumers built against a cookie-id-only transport can't be retrofitted to accept signer-key revocations without breaking their trust model. Ship the full schema on the wire; publishers can start narrow.

## 5. Non-goals for WebMachine's integration

Called out here so fortunecookie contributors know what pressures WebMachine is *not* applying:

- WebMachine has no cross-organization federation use case in the near term.
- WebMachine has no hardware attestation (TPM/Nitro) requirement in the near term. `evidence/attestation` remains fortunecookie-driven.
- WebMachine has no offline / air-gapped cookie-verification requirement in the near term.
- WebMachine's initial deployment topology is a single controld + N execds under one operator; multi-controld HA is a later concern.

These may become concerns; if fortunecookie's design has natural affinity for them, WebMachine is happy to consume, but WebMachine is not driving the design toward them.

## 6. Coordination

WebMachine will:

- Track fortunecookie's Draft RFCs and provide feedback on any that intersect the integration surface.
- Pin fortunecookie to a specific git SHA in `Cargo.toml`; plan quarterly rebases.
- Contribute the artifacts listed in §3 as PRs (or note-and-issue where fortunecookie's process differs).
- Update this note (or open a new one) if WebMachine's requirements change materially.

Preferred coordination shape: fortunecookie project chooses. WebMachine can work via GitHub issues, PRs, this notes/ directory, or a shared design doc — whatever fits the project's norms.

Contact for WebMachine-side questions: see `~/git/v86/README.md`.

## 7. References

- WebMachine's integration design doc: `~/git/v86/docs/webmachine-capability-integration.md` (this note is the fortunecookie-side complement)
- WebMachine's `passkey-server` crate: `~/git/passkey-server/` (user auth; unchanged by this integration)
- Fortunecookie RFCs most relevant: FC-0004 (WIT interfaces), FC-0007 (delegation), FC-0009 (grant model), FC-0010 (capability broker), FC-0012 (reference runtime)
- Fortunecookie survey WebMachine ran (informed this note): summarized in `~/git/v86/docs/webmachine-capability-integration.md` §1-2

---

## Appendix A — proposed `fortunecookie:broker/attenuation-broker` WIT

Draft for co-design with the fortunecookie project. To be added as a sibling of `audit`, `http-broker`, etc. under `wit/broker/`.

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

### Design notes

- **No `revoke` function** — revocation is asymmetric (only issuers revoke) and out-of-band via `.fcrev`. A guest attenuating downward has no revocation authority over its own descendants beyond letting them expire.
- **No `verify` function** — verification is a `Verifier` concern, not a broker call. Brokers produce cookies; verifiers consume them.
- **`scope-hint` is advisory** to the broker registry, not a binding constraint on the resulting cookie. The `delegate` role in the parent enforces what's actually permitted; scope-hint just picks which impl gets called first.
- **`list<u8>` return** keeps the WIT stable across cookie-envelope evolution. A later `envelope@0.2.0` doesn't change this WIT.
- **`in-graph` is the fastpath** — no cryptography, purely composition; the returned bytes reference the parent by cookie-id and can only be verified within the same execution graph. This is the common case for cells spawning sub-tools; keeping it zero-cost is important.
- **`cross-host` and `offline` require signing** — the receiver has no access to the caller's execution context, so the returned cookie MUST be independently verifiable.
