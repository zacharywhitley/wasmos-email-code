//! FortuneCookie wasmtime-backed executor — FC-0004 verifier ABI.
//!
//! Normative references:
//!
//! * FC-0004 § Verifier world — `verify: func(c: borrow<ctx>) -> decision`.
//! * FC-0005 § Phase 6 — Execute the authorization graph.
//! * FC-0010 § Instantiation models — the model this crate implements
//!   the runtime slice of; broker-driven capability materialisation is
//!   still deferred (§ Scope).
//!
//! ## What this crate does
//!
//! The bindgen macro consumes the canonical FC-0004 WIT slice from
//! the workspace `wit/core/` package (`fortunecookie:core@0.1.0`).
//! There is no crate-local copy — every runtime, guest, and tool
//! reads the same normative source.
//!
//! [`WasmtimeExecutor::execute`] takes an [`fc_verify::Verification`]
//! (envelope framed, signature table parsed, manifest canonically
//! parsed, graph built, components resolved — FC-0005 Phases 1..5
//! complete) and runs its Verify nodes as WebAssembly Components
//! targeting the FC-0004 `verifier` world:
//!
//! 1. Compile each [`fc_manifest::ComponentRole::Verify`] component's
//!    resolved bytes into a [`wasmtime::component::Component`].
//! 2. Instantiate the component in an isolated [`wasmtime::Store`]
//!    using a [`wasmtime::component::Linker`] pre-configured with:
//!    * The FortuneCookie `fortunecookie:core/context` interface — a
//!      host-owned `ctx` resource exposing `self-name`, `cookie-id`,
//!      `delegation-chain`, `now`, `get`, `all`, `config`, `log`.
//!    * The synchronous [`wasmtime_wasi`] WASI baseline — components
//!      may import `wasi:clocks/wall-clock`, `wasi:clocks/monotonic-clock`,
//!      `wasi:io/poll`, and `wasi:random/random` without additional wiring.
//!      `monotonic-clock`'s `subscribe-instant` / `subscribe-duration`
//!      return a pollable whose resource identity is shared with
//!      wasmtime-wasi's own `add_to_linker_sync` registration — the
//!      bindgen `with:` map aliases both `wasi:io/poll` and
//!      `wasi:clocks/monotonic-clock` onto wasmtime-wasi's canonical
//!      modules so guests observe a single, consistent resource table.
//!    * The FortuneCookie sibling-package imports
//!      `fortunecookie:evidence/signatures` and
//!      `fortunecookie:authorization/grants` — wired against the
//!      [`fc_signature::SignatureTable`] parsed at admission and the
//!      effective grants materialised by the configured
//!      [`fc_runtime::GrantProvider`] (defaults to
//!      [`fc_runtime::EmptyGrantProvider`], which surfaces an empty
//!      grant set to the guest).
//! 3. Call the exported `fortunecookie:core/verify.verify` function,
//!    passing a borrowed [`Ctx`] handle.
//! 4. Lift the returned [`fc_context::Decision`] back into Rust and
//!    aggregate it with the other Verify results via
//!    [`fc_context::aggregate_decision`].
//!
//! ## Scope — what is deliberately NOT here
//!
//! * **Phase 6 + FC-0009 role exports run advisorily.** After the
//!   Verify pass, the executor iterates the graph's `produce_order` /
//!   `explain_order` / `delegate_order` / `authorize_order` and calls
//!   any guest that exports the matching `fortunecookie:core/*` or
//!   `fortunecookie:authorization/authorizer` interface. Outputs land
//!   on [`fc_runtime::RuntimeResult::produced_attributes`],
//!   [`fc_runtime::RuntimeResult::explanations`],
//!   [`fc_runtime::RuntimeResult::delegations`], and
//!   [`fc_runtime::RuntimeResult::grants`] respectively. A role
//!   failure — `result::err` from produce/explain/delegate, or
//!   `authorize-result::deny` from authorize — is appended to
//!   `explanations` and does **not** disturb
//!   [`fc_runtime::RuntimeResult::decision`] (FC-0005 § Phase 6 and
//!   FC-0009 § Authorize dispatch are both advisory at the executor
//!   layer; a Deny from an `authorize` component still surfaces
//!   because the aggregation stage projects it onto a synthetic
//!   verify denial through the `verify_order` filter).
//! * **No capability materialisation.** FC-0010's broker integration —
//!   turning [`fc_broker::RequestedGrant`]s into typed host resources
//!   linked into the guest's import set — is out of scope here.
//! * **No CPU / memory limits.** The scaffold does not install
//!   [`wasmtime::ResourceLimiter`] or gas metering. Long-running
//!   guests will loop indefinitely.
//! * **Advisory `log`.** The `ctx.log` sink drops every message. A
//!   follow-on pass will forward these to the audit pipeline.
//! * **No `wasi:cli` / `wasi:filesystem` / `wasi:sockets`.** Only the
//!   deterministic clocks + random baseline is linked. Sockets and
//!   filesystem would require FC-0010 broker plumbing to grant.
//!
//! ## Sibling-package imports — implemented
//!
//! `fortunecookie:evidence/signatures` reads directly from the
//! [`fc_signature::SignatureTable`] already parsed by
//! [`fc_verify::Verification`]. Every method — `list`, `info`,
//! `get-signature`, `get-protected-header`, `get-signed-payload`,
//! `get-signed-digest`, `get-evidence`, `get-external-aad` — returns
//! real data.
//!
//! `get-signed-digest` recognises the IANA hash-name registry (RFC
//! 6920 §5) for the SHA-2 (`sha-256`, `sha-384`, `sha-512`) and SHA-3
//! (`sha3-256`, `sha3-384`, `sha3-512`) families. The dashed form is
//! the canonical key; the un-dashed alias (`sha256`, `sha384`,
//! `sha512`) is accepted for signers that follow the OpenSSL / JOSE
//! convention. Unknown names return an `Err` whose text enumerates the
//! supported set inline.
//!
//! `get-evidence(id)` returns, in this order:
//!
//! 1. A host-generated `fc.verified` marker whose `data` is a
//!    single-byte flag (`0x01` for verified, `0x00` for
//!    structural-only trust).
//! 2. Every `fc_signature::EvidenceEntry` parsed off the underlying
//!    `COSE_Signature` protected header, in the exact wire order
//!    fc-signature preserved — `x5chain`, `rekor-inclusion`,
//!    `tpm-attestation`, or `cose-header-<N>` for unrecognised
//!    numeric labels.
//!
//! `fortunecookie:authorization/grants` reads the effective grant set
//! the executor's [`fc_runtime::GrantProvider`] returned for the
//! current cookie id. The default provider is
//! [`fc_runtime::EmptyGrantProvider`] — every guest observes an empty
//! grant table until an embedder installs a real provider via
//! [`WasmtimeExecutor::with_grant_provider`]. Broker-driven typed
//! resource materialisation (turning grants into wasi:filesystem /
//! wasi:http handles) remains out of scope here; that's FC-0010's job.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::sync::Arc;

use fc_broker::{EffectiveGrant, RequestedGrant};
use fc_broker_registry::BrokerRegistry;
use fc_context::{aggregate_decision, Attribute, Decision, Explanation};
use fc_manifest::{ComponentDecl, ComponentRole, Manifest, Principal};
use fc_principal_resolver::PrincipalResolverRegistry;
use fc_runtime::{DelegationResult, EmptyGrantProvider, GrantProvider, RuntimeResult};
use fc_signature::SignatureTable;
use fc_verify::Verification;
// ADR-0029 §Slice-4b — sha2/sha3 hashing for get-signed-digest and
// the Algorithm variant moved to fc-runtime-host's SignaturesHost.
use thiserror::Error;

use wasmtime::component::{Component, InstancePre, Linker, ResourceTable};
use wasmtime::{Engine, Store};

// ---------------------------------------------------------------------------
// Store data — WASI baseline only
// ---------------------------------------------------------------------------
//
// ADR-0029 §Slice-6 — `wasmtime::component::bindgen!` is fully retired.
// Every guest-facing interface (grants, registry, signatures, context)
// installs through `crate::wasmos_install`; the ctx resource state
// (cookie id, delegation chain, wall clock, framing, per-component
// name + config) now lives on `fc_runtime_host::CtxHost` rather than
// on the wasmtime Store data. All that remains here is the WASI
// baseline plumbing `wasmtime_wasi::p2::add_to_linker_sync` requires.

/// Host state stored in the wasmtime [`wasmtime::Store`] for every
/// Verify invocation. Post-Slice-6 this only carries what
/// `wasmtime_wasi::WasiView` demands: a resource table (used by the
/// wasi-io poll surface and any other resource-declaring WASI import
/// the guest reaches for) and a WASI context. All FortuneCookie
/// sibling-package state lives on `fc-runtime-host` (registered
/// against the linker through the wasmos sync-bridge path).
pub struct WasmtimeHost {
    /// Resource-table backing the WASI poll surface and any other
    /// resource-declaring WASI import the guest reaches for.
    table: ResourceTable,
    /// WASI baseline (clocks + random) — configured via
    /// [`wasmtime_wasi::WasiCtxBuilder`] once per Verify.
    wasi_ctx: wasmtime_wasi::WasiCtx,
}

impl WasmtimeHost {
    /// Construct a fresh host state for one Verify invocation.
    fn new() -> Self {
        Self {
            table: ResourceTable::new(),
            wasi_ctx: wasmtime_wasi::WasiCtxBuilder::new().build(),
        }
    }
}

impl wasmtime_wasi::WasiView for WasmtimeHost {
    fn ctx(&mut self) -> wasmtime_wasi::WasiCtxView<'_> {
        wasmtime_wasi::WasiCtxView {
            ctx: &mut self.wasi_ctx,
            table: &mut self.table,
        }
    }
}

// ---------------------------------------------------------------------------
// Public errors
// ---------------------------------------------------------------------------

/// Errors surfaced by [`WasmtimeExecutor::new`], [`WasmtimeExecutor::with_config`],
/// and [`WasmtimeExecutor::execute`]. Each variant maps to a concrete
/// FC-0005 Phase 6 failure class or a wasmtime-runtime failure.
#[derive(Debug, Error)]
pub enum WasmtimeExecutorError {
    /// The wasmtime engine failed to accept the configuration, or
    /// component compilation / instantiation / call failed. The `String`
    /// is wasmtime's rendered diagnostic — [`wasmtime::Error`] does not
    /// implement [`core::error::Error`] (see the type's own docs on
    /// trait-coherence trade-offs), so we cannot wrap it directly with
    /// `#[from]`. Stringifying loses the error chain but keeps this
    /// error `Send + Sync + 'static` without a `Box<dyn Error>` layer.
    #[error("wasmtime: {0}")]
    Wasmtime(String),

    /// The component's bytes did not parse as a valid Component-Model
    /// component. Distinct from [`Self::Wasmtime`] so callers can tell
    /// "guest-supplied bytes are malformed" from "the runtime itself
    /// failed".
    #[error("component parse: {0}")]
    ComponentParse(String),

    /// A component in the manifest declares a role the scaffold does
    /// not implement yet (see the module docs § Scope). The payload
    /// carries the component's `component-decl.name`.
    #[error("unsupported role for component `{0}`: only Verify is implemented today")]
    UnsupportedRole(String),

    /// A guest trap during execution. The `String` is wasmtime's
    /// diagnostic — usually a wasm-level stack trace plus a trap code.
    #[error("execution trap: {0}")]
    Trap(String),

    /// The manifest references a component id whose bytes were not
    /// resolved in [`fc_verify::Verification::components`]. Reachable
    /// only if the caller hands in a hand-built [`Verification`] with a
    /// mismatched components map; [`fc_verify::Verifier::verify`]
    /// upholds the invariant that every declared component id has an
    /// entry.
    #[error("component bytes missing for `{0}`")]
    MissingComponentBytes(String),

    /// A guest opted into `produce`, `explain`, `delegate`, or
    /// `authorize` and its export returned the `Err` (or
    /// `authorize-result::deny`) branch of its return type. Distinct
    /// from [`Self::Wasmtime`] and [`Self::Trap`] so callers can tell
    /// "the guest structurally failed and told us why" (this variant)
    /// from "the guest crashed" ([`Self::Trap`]) or "wasmtime itself
    /// failed" ([`Self::Wasmtime`]). The carried [`Explanation`] is
    /// the exact rationale the guest returned.
    #[error("guest returned an explanation: {}", .0.summary)]
    GuestExplanation(Explanation),

    /// A guest returned a `component-id` (surfaced as `list<u8>` at the
    /// WIT layer) whose length is not the FC-0002 canonical 32 bytes.
    /// FC-0009 § Component id length pins the SHA-256-shaped id at
    /// exactly 32 bytes; silently truncating or zero-padding on the
    /// runtime boundary would erase provenance. The `role` names the
    /// guest export that produced the malformed id
    /// (`"delegate.additional-components"` /
    /// `"authorize.requested-grant"`).
    #[error("component id length mismatch in {role}: expected {expected} bytes, got {actual}")]
    ComponentIdMismatch {
        /// Canonical FC-0002 length (currently 32).
        expected: usize,
        /// Length the guest actually returned.
        actual: usize,
        /// The guest export that surfaced the malformed id.
        role: &'static str,
    },
}

// ---------------------------------------------------------------------------
// The executor
// ---------------------------------------------------------------------------

/// Wasmtime-backed executor for FC-0004 Verify components.
///
/// Construct with [`Self::new`] (default synchronous [`wasmtime::Config`])
/// or [`Self::with_config`] and call [`Self::execute`] against an
/// [`fc_verify::Verification`].
///
/// The engine is stored by value — [`wasmtime::Engine`] is designed as
/// a long-lived, shareable handle. A single [`WasmtimeExecutor`] can be
/// reused across many verifications; the [`wasmtime::Store`] for each
/// component instantiation is fresh per call.
pub struct WasmtimeExecutor {
    engine: Engine,
    now: i64,
    grant_provider: Arc<dyn GrantProvider>,
    /// FC-0015 broker registry — the interface-id → broker index the
    /// runtime hands to every wasmtime `Store` it opens (see
    /// [`WasmtimeHost::broker_registry`]). Defaults to an empty
    /// registry so today's callers (which hand-inject brokers) are
    /// unaffected; embedders opt in by calling
    /// [`WasmtimeExecutor::with_broker_registry`].
    ///
    /// Registration and grant provision are deliberately orthogonal:
    /// the registry answers "which broker owns this interface-id?"
    /// while the [`GrantProvider`] answers "which grants does this
    /// cookie carry?". Wave 5 lands the registry injection; a future
    /// wave will route dynamic-acquisition Host impls through it.
    broker_registry: Arc<BrokerRegistry>,
    /// FC-0021 principal-resolver registry — the start-up seam
    /// embedders use to hand the runtime a resolver set they built
    /// (typically pre-populated with a
    /// [`fc_principal_resolver_pkcs11::Pkcs11Resolver`] plus the
    /// default did:web / did:key / spiffe / opaque resolvers). The
    /// executor itself never runs a verifier — the caller consumes
    /// this handle to seed
    /// [`fc_verify::VerifierBuilder::with_principal_resolver_registry`]
    /// alongside the executor, so both surfaces observe the same
    /// registry without the embedder passing it twice.
    ///
    /// `None` by default: absent registry means verify uses only
    /// [`fc_verify::VerifierBuilder::trusted_signer_key`] as today.
    principal_resolver_registry: Option<Arc<PrincipalResolverRegistry>>,
    /// FC-0029 §22 optional wake-registry / manager handle.
    ///
    /// When present, [`prepare_pre`](Self::prepare_pre) installs
    /// `fortunecookie:authorization-request/requests@0.1.0` onto
    /// the linker via
    /// [`crate::wasmos_install::install_requests_via_wasmos`], so
    /// a guest that imports the interface can `authorize` /
    /// `submit-fact` / `cancel` / `expire` / `get-state` /
    /// `wait-for-terminal` against the shared
    /// [`fc_authz_manager::AuthorizationRequestManager`] the
    /// [`WakingManager`] wraps.
    ///
    /// `None` by default — pre-FC-0029 callers see no behavioural
    /// change. Embedders opt in via
    /// [`Self::with_waking_manager`].
    waking_manager: Option<Arc<fc_authz_wasi::WakingManager>>,
}

impl std::fmt::Debug for WasmtimeExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WasmtimeExecutor")
            .field("now", &self.now)
            .field("grant_provider", &"<dyn GrantProvider>")
            .field(
                "broker_registry_known",
                &self.broker_registry.known_interfaces().len(),
            )
            .field(
                "principal_resolver_registry",
                &self
                    .principal_resolver_registry
                    .as_ref()
                    .map(|_| "<PrincipalResolverRegistry>"),
            )
            .finish_non_exhaustive()
    }
}

impl WasmtimeExecutor {
    /// Construct an executor with wasmtime's default synchronous
    /// [`wasmtime::Config`].
    ///
    /// # Errors
    ///
    /// [`WasmtimeExecutorError::Wasmtime`] if wasmtime rejects the
    /// default configuration on this host.
    pub fn new() -> Result<Self, WasmtimeExecutorError> {
        Self::with_config(wasmtime::Config::new())
    }

    /// Construct an executor from a caller-supplied [`wasmtime::Config`].
    ///
    /// # Errors
    ///
    /// [`WasmtimeExecutorError::Wasmtime`] if wasmtime rejects the
    /// configuration.
    pub fn with_config(config: wasmtime::Config) -> Result<Self, WasmtimeExecutorError> {
        let engine =
            Engine::new(&config).map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        Ok(Self {
            engine,
            now: 0,
            grant_provider: Arc::new(EmptyGrantProvider::new()),
            // Default to an empty registry — callers that never
            // registered a broker still get a valid handle to thread
            // into every wasmtime `Store`. Registration is opt-in via
            // [`Self::with_broker_registry`].
            broker_registry: Arc::new(BrokerRegistry::new()),
            // No principal-resolver registry by default — verify uses
            // only [`fc_verify::VerifierBuilder::trusted_signer_key`]
            // unless the embedder explicitly opts in via
            // [`Self::with_principal_resolver_registry`].
            principal_resolver_registry: None,
            // No FC-0029 waking manager by default — guests that
            // import authorization-request/requests need an opt-in
            // via [`Self::with_waking_manager`].
            waking_manager: None,
        })
    }

    /// Set the wall-clock timestamp surfaced to guests through
    /// `ctx.now()`. Defaults to `0`.
    pub fn with_now(mut self, now: i64) -> Self {
        self.now = now;
        self
    }

    /// Install a [`GrantProvider`]. The executor consults it once per
    /// Verify invocation to assemble the effective grant set the guest
    /// observes through `fortunecookie:authorization/grants`.
    ///
    /// Defaults to [`EmptyGrantProvider`] — a guest with no broker
    /// wiring configured sees an empty grant table but does not trap.
    pub fn with_grant_provider(mut self, provider: Arc<dyn GrantProvider>) -> Self {
        self.grant_provider = provider;
        self
    }

    /// Install a [`BrokerRegistry`] per FC-0015 § Migration path.
    ///
    /// The executor stores the registry on every wasmtime `Store` host
    /// state it opens (see [`WasmtimeHost::broker_registry`]) so future
    /// Host impls can discover the concrete broker for an
    /// [`EffectiveGrant`]'s interface without threading it through the
    /// call site.
    ///
    /// This method is **additive**: it does not replace the existing
    /// [`GrantProvider`] surface. Broker registration and grant
    /// provision are orthogonal concerns — the registry answers "which
    /// broker owns this interface-id?" while the provider answers
    /// "which grants does this cookie carry?".
    ///
    /// Defaults to an empty [`BrokerRegistry`]; a fresh executor still
    /// exposes a valid registry handle to its Host impls.
    pub fn with_broker_registry(mut self, registry: Arc<BrokerRegistry>) -> Self {
        self.broker_registry = registry;
        self
    }

    /// A shared reference to the executor's configured
    /// [`BrokerRegistry`].
    ///
    /// Handy for embedders that want to sanity-check the wired-up
    /// broker set at start-up ("did all my expected interfaces get
    /// registered?") without cloning the [`Arc`]. Tests use this to
    /// assert the registry survives through [`Self::with_broker_registry`]
    /// and is threaded into the wasmtime Store.
    pub fn broker_registry(&self) -> &Arc<BrokerRegistry> {
        &self.broker_registry
    }

    /// Install an FC-0021 [`PrincipalResolverRegistry`] — the
    /// start-up seam embedders use to hand the runtime a resolver
    /// set they built at boot (typically pre-populated with a
    /// [`fc_principal_resolver_pkcs11::Pkcs11Resolver`] plus the
    /// default did:web / did:key / spiffe / opaque resolvers).
    ///
    /// The executor itself never runs a verifier; the handle stashed
    /// here is what an embedder pulls back out via
    /// [`Self::principal_resolver_registry`] to seed the sibling
    /// [`fc_verify::VerifierBuilder::with_principal_resolver_registry`]
    /// call — the runtime and the verifier share one registry rather
    /// than the embedder wiring each side up independently.
    ///
    /// Absent registry (the default) is behaviourally unchanged from
    /// today: the verifier trusts only principals pinned via
    /// [`fc_verify::VerifierBuilder::trusted_signer_key`], and
    /// `get-evidence` degrades to `fc.verified` + the parsed COSE
    /// entries.
    pub fn with_principal_resolver_registry(
        mut self,
        registry: Arc<PrincipalResolverRegistry>,
    ) -> Self {
        self.principal_resolver_registry = Some(registry);
        self
    }

    /// A shared reference to the executor's optional
    /// [`PrincipalResolverRegistry`].
    ///
    /// Returns `None` when no registry has been installed via
    /// [`Self::with_principal_resolver_registry`]. Embedders reach for
    /// this to seed their sibling
    /// [`fc_verify::VerifierBuilder::with_principal_resolver_registry`]
    /// call so admission and evidence surfacing share one registry.
    pub fn principal_resolver_registry(&self) -> Option<&Arc<PrincipalResolverRegistry>> {
        self.principal_resolver_registry.as_ref()
    }

    /// Install an FC-0029 [`fc_authz_wasi::WakingManager`] — the
    /// runtime-agnostic wrapper around the shared
    /// [`fc_authz_manager::AuthorizationRequestManager`] whose
    /// resolvers, store, and audit sinks the embedder configured.
    ///
    /// When present, [`prepare_pre`](Self::prepare_pre) installs
    /// `fortunecookie:authorization-request/requests@0.1.0` on
    /// the linker via
    /// [`crate::wasmos_install::install_requests_via_wasmos`], so
    /// a guest that imports the interface can `authorize` /
    /// `submit-fact` / `cancel` / `expire` / `get-state` /
    /// `wait-for-terminal` against the shared manager. The
    /// install is a no-op for guests that do not import the
    /// interface — the bridge inspects `component`'s imports and
    /// skips silently.
    ///
    /// Absent (the default) is behaviourally unchanged: a guest
    /// that imports the interface fails to link at
    /// `instantiate_pre`, matching the pre-Phase-1 shape.
    pub fn with_waking_manager(mut self, waking: Arc<fc_authz_wasi::WakingManager>) -> Self {
        self.waking_manager = Some(waking);
        self
    }

    /// A shared reference to the executor's optional
    /// [`fc_authz_wasi::WakingManager`].
    pub fn waking_manager(&self) -> Option<&Arc<fc_authz_wasi::WakingManager>> {
        self.waking_manager.as_ref()
    }

    /// A shared reference to the executor's [`wasmtime::Engine`].
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Execute the verification's graph.
    ///
    /// See the module docs § Scope for role coverage. The Verify pass
    /// runs first, followed by FC-0005 Phase 6 iteration over the
    /// graph's produce / explain / delegate orders. Authorize
    /// components are accepted in the manifest but not dispatched.
    ///
    /// The returned [`fc_runtime::RuntimeResult`] is populated as
    /// follows:
    ///
    /// * `decision` — the aggregated decision from the Verify pass.
    /// * `grants` — every [`fc_broker::RequestedGrant`] a Phase 6
    ///   `authorize` guest returned via `authorize-result::ok`, in
    ///   graph authorize-order. Empty when no `authorize` guest was
    ///   present. FC-0009 § Authorize dispatch.
    /// * `attributes` — always empty (framing is only surfaced to
    ///   guests through `ctx`, never leaked into the runtime result;
    ///   Phase 6 produce outputs land on `produced_attributes`).
    /// * `explanation` — always `None` (Phase 6 `explain` outputs land
    ///   on `explanations` instead).
    /// * `produced_attributes` — every `Attribute` emitted by a Phase 6
    ///   `produce` guest, in graph produce-order.
    /// * `explanations` — one entry per Phase 6 `explain` guest that
    ///   returned a value plus one entry per Phase 6 `produce` /
    ///   `explain` / `delegate` / `authorize` guest whose export
    ///   returned `result::err` (or `authorize-result::deny`).
    /// * `delegations` — every [`fc_runtime::DelegationResult`] a
    ///   Phase 6 `delegate` guest returned via `result::ok`.
    ///
    /// # Errors
    ///
    /// See [`WasmtimeExecutorError`]. A [`fc_context::Decision::Deny`]
    /// from the guest is a **success** for this method: it travels
    /// through [`fc_runtime::RuntimeResult::decision`], not through
    /// the `Result` channel (matching FC-0005 § Failure semantics —
    /// a policy denial is not a runtime error).
    pub fn execute(
        &self,
        verification: &Verification,
    ) -> Result<RuntimeResult, WasmtimeExecutorError> {
        // FC-0015 § Migration path step 4 — emit a single start-up log
        // line naming every registered broker interface. Kept at
        // `info` so operators tuning `RUST_LOG=info` see the roster
        // exactly once per verification, and gated on a non-empty
        // registry so runs that never wired a broker up stay quiet.
        // The list mirrors [`BrokerRegistry::known_interfaces`], which
        // is already sorted by canonical form (FC-0015 § Threading),
        // giving deterministic diagnostics across processes.
        let known = self.broker_registry.known_interfaces();
        if !known.is_empty() {
            let canonical = known
                .iter()
                .map(fc_broker::InterfaceId::canonical)
                .collect::<Vec<_>>()
                .join(", ");
            tracing::info!(
                target: "fc.registry",
                count = known.len(),
                interfaces = %canonical,
                "fc.registry: {} broker(s) registered: [{}]",
                known.len(),
                canonical,
            );
        }

        // Framing bag once per verification — cheap to clone into
        // each per-call WasmtimeHost.
        let framing = build_framing_attributes(&verification.manifest, &verification.cookie_id);

        // The FC-0006 signature table and the envelope's external-AAD
        // are stable across every Verify in this run — parse them once
        // and hand each guest its own clone.
        let external_aad = verification.envelope.external_aad().to_vec();
        let signatures = verification.signatures.clone();
        let trusted_signers = verification.trusted_signers.clone();
        let verified_signatures = verification.verified_signatures.clone();
        // The FC-0007 delegation chain (root-first, excludes the
        // current cookie) is stable across the Verify pass and every
        // Phase 6 role invocation — clone once and hand each guest its
        // own copy through the widened ctx accessor.
        let delegation_chain = verification.delegation_chain.clone();
        // The FC-0009 effective-grant set the guest observes. Ask the
        // configured [`GrantProvider`] once per verification (all Verify
        // components in a run see the same grant set).
        let grants = self.grant_provider.grants_for(&verification.cookie_id);

        let mut decisions: Vec<Decision> = Vec::new();
        let mut denied = false;

        for &nid in verification.graph.verify_order() {
            let comp = &verification.manifest.components[nid.index() as usize];
            if comp.role != ComponentRole::Verify {
                // verify_order() also emits Authorize nodes; UnsupportedRole
                // already screened them above but the branch keeps the
                // executor robust against a future graph-order change.
                continue;
            }
            if denied {
                continue;
            }

            let bytes = verification.components.get(&comp.id).ok_or_else(|| {
                WasmtimeExecutorError::MissingComponentBytes(hex_encode(&comp.id))
            })?;

            let decision = self.run_verify(
                bytes,
                comp,
                verification.cookie_id,
                delegation_chain.clone(),
                framing.clone(),
                signatures.clone(),
                trusted_signers.clone(),
                verified_signatures.clone(),
                external_aad.clone(),
                grants.clone(),
            )?;
            if matches!(decision, Decision::Deny(_)) {
                denied = true;
            }
            decisions.push(decision);
        }

        let final_decision = aggregate_decision(&decisions);

        // --------------------------------------------------------------
        // FC-0005 Phase 6 + FC-0009 authorize role exports — after the
        // Verify pass, run any `produce`, `explain`, `delegate`, or
        // `authorize` guests that opt into the matching interface.
        // Each pipeline is advisory: a role-export failure (`result::err`
        // from produce/explain/delegate, or `authorize-result::deny`
        // from authorize) is appended to `explanations` without
        // disturbing the verify decision.
        //
        // Iterating each role in its own topological order keeps the
        // outputs deterministic even when the graph declares many of
        // them at once. Missing per-guest bytes still surface as
        // MissingComponentBytes — fc-verify's admission contract
        // guarantees every declared id has an entry, so this is a
        // structural error caller-visible on the Result channel, not
        // something the role passes swallow.
        // --------------------------------------------------------------
        let mut produced_attributes: Vec<Attribute> = Vec::new();
        let mut explanations: Vec<Explanation> = Vec::new();
        let mut delegations: Vec<DelegationResult> = Vec::new();
        let mut requested_grants: Vec<RequestedGrant> = Vec::new();

        for &nid in verification.graph.produce_order() {
            let comp = &verification.manifest.components[nid.index() as usize];
            let bytes = verification.components.get(&comp.id).ok_or_else(|| {
                WasmtimeExecutorError::MissingComponentBytes(hex_encode(&comp.id))
            })?;
            match self.run_produce(
                bytes,
                comp,
                verification.cookie_id,
                delegation_chain.clone(),
                framing.clone(),
                signatures.clone(),
                trusted_signers.clone(),
                verified_signatures.clone(),
                external_aad.clone(),
                grants.clone(),
            ) {
                Ok(Some(attrs)) => produced_attributes.extend(attrs),
                Ok(None) => {}
                Err(WasmtimeExecutorError::GuestExplanation(exp)) => explanations.push(exp),
                Err(other) => return Err(other),
            }
        }

        for &nid in verification.graph.explain_order() {
            let comp = &verification.manifest.components[nid.index() as usize];
            let bytes = verification.components.get(&comp.id).ok_or_else(|| {
                WasmtimeExecutorError::MissingComponentBytes(hex_encode(&comp.id))
            })?;
            match self.run_explain_role(
                bytes,
                comp,
                verification.cookie_id,
                delegation_chain.clone(),
                framing.clone(),
                signatures.clone(),
                trusted_signers.clone(),
                verified_signatures.clone(),
                external_aad.clone(),
                grants.clone(),
            ) {
                Ok(Some(exp)) => explanations.push(exp),
                Ok(None) => {}
                Err(WasmtimeExecutorError::GuestExplanation(exp)) => explanations.push(exp),
                Err(other) => return Err(other),
            }
        }

        for &nid in verification.graph.delegate_order() {
            let comp = &verification.manifest.components[nid.index() as usize];
            let bytes = verification.components.get(&comp.id).ok_or_else(|| {
                WasmtimeExecutorError::MissingComponentBytes(hex_encode(&comp.id))
            })?;
            match self.run_delegate(
                bytes,
                comp,
                verification.cookie_id,
                delegation_chain.clone(),
                framing.clone(),
                signatures.clone(),
                trusted_signers.clone(),
                verified_signatures.clone(),
                external_aad.clone(),
                grants.clone(),
            ) {
                Ok(Some(dr)) => delegations.push(dr),
                Ok(None) => {}
                Err(WasmtimeExecutorError::GuestExplanation(exp)) => explanations.push(exp),
                Err(other) => return Err(other),
            }
        }

        // FC-0009 § Authorize dispatch — run every authorize guest in
        // graph order. Each guest's `ok(list<requested-grant>)` output
        // is *appended* (not merged) to `requested_grants`; multiple
        // authorize guests may contribute grants and the aggregation
        // stage is downstream. `deny(explanation)` is advisory: the
        // guest's rationale lands on `explanations` alongside the
        // other Phase 6 role errors and the verify decision stays
        // intact.
        for &nid in verification.graph.authorize_order() {
            let comp = &verification.manifest.components[nid.index() as usize];
            let bytes = verification.components.get(&comp.id).ok_or_else(|| {
                WasmtimeExecutorError::MissingComponentBytes(hex_encode(&comp.id))
            })?;
            match self.run_authorize(
                bytes,
                comp,
                verification.cookie_id,
                delegation_chain.clone(),
                framing.clone(),
                signatures.clone(),
                trusted_signers.clone(),
                verified_signatures.clone(),
                external_aad.clone(),
                grants.clone(),
            ) {
                Ok(Some(g)) => requested_grants.extend(g),
                Ok(None) => {}
                Err(WasmtimeExecutorError::GuestExplanation(exp)) => explanations.push(exp),
                Err(other) => return Err(other),
            }
        }

        let result = RuntimeResult {
            decision: final_decision,
            grants: requested_grants,
            explanation: None,
            produced_attributes,
            explanations,
            delegations,
        };
        Ok(result)
    }

    /// Instantiate `bytes` as a component, hand the guest a
    /// `borrow<ctx>`, call its `verify` export, and lift the returned
    /// [`fc_context::Decision`].
    #[allow(clippy::too_many_arguments)]
    fn run_verify(
        &self,
        bytes: &[u8],
        decl: &ComponentDecl,
        cookie_id: [u8; 32],
        delegation_chain: Vec<[u8; 32]>,
        framing: std::collections::BTreeMap<String, fc_context::AttributeValue>,
        signatures: SignatureTable,
        trusted_signers: Vec<usize>,
        verified_signatures: Vec<usize>,
        external_aad: Vec<u8>,
        grants: Vec<EffectiveGrant>,
    ) -> Result<Decision, WasmtimeExecutorError> {
        let (mut store, pre, ctx_any) = self.prepare_pre(
            bytes,
            &decl.name,
            decl.config.clone(),
            cookie_id,
            delegation_chain,
            framing,
            signatures,
            trusted_signers,
            verified_signatures,
            external_aad,
            grants,
        )?;

        // ADR-0029 §Slice-6 — bindgen! is gone. Verify goes through
        // raw `Instance::get_export` + `Func::call` with the ctx
        // `ResourceAny` (minted in `prepare_pre` via the wasmos
        // sync-bridge resource install) as the only arg.
        let ctx_any = ctx_any.ok_or_else(|| {
            WasmtimeExecutorError::ComponentParse(
                "FC-0004 verifier component must import a FortuneCookie \
                 context interface (verify: func(borrow<ctx>) -> decision)"
                    .to_string(),
            )
        })?;
        let instance = pre
            .instantiate(&mut store)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        // The world declares `export verify;` as shorthand for the
        // `fortunecookie:core/verify@0.1.0` interface with a `verify`
        // function inside. Two-step lookup: get the exported instance
        // by canonical iface name, then get the func within.
        let (_, iface_idx) = instance
            .get_export(&mut store, None, "fortunecookie:core/verify@0.1.0")
            .ok_or_else(|| {
                WasmtimeExecutorError::Wasmtime(
                    "FC-0004 verifier component missing required \
                     `fortunecookie:core/verify@0.1.0` export"
                        .to_string(),
                )
            })?;
        let (_, verify_idx) = instance
            .get_export(&mut store, Some(&iface_idx), "verify")
            .ok_or_else(|| {
                WasmtimeExecutorError::Wasmtime(
                    "FC-0004 verifier component's core/verify interface \
                     missing required `verify` function"
                        .to_string(),
                )
            })?;
        let verify_func = instance
            .get_func(&mut store, &verify_idx)
            .ok_or_else(|| {
                WasmtimeExecutorError::Wasmtime(
                    "core/verify.verify export resolved but is not a function".to_string(),
                )
            })?;
        let mut returns = [wasmtime::component::Val::Bool(false)];
        verify_func
            .call(
                &mut store,
                &[wasmtime::component::Val::Resource(ctx_any)],
                &mut returns,
            )
            .map_err(classify_wasmtime_error)?;

        let decision = crate::values::lift_decision(&returns[0])?;
        Ok(decision)
    }

    /// Full-context variant of [`Self::execute_produce`]. Used by the
    /// [`Self::execute`] pipeline to invoke a produce-role guest with
    /// the same ctx (cookie id, framing, signatures, grants) the
    /// Verify pass observed. Returns:
    ///
    /// * `Ok(None)` — the guest is registered as a `produce` component
    ///   but did not actually export the interface (opt-out).
    /// * `Ok(Some(attrs))` — the guest exported `produce` and returned
    ///   `result::ok`.
    /// * `Err(GuestExplanation)` — the guest returned `result::err`.
    /// * Other `Err` — wasmtime / component-parse / trap failure.
    #[allow(clippy::too_many_arguments)]
    fn run_produce(
        &self,
        bytes: &[u8],
        decl: &ComponentDecl,
        cookie_id: [u8; 32],
        delegation_chain: Vec<[u8; 32]>,
        framing: std::collections::BTreeMap<String, fc_context::AttributeValue>,
        signatures: SignatureTable,
        trusted_signers: Vec<usize>,
        verified_signatures: Vec<usize>,
        external_aad: Vec<u8>,
        grants: Vec<EffectiveGrant>,
    ) -> Result<Option<Vec<Attribute>>, WasmtimeExecutorError> {
        let (mut store, pre, ctx_any) = self.prepare_pre(
            bytes,
            &decl.name,
            decl.config.clone(),
            cookie_id,
            delegation_chain,
            framing,
            signatures,
            trusted_signers,
            verified_signatures,
            external_aad,
            grants,
        )?;

        // ADR-0029 §Slice-5 — produce via raw Func::call.
        match call_role_via_val(
            &mut store,
            &pre,
            "fortunecookie:core/produce@0.1.0",
            "produce",
            ctx_any,
            |v| {
                crate::values::lift_result(
                    v,
                    "produce",
                    |ok| crate::values::lift_list(ok, "produce.ok", crate::values::lift_attribute),
                    crate::values::lift_explanation,
                )
            },
        )? {
            None => Ok(None),
            Some(Ok(attrs)) => Ok(Some(attrs)),
            Some(Err(explanation)) => {
                Err(WasmtimeExecutorError::GuestExplanation(explanation))
            }
        }
    }

    /// Full-context variant of [`Self::execute_explain`]. Mirrors
    /// [`Self::run_produce`] but calls the guest's `explain` export.
    #[allow(clippy::too_many_arguments)]
    fn run_explain_role(
        &self,
        bytes: &[u8],
        decl: &ComponentDecl,
        cookie_id: [u8; 32],
        delegation_chain: Vec<[u8; 32]>,
        framing: std::collections::BTreeMap<String, fc_context::AttributeValue>,
        signatures: SignatureTable,
        trusted_signers: Vec<usize>,
        verified_signatures: Vec<usize>,
        external_aad: Vec<u8>,
        grants: Vec<EffectiveGrant>,
    ) -> Result<Option<Explanation>, WasmtimeExecutorError> {
        let (mut store, pre, ctx_any) = self.prepare_pre(
            bytes,
            &decl.name,
            decl.config.clone(),
            cookie_id,
            delegation_chain,
            framing,
            signatures,
            trusted_signers,
            verified_signatures,
            external_aad,
            grants,
        )?;

        match call_role_via_val(
            &mut store,
            &pre,
            "fortunecookie:core/explain@0.1.0",
            "explain",
            ctx_any,
            |v| {
                crate::values::lift_result(
                    v,
                    "explain",
                    crate::values::lift_explanation,
                    crate::values::lift_explanation,
                )
            },
        )? {
            None => Ok(None),
            Some(Ok(exp)) => Ok(Some(exp)),
            Some(Err(exp)) => Err(WasmtimeExecutorError::GuestExplanation(exp)),
        }
    }

    /// Full-context variant of [`Self::execute_delegate`]. Mirrors
    /// [`Self::run_produce`] but calls the guest's `delegate` export
    /// and projects the returned WIT record into
    /// [`fc_runtime::DelegationResult`].
    #[allow(clippy::too_many_arguments)]
    fn run_delegate(
        &self,
        bytes: &[u8],
        decl: &ComponentDecl,
        cookie_id: [u8; 32],
        delegation_chain: Vec<[u8; 32]>,
        framing: std::collections::BTreeMap<String, fc_context::AttributeValue>,
        signatures: SignatureTable,
        trusted_signers: Vec<usize>,
        verified_signatures: Vec<usize>,
        external_aad: Vec<u8>,
        grants: Vec<EffectiveGrant>,
    ) -> Result<Option<DelegationResult>, WasmtimeExecutorError> {
        let (mut store, pre, ctx_any) = self.prepare_pre(
            bytes,
            &decl.name,
            decl.config.clone(),
            cookie_id,
            delegation_chain,
            framing,
            signatures,
            trusted_signers,
            verified_signatures,
            external_aad,
            grants,
        )?;

        match call_role_via_val(
            &mut store,
            &pre,
            "fortunecookie:core/delegate@0.1.0",
            "delegate",
            ctx_any,
            |v| {
                crate::values::lift_result(
                    v,
                    "delegate",
                    crate::values::lift_delegation_result,
                    crate::values::lift_explanation,
                )
            },
        )? {
            None => Ok(None),
            Some(Ok(dr)) => Ok(Some(dr)),
            Some(Err(exp)) => Err(WasmtimeExecutorError::GuestExplanation(exp)),
        }
    }

    /// Full-context variant of [`Self::execute_authorize`]. Mirrors
    /// [`Self::run_produce`] but calls the guest's `authorize` export
    /// and projects each returned `requested-grant` into
    /// [`fc_broker::RequestedGrant`].
    ///
    /// The authorize export takes a `borrow<ctx>` (see
    /// `wit/authorization/authorizer.wit`) — guests read the ctx to
    /// decide which grants to emit and to name the component instance
    /// each grant applies to. The ctx handle produced by
    /// `prepare_pre` is threaded into the guest call verbatim, matching
    /// how the produce / explain / delegate paths hand off their own
    /// borrow.
    #[allow(clippy::too_many_arguments)]
    fn run_authorize(
        &self,
        bytes: &[u8],
        decl: &ComponentDecl,
        cookie_id: [u8; 32],
        delegation_chain: Vec<[u8; 32]>,
        framing: std::collections::BTreeMap<String, fc_context::AttributeValue>,
        signatures: SignatureTable,
        trusted_signers: Vec<usize>,
        verified_signatures: Vec<usize>,
        external_aad: Vec<u8>,
        grants: Vec<EffectiveGrant>,
    ) -> Result<Option<Vec<RequestedGrant>>, WasmtimeExecutorError> {
        let (mut store, pre, ctx_any) = self.prepare_pre(
            bytes,
            &decl.name,
            decl.config.clone(),
            cookie_id,
            delegation_chain,
            framing,
            signatures,
            trusted_signers,
            verified_signatures,
            external_aad,
            grants,
        )?;

        // authorize's export path is `fortunecookie:authorization/authorizer@0.1.0`.
        match call_role_via_val(
            &mut store,
            &pre,
            "fortunecookie:authorization/authorizer@0.1.0",
            "authorize",
            ctx_any,
            crate::values::lift_authorize_result,
        )? {
            None => Ok(None),
            Some(Ok(grants)) => Ok(Some(grants)),
            Some(Err(explanation)) => {
                Err(WasmtimeExecutorError::GuestExplanation(explanation))
            }
        }
    }

    /// Instantiate `bytes` as a component and call its
    /// `fortunecookie:core/produce@0.1.0#produce` export if the guest
    /// opts into that role. Returns:
    ///
    /// * `Ok(None)` — the guest did not export `produce` (the runtime
    ///   asks; the guest does not appear).
    /// * `Ok(Some(attributes))` — the guest exported `produce` and its
    ///   `result::ok` branch carried the returned attribute list.
    /// * `Err(WasmtimeExecutorError::GuestExplanation(_))` — the guest
    ///   exported `produce` and returned the `result::err` branch. The
    ///   carried [`Explanation`] is the guest's rationale.
    /// * Any other `Err(WasmtimeExecutorError::_)` — a wasmtime,
    ///   component-parse, or trap failure. Same classification the
    ///   existing [`Self::execute`] path uses.
    ///
    /// The guest receives a minimal ctx: an all-zero cookie id, the
    /// executor's configured `now`, empty framing attributes, an empty
    /// signature table, and an empty grant set. This mirrors the
    /// scaffold-level intent of the Phase 6 API — the role exports
    /// are callable in isolation; a future wave will thread them into
    /// the full Verification pipeline.
    pub fn execute_produce(
        &self,
        envelope: &[u8],
    ) -> Result<Option<Vec<Attribute>>, WasmtimeExecutorError> {
        let (mut store, pre, ctx_any) = self.prepare_pre_minimal(envelope, "produce")?;

        // A guest that doesn't export produce surfaces as `Ok(None)`.
        match call_role_via_val(
            &mut store,
            &pre,
            "fortunecookie:core/produce@0.1.0",
            "produce",
            ctx_any,
            |v| {
                crate::values::lift_result(
                    v,
                    "produce",
                    |ok| crate::values::lift_list(ok, "produce.ok", crate::values::lift_attribute),
                    crate::values::lift_explanation,
                )
            },
        )? {
            None => Ok(None),
            Some(Ok(attrs)) => Ok(Some(attrs)),
            Some(Err(explanation)) => {
                Err(WasmtimeExecutorError::GuestExplanation(explanation))
            }
        }
    }

    /// Instantiate `bytes` as a component and call its
    /// `fortunecookie:core/explain@0.1.0#explain` export if the guest
    /// opts into that role. Semantics match [`Self::execute_produce`]
    /// with an [`Explanation`] payload rather than an attribute list.
    ///
    /// The `err` branch of the guest's `result<explanation, explanation>`
    /// return surfaces as [`WasmtimeExecutorError::GuestExplanation`];
    /// the `ok` branch surfaces as `Ok(Some(explanation))`.
    pub fn execute_explain(
        &self,
        envelope: &[u8],
    ) -> Result<Option<Explanation>, WasmtimeExecutorError> {
        let (mut store, pre, ctx_any) = self.prepare_pre_minimal(envelope, "explain")?;

        match call_role_via_val(
            &mut store,
            &pre,
            "fortunecookie:core/explain@0.1.0",
            "explain",
            ctx_any,
            |v| {
                crate::values::lift_result(
                    v,
                    "explain",
                    crate::values::lift_explanation,
                    crate::values::lift_explanation,
                )
            },
        )? {
            None => Ok(None),
            Some(Ok(exp)) => Ok(Some(exp)),
            Some(Err(exp)) => Err(WasmtimeExecutorError::GuestExplanation(exp)),
        }
    }

    /// Instantiate `bytes` as a component and call its
    /// `fortunecookie:core/delegate@0.1.0#delegate` export if the
    /// guest opts into that role. Semantics match
    /// [`Self::execute_produce`] with a [`fc_runtime::DelegationResult`]
    /// payload — projected out of the bindgen-generated ABI shape by
    /// [`delegation_result_from_wit`] — rather than an attribute list.
    ///
    /// The `err` branch of the guest's
    /// `result<delegation-result, explanation>` return surfaces as
    /// [`WasmtimeExecutorError::GuestExplanation`]; the `ok` branch
    /// surfaces as `Ok(Some(delegation_result))`.
    pub fn execute_delegate(
        &self,
        envelope: &[u8],
    ) -> Result<Option<DelegationResult>, WasmtimeExecutorError> {
        let (mut store, pre, ctx_any) = self.prepare_pre_minimal(envelope, "delegate")?;

        match call_role_via_val(
            &mut store,
            &pre,
            "fortunecookie:core/delegate@0.1.0",
            "delegate",
            ctx_any,
            |v| {
                crate::values::lift_result(
                    v,
                    "delegate",
                    crate::values::lift_delegation_result,
                    crate::values::lift_explanation,
                )
            },
        )? {
            None => Ok(None),
            Some(Ok(dr)) => Ok(Some(dr)),
            Some(Err(exp)) => Err(WasmtimeExecutorError::GuestExplanation(exp)),
        }
    }

    /// Instantiate `bytes` as a component and call its
    /// `fortunecookie:authorization/authorizer@0.1.0#authorize` export
    /// if the guest opts into that role. Semantics match
    /// [`Self::execute_produce`] with a `Vec<`[`fc_broker::RequestedGrant`]`>`
    /// payload rather than an attribute list.
    ///
    /// The `deny(explanation)` branch of the guest's `authorize-result`
    /// return surfaces as
    /// [`WasmtimeExecutorError::GuestExplanation`]; the
    /// `ok(list<requested-grant>)` branch surfaces as
    /// `Ok(Some(grants))`.
    ///
    /// The FC-0009 `authorize` export takes a `borrow<ctx>` (see
    /// `wit/authorization/authorizer.wit`) — guests read the ctx to
    /// pick which grants to emit and to name the component instance
    /// each grant applies to. The ctx handle produced by
    /// `prepare_pre_minimal` is threaded straight into the call.
    ///
    /// # Errors
    ///
    /// * [`WasmtimeExecutorError::GuestExplanation`] — the guest's
    ///   `authorize-result` was `deny(explanation)`.
    /// * [`WasmtimeExecutorError::ComponentIdMismatch`] — a returned
    ///   `requested-grant` carries a `component-id` field whose
    ///   serialised form is not the FC-0002 canonical 32 bytes. This
    ///   is the same length guard applied to
    ///   `delegate.additional-components`.
    /// * Any other [`WasmtimeExecutorError`] — a wasmtime,
    ///   component-parse, or trap failure. Same classification
    ///   [`Self::execute_produce`] uses.
    pub fn execute_authorize(
        &self,
        envelope: &[u8],
    ) -> Result<Option<Vec<RequestedGrant>>, WasmtimeExecutorError> {
        let (mut store, pre, ctx_any) = self.prepare_pre_minimal(envelope, "authorize")?;

        match call_role_via_val(
            &mut store,
            &pre,
            "fortunecookie:authorization/authorizer@0.1.0",
            "authorize",
            ctx_any,
            crate::values::lift_authorize_result,
        )? {
            None => Ok(None),
            Some(Ok(grants)) => Ok(Some(grants)),
            Some(Err(explanation)) => {
                Err(WasmtimeExecutorError::GuestExplanation(explanation))
            }
        }
    }

    /// Compile `bytes` into a component, set up a fresh Store with a
    /// fully-populated [`WasmtimeHost`], build the linker (WASI baseline
    /// + all four FortuneCookie sibling-package hosts via the wasmos
    /// path), register a fresh `ctx` handle for this component through
    /// [`CtxHost::register_component`], and return an [`InstancePre`]
    /// alongside the [`ResourceAny`] the caller threads into every
    /// FC-0004 role export.
    ///
    /// ADR-0029 §Slice-6: `wasmtime::component::bindgen!` is retired.
    /// Every guest-facing interface is installed via
    /// [`crate::wasmos_install`]; the ctx resource type identity comes
    /// from the wasmos sync-bridge resource install, and the two WIT
    /// shim aliases (`fortunecookie:core/context@0.1.0` and
    /// `fortunecookie:authorization/authorize-ctx@0.1.0`) share the
    /// primary install's discriminant so guests may import ctx methods
    /// from either path.
    #[allow(clippy::too_many_arguments)]
    fn prepare_pre(
        &self,
        bytes: &[u8],
        component_name: &str,
        config: std::collections::BTreeMap<String, fc_manifest::ConfigValue>,
        cookie_id: [u8; 32],
        delegation_chain: Vec<[u8; 32]>,
        framing: std::collections::BTreeMap<String, fc_context::AttributeValue>,
        signatures: SignatureTable,
        trusted_signers: Vec<usize>,
        verified_signatures: Vec<usize>,
        external_aad: Vec<u8>,
        grants: Vec<EffectiveGrant>,
    ) -> Result<
        (
            Store<WasmtimeHost>,
            InstancePre<WasmtimeHost>,
            Option<wasmtime::component::ResourceAny>,
        ),
        WasmtimeExecutorError,
    > {
        let component = Component::new(&self.engine, bytes)
            .map_err(|e| WasmtimeExecutorError::ComponentParse(e.to_string()))?;

        let mut store = Store::new(&self.engine, WasmtimeHost::new());

        let mut linker: Linker<WasmtimeHost> = Linker::new(&self.engine);
        // Link the WASI baseline. Guests that never import any wasi
        // interface are unaffected; guests that do get a working
        // clocks + random implementation.
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;

        // Install all four FortuneCookie sibling-package hosts through
        // the wasmos-native path. Ctx state lives on `CtxHost`; the
        // returned `InstalledResources` carries the ctx resource
        // discriminant so we can mint a matching `ResourceAny` for the
        // guest below.
        let ctx_host = Arc::new(fc_runtime_host::CtxHost::new(
            cookie_id,
            delegation_chain,
            self.now,
            framing,
        ));
        let ctx_rep = ctx_host
            .register_component(component_name.to_string(), config)
            .handle();
        let installed = crate::wasmos_install::install_all_wasmos_hosts(
            &self.engine,
            &mut linker,
            &component,
            fc_runtime_host::GrantsHost::new(grants),
            fc_runtime_host::RegistryHost::new(Arc::clone(&self.broker_registry)),
            fc_runtime_host::SignaturesHost::new(
                signatures,
                verified_signatures.into_iter().collect(),
                trusted_signers.into_iter().collect(),
                external_aad,
            ),
            Arc::clone(&ctx_host),
        )
        .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;

        // FC-0029 §22 — optional authorization-request wiring. When
        // an embedder has installed a WakingManager via
        // [`Self::with_waking_manager`], plumb its RequestsHost onto
        // the linker so guests importing
        // `fortunecookie:authorization-request/requests@0.1.0` can
        // drive the shared manager. Absent WakingManager is a
        // no-op — guests that don't import the interface see no
        // change; guests that DO import it fail cleanly at
        // instantiate_pre, matching pre-Phase-1 behaviour.
        if let Some(waking) = &self.waking_manager {
            let host = Arc::new(fc_authz_wasi::wasmos_bindings::RequestsHost::new(
                (**waking).clone(),
            ));
            crate::wasmos_install::install_requests_via_wasmos(
                &self.engine,
                &mut linker,
                &component,
                host,
            )
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
        }

        // Mint the `ResourceAny` carrying the ctx handle. `None` means
        // the component imports no ctx-declaring interface — legitimate
        // for a role-only or role-empty guest that never receives a
        // ctx. The callers below convert `None` to the appropriate
        // "no export to call" or "ctx-required but missing" outcome.
        let ctx_any = match installed.mint_resource_any("ctx", ctx_rep, &mut store) {
            Some(res) => Some(res.map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?),
            None => None,
        };

        let pre = linker
            .instantiate_pre(&component)
            .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;

        Ok((store, pre, ctx_any))
    }

    /// Convenience variant of [`Self::prepare_pre`] for the Phase 6
    /// role-export APIs, which take raw component bytes without a
    /// framing manifest. Passes empty defaults for the fields no
    /// caller has supplied (cookie id, framing bag, signature table,
    /// verified index set, external AAD, grant set) so guests observe
    /// a coherent-but-empty ctx.
    fn prepare_pre_minimal(
        &self,
        bytes: &[u8],
        component_name: &str,
    ) -> Result<
        (
            Store<WasmtimeHost>,
            InstancePre<WasmtimeHost>,
            Option<wasmtime::component::ResourceAny>,
        ),
        WasmtimeExecutorError,
    > {
        self.prepare_pre(
            bytes,
            component_name,
            std::collections::BTreeMap::new(),
            [0u8; 32],
            Vec::new(),
            std::collections::BTreeMap::new(),
            SignatureTable {
                entries: Vec::new(),
                payload: Vec::new(),
                body_protected_bytes: Vec::new(),
            },
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        )
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn build_framing_attributes(
    manifest: &Manifest,
    cookie_id: &[u8; 32],
) -> std::collections::BTreeMap<String, fc_context::AttributeValue> {
    let mut out = std::collections::BTreeMap::new();
    out.insert(
        fc_runtime::FRAMING_COOKIE_ID.to_string(),
        fc_context::AttributeValue::String(hex_encode(cookie_id)),
    );
    out.insert(
        fc_runtime::FRAMING_ISSUER.to_string(),
        fc_context::AttributeValue::String(render_principal(&manifest.issuer)),
    );
    out
}

fn render_principal(p: &Principal) -> String {
    // FC-0021: Principal is an open `(scheme, value)` tuple whose
    // Display impl already renders as `"<scheme>:<value>"` (e.g.
    // `"did:web:auth.example.com"`), which is what the framing
    // attribute expects.
    p.to_string()
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

/// Render a [`wasmtime::Error`] as its `<top>: <cause 1>: <cause 2>: …`
/// chain.
///
/// `wasmtime::Error` is an `anyhow::Error`; its `to_string()` yields
/// only the top-level context (typically `"error while executing at
/// wasm backtrace: …"`) and drops the causes underneath. For Host
/// imports that return `Err(wasmtime::Error::msg(…))`, the useful
/// diagnostic — the message the Host embedded — lives in the chain,
/// not the top. Walking the chain here keeps
/// [`WasmtimeExecutorError::Trap`] and [`WasmtimeExecutorError::Wasmtime`]
/// self-describing without forcing every downstream consumer to
/// pull anyhow in and iterate the chain themselves.
fn render_error_chain(err: &wasmtime::Error) -> String {
    let mut out = err.to_string();
    let mut source = std::error::Error::source(err.as_ref() as &dyn std::error::Error);
    while let Some(cause) = source {
        out.push_str(": ");
        out.push_str(&cause.to_string());
        source = cause.source();
    }
    out
}

/// Classify a [`wasmtime::Error`] returned from an export call as
/// either a wasm-level trap (guest crash) or a wasmtime-level failure
/// (bad ABI, canonical-ABI mismatch, host-import error). The chain is
/// walked with [`render_error_chain`] so the returned [`String`]
/// preserves the Host-embedded diagnostics that `to_string()` would
/// otherwise drop.
/// ADR-0029 §Slice-5 — shared plumbing for Phase 6 role-export invocations
/// via raw `Func::call`. Handles the `Ok(None)` shortcut when the guest
/// doesn't export the interface / method, calls the func, and hands the
/// return `Val` to the caller's `lift_return` closure for lifting.
fn call_role_via_val<T>(
    store: &mut Store<WasmtimeHost>,
    pre: &InstancePre<WasmtimeHost>,
    iface_name: &str,
    method_name: &str,
    ctx_any: Option<wasmtime::component::ResourceAny>,
    lift_return: impl FnOnce(&wasmtime::component::Val) -> Result<T, WasmtimeExecutorError>,
) -> Result<Option<T>, WasmtimeExecutorError> {
    let instance = pre
        .instantiate(&mut *store)
        .map_err(|e| WasmtimeExecutorError::Wasmtime(e.to_string()))?;
    // Optional export — no error path for "the guest didn't opt in".
    let Some((_, iface_idx)) = instance.get_export(&mut *store, None, iface_name) else {
        return Ok(None);
    };
    let Some((_, method_idx)) = instance.get_export(&mut *store, Some(&iface_idx), method_name)
    else {
        return Ok(None);
    };
    let func = instance
        .get_func(&mut *store, &method_idx)
        .ok_or_else(|| {
            WasmtimeExecutorError::Wasmtime(format!(
                "{iface_name}#{method_name} export resolved but is not a function"
            ))
        })?;
    // Guest exports this role, so it must have a ctx handle — the WIT
    // signature is `func(borrow<ctx>) -> …`. `ctx_any: None` here means
    // the guest exported a role but didn't import the context
    // interface; that's a WIT contract violation.
    let ctx_any = ctx_any.ok_or_else(|| {
        WasmtimeExecutorError::Wasmtime(format!(
            "{iface_name}#{method_name} export requires a ctx handle but the guest \
             does not import any FortuneCookie context interface"
        ))
    })?;
    let mut returns = [wasmtime::component::Val::Bool(false)];
    func.call(
        &mut *store,
        &[wasmtime::component::Val::Resource(ctx_any)],
        &mut returns,
    )
    .map_err(classify_wasmtime_error)?;
    Ok(Some(lift_return(&returns[0])?))
}

///
/// Shared between the FC-0004 verify path and the Phase 6 role-export
/// paths so the classification stays consistent across every call.
fn classify_wasmtime_error(e: wasmtime::Error) -> WasmtimeExecutorError {
    // `wasmtime::Error` is an `anyhow::Error`-style wrapper that may
    // carry the wasm-level `wasmtime::Trap` at the top level (guest
    // trap) or deeper in the chain (e.g. a canonical-ABI context
    // wrapper `error while executing at wasm backtrace` that wraps
    // the underlying Trap). `root_cause()` unwraps the chain so Trap
    // variants surface consistently either way.
    let root = e.root_cause();
    let is_trap = e.downcast_ref::<wasmtime::Trap>().is_some() || root.is::<wasmtime::Trap>();
    let rendered = render_error_chain(&e);
    if is_trap {
        WasmtimeExecutorError::Trap(rendered)
    } else {
        WasmtimeExecutorError::Wasmtime(rendered)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

// ADR-0029 §Slice-4 parallel infrastructure. Public so consumers
// (e.g. an embedder that wants to hand-wire the executor's linker
// once bindgen! no longer generates the four migrated interfaces)
// can reach the install helper directly.
pub mod wasmos_install;

// ADR-0029 §Slice-5 — hand-written lift helpers for the wasmtime
// canonical-ABI `Val` returns coming back from raw `Func::call`
// export invocations. Landing incrementally as each export migrates
// off bindgen's typed wrapper.
pub mod values;

#[cfg(test)]
mod tests;
